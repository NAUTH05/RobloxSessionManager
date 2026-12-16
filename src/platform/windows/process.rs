use std::mem::size_of;

use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::SystemInformation::{
    GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetPriorityClass, GetProcessAffinityMask, GetProcessTimes, OpenProcess,
    OpenProcessToken, ProcessPowerThrottling, SetPriorityClass, SetProcessAffinityMask,
    SetProcessInformation, TerminateProcess, ABOVE_NORMAL_PRIORITY_CLASS,
    BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
    PROCESS_INFORMATION_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
    PROCESS_SET_QUOTA, PROCESS_TERMINATE,
};

use crate::domain::{AppError, CpuPriorityClass};
use crate::platform::windows::handle::{
    filetime_to_u64, last_win32_error, query_identity_from_handle, verify_and_open_process,
    ScopedHandle,
};
use crate::platform::{
    RawProcessCounters, RawProcessObserve, RawSelfCounters, SystemHardwareSummary,
};
use crate::security::{classify_roblox_executable, enforce_safe_affinity_mask};

fn current_wall_clock_100ns() -> u64 {
    // Convert UTC system timestamp to Windows FILETIME epoch (1601-01-01 -> 1970-01-01 = 11644473600s)
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(dur) => EPOCH_DIFF_100NS.saturating_add((dur.as_nanos() / 100) as u64),
        Err(_) => EPOCH_DIFF_100NS,
    }
}

fn is_probably_roblox_basename(exe_name_lower: &str) -> bool {
    matches!(
        exe_name_lower,
        "robloxplayerbeta.exe"
            | "windows10universal.exe"
            | "robloxplayerlauncher.exe"
            | "robloxplayerinstaller.exe"
            | "robloxcrashhandler.exe"
    )
}

/// Enumerates running Roblox processes without opening handles to unrelated OS processes.
pub fn enumerate_roblox_processes() -> Result<Vec<RawProcessObserve>, AppError> {
    // SAFETY: `CreateToolhelp32Snapshot` with `TH32CS_SNAPPROCESS` captures a read-only kernel
    // process table snapshot requiring no elevated permissions.
    let snap_raw = unsafe {
        CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
            .map_err(|_| last_win32_error("CreateToolhelp32Snapshot"))?
    };
    let snap = ScopedHandle::new(snap_raw)?;

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    let mut results = Vec::new();

    // SAFETY: `entry.dwSize` is initialized to `size_of::<PROCESSENTRY32W>()` and `snap` is valid.
    let first_ok = unsafe { Process32FirstW(snap.raw(), &mut entry).is_ok() };
    if !first_ok {
        return Ok(results);
    }

    loop {
        let nul_pos = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let exe_basename =
            String::from_utf16_lossy(&entry.szExeFile[..nul_pos]).to_ascii_lowercase();

        if entry.th32ProcessID != 0 && is_probably_roblox_basename(&exe_basename) {
            // Open with strictly minimal `PROCESS_QUERY_LIMITED_INFORMATION` to inspect full path + creation time.
            // SAFETY: Documented Win32 syscall taking PID by value.
            if let Ok(raw_proc) = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION,
                    false,
                    entry.th32ProcessID,
                )
            } {
                if let Ok(proc_handle) = ScopedHandle::new(raw_proc) {
                    if let Ok(identity) =
                        query_identity_from_handle(entry.th32ProcessID, proc_handle.raw())
                    {
                        if let Some(kind) =
                            classify_roblox_executable(&identity.exe_path_normalized)
                        {
                            results.push(RawProcessObserve {
                                identity,
                                kind,
                                parent_pid: entry.th32ParentProcessID,
                            });
                        }
                    }
                }
            }
        }

        // SAFETY: `entry.dwSize` remains valid for subsequent `Process32NextW` iterations.
        let next_ok = unsafe { Process32NextW(snap.raw(), &mut entry).is_ok() };
        if !next_ok {
            break;
        }
    }

    results.sort_by_key(|p| p.identity.pid);
    Ok(results)
}

fn read_memory_counters(handle: HANDLE) -> Result<(u64, u64), AppError> {
    let mut mem = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: `PROCESS_MEMORY_COUNTERS_EX` begins with the exact layout of `PROCESS_MEMORY_COUNTERS`
    // and passes `cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>()` as documented by MSDN for `K32GetProcessMemoryInfo`.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            handle,
            (&mut mem as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            mem.cb,
        )
        .as_bool()
    };
    if !ok {
        return Err(last_win32_error("K32GetProcessMemoryInfo"));
    }
    Ok((mem.WorkingSetSize as u64, mem.PrivateUsage as u64))
}

fn read_cpu_total_100ns(handle: HANDLE) -> Result<u64, AppError> {
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: Valid stack pointers and valid process handle with `PROCESS_QUERY_LIMITED_INFORMATION`.
    unsafe {
        GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user)
            .map_err(|_| last_win32_error("GetProcessTimes"))?;
    }
    Ok(filetime_to_u64(kernel).saturating_add(filetime_to_u64(user)))
}

fn decode_priority_class(raw: u32) -> CpuPriorityClass {
    if raw == IDLE_PRIORITY_CLASS.0 {
        CpuPriorityClass::Idle
    } else if raw == BELOW_NORMAL_PRIORITY_CLASS.0 {
        CpuPriorityClass::BelowNormal
    } else if raw == ABOVE_NORMAL_PRIORITY_CLASS.0 {
        CpuPriorityClass::AboveNormal
    } else if raw == HIGH_PRIORITY_CLASS.0 {
        CpuPriorityClass::High
    } else {
        CpuPriorityClass::Normal
    }
}

fn encode_priority_class(
    priority: CpuPriorityClass,
) -> windows::Win32::System::Threading::PROCESS_CREATION_FLAGS {
    match priority {
        CpuPriorityClass::Idle => IDLE_PRIORITY_CLASS,
        CpuPriorityClass::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS,
        CpuPriorityClass::Normal => NORMAL_PRIORITY_CLASS,
        CpuPriorityClass::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS,
        CpuPriorityClass::High => HIGH_PRIORITY_CLASS,
    }
}

pub fn sample_process_counters(
    expected: &crate::domain::SessionIdentity,
    fallback_system_mask: u64,
) -> Result<RawProcessCounters, AppError> {
    let handle = verify_and_open_process(
        expected,
        PROCESS_QUERY_LIMITED_INFORMATION,
        "sampling CPU and memory counters",
    )?;
    let wall_clock_100ns = current_wall_clock_100ns();
    let cpu_kernel_plus_user_100ns = read_cpu_total_100ns(handle.raw())?;
    let (working_set_bytes, private_bytes) = read_memory_counters(handle.raw())?;

    // SAFETY: `GetPriorityClass` accepts a handle with `PROCESS_QUERY_LIMITED_INFORMATION`.
    let raw_prio = unsafe { GetPriorityClass(handle.raw()) };
    let priority = if raw_prio == 0 {
        CpuPriorityClass::Normal
    } else {
        decode_priority_class(raw_prio)
    };

    // Query affinity mask if permitted (some Windows builds require `PROCESS_QUERY_INFORMATION`).
    let (proc_mask, sys_mask) = query_affinity_masks(expected, fallback_system_mask);

    Ok(RawProcessCounters {
        cpu_kernel_plus_user_100ns,
        wall_clock_100ns,
        working_set_bytes,
        private_bytes,
        priority,
        process_affinity_mask: proc_mask,
        system_affinity_mask: sys_mask,
    })
}

fn query_affinity_masks(
    expected: &crate::domain::SessionIdentity,
    fallback_sys: u64,
) -> (u64, u64) {
    if let Ok(handle) = verify_and_open_process(
        expected,
        PROCESS_QUERY_INFORMATION,
        "querying CPU affinity mask",
    ) {
        let mut proc_mask: usize = 0;
        let mut sys_mask: usize = 0;
        // SAFETY: Valid stack pointers and verified handle with `PROCESS_QUERY_INFORMATION`.
        let ok =
            unsafe { GetProcessAffinityMask(handle.raw(), &mut proc_mask, &mut sys_mask).is_ok() };
        if ok && sys_mask != 0 {
            return (proc_mask as u64, sys_mask as u64);
        }
    }
    (fallback_sys, fallback_sys)
}

pub fn sample_manager_self_counters() -> Result<RawSelfCounters, AppError> {
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle to our own process requiring no close.
    let self_handle = unsafe { GetCurrentProcess() };
    let wall_clock_100ns = current_wall_clock_100ns();
    let cpu_kernel_plus_user_100ns = read_cpu_total_100ns(self_handle)?;
    let (working_set_bytes, private_bytes) = read_memory_counters(self_handle)?;
    Ok(RawSelfCounters {
        cpu_kernel_plus_user_100ns,
        wall_clock_100ns,
        working_set_bytes,
        private_bytes,
    })
}

/// Safely trims unused physical pages from a verified Roblox process working set.
///
/// Uses documented `K32EmptyWorkingSet` with `PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA`.
/// Never enforces destructive hard commit/working-set caps.
pub fn trim_working_set(
    expected: &crate::domain::SessionIdentity,
) -> Result<(u64, u64, u64), AppError> {
    let handle = verify_and_open_process(expected, PROCESS_SET_QUOTA, "working-set memory trim")?;
    let (before_ws, private_bytes) = read_memory_counters(handle.raw())?;

    // SAFETY: `handle` is verified and opened with `PROCESS_SET_QUOTA`.
    let ok = unsafe { K32EmptyWorkingSet(handle.raw()).as_bool() };
    if !ok {
        return Err(last_win32_error("K32EmptyWorkingSet"));
    }

    let (after_ws, _) = read_memory_counters(handle.raw())?;
    Ok((before_ws, after_ws, private_bytes))
}

pub fn set_process_priority(
    expected: &crate::domain::SessionIdentity,
    priority: CpuPriorityClass,
) -> Result<(), AppError> {
    let handle = verify_and_open_process(
        expected,
        PROCESS_SET_INFORMATION,
        "setting CPU priority class",
    )?;
    let flag = encode_priority_class(priority);
    // SAFETY: `flag` is strictly one of Idle..=High (never Realtime) and `handle` is verified.
    unsafe {
        SetPriorityClass(handle.raw(), flag).map_err(|_| last_win32_error("SetPriorityClass"))?;
    }
    Ok(())
}

pub fn set_process_affinity(
    expected: &crate::domain::SessionIdentity,
    affinity_mask: u64,
    system_mask: u64,
) -> Result<(), AppError> {
    let safe_mask = enforce_safe_affinity_mask(affinity_mask, system_mask)?;
    let handle = verify_and_open_process(
        expected,
        PROCESS_SET_INFORMATION,
        "setting CPU processor affinity",
    )?;
    // SAFETY: `safe_mask` is non-zero and subset of valid system processors; `handle` is verified.
    unsafe {
        SetProcessAffinityMask(handle.raw(), safe_mask as usize)
            .map_err(|_| last_win32_error("SetProcessAffinityMask"))?;
    }
    Ok(())
}

/// Applies or removes Windows 10/11 EcoQoS (`ProcessPowerThrottling`) efficiency mode.
pub fn set_process_eco_qos(
    expected: &crate::domain::SessionIdentity,
    enabled: bool,
) -> Result<(), AppError> {
    let handle = verify_and_open_process(
        expected,
        PROCESS_SET_INFORMATION,
        "setting Windows EcoQoS efficiency mode",
    )?;

    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enabled {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };

    // SAFETY: `state` matches `PROCESS_POWER_THROTTLING_STATE` layout and `size_of` is exact.
    unsafe {
        SetProcessInformation(
            handle.raw(),
            PROCESS_INFORMATION_CLASS(ProcessPowerThrottling.0),
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .map_err(|_| last_win32_error("SetProcessInformation(ProcessPowerThrottling)"))?;
    }
    Ok(())
}

pub fn terminate_verified_process(
    expected: &crate::domain::SessionIdentity,
) -> Result<(), AppError> {
    let handle = verify_and_open_process(
        expected,
        PROCESS_TERMINATE,
        "terminating verified Roblox process",
    )?;
    // SAFETY: `handle` was strictly verified against `(pid, creation_time, exe_path)` immediately prior.
    unsafe {
        TerminateProcess(handle.raw(), 0).map_err(|_| last_win32_error("TerminateProcess"))?;
    }
    Ok(())
}

pub fn query_system_info() -> SystemHardwareSummary {
    let mut sys_info = SYSTEM_INFO::default();
    // SAFETY: `GetSystemInfo` populates a stack `SYSTEM_INFO` without failure modes.
    unsafe {
        GetSystemInfo(&mut sys_info);
    }

    let logical_processors = sys_info.dwNumberOfProcessors.max(1);
    let system_affinity_mask = if sys_info.dwActiveProcessorMask != 0 {
        sys_info.dwActiveProcessorMask as u64
    } else if logical_processors >= 64 {
        u64::MAX
    } else {
        (1u64 << logical_processors) - 1
    };

    let mut mem_status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `mem_status.dwLength` is initialized to exact struct size.
    let mem_ok = unsafe { GlobalMemoryStatusEx(&mut mem_status).is_ok() };

    let running_as_standard_user = !is_current_process_elevated();

    SystemHardwareSummary {
        logical_processors,
        system_affinity_mask,
        total_physical_memory_bytes: if mem_ok { mem_status.ullTotalPhys } else { 0 },
        available_physical_memory_bytes: if mem_ok { mem_status.ullAvailPhys } else { 0 },
        memory_load_percent: if mem_ok { mem_status.dwMemoryLoad } else { 0 },
        os_version_label: "Windows 10/11 x64".to_string(),
        running_as_standard_user,
    }
}

fn is_current_process_elevated() -> bool {
    let mut token = HANDLE::default();
    // SAFETY: Queries current process token with read-only `TOKEN_QUERY`.
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_ok() };
    if !opened {
        return false;
    }
    let Ok(scoped_token) = ScopedHandle::new(token) else {
        return false;
    };

    let mut elevation = TOKEN_ELEVATION::default();
    let mut ret_len: u32 = 0;
    // SAFETY: `elevation` buffer and `size_of::<TOKEN_ELEVATION>()` match `TokenElevation`.
    let ok = unsafe {
        GetTokenInformation(
            scoped_token.raw(),
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok()
    };
    ok && elevation.TokenIsElevated != 0
}
