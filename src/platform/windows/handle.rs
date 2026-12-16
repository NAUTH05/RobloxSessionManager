use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, FILETIME, HANDLE,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_ACCESS_RIGHTS,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::domain::{AppError, SessionIdentity};

/// RAII wrapper around a Win32 `HANDLE` guaranteeing `CloseHandle` on drop.
pub struct ScopedHandle(HANDLE);

impl ScopedHandle {
    /// Wraps a valid, non-null `HANDLE`.
    pub fn new(handle: HANDLE) -> Result<Self, AppError> {
        if handle.is_invalid() {
            return Err(last_win32_error("HANDLE validation"));
        }
        Ok(Self(handle))
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for ScopedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was validated non-null/non-invalid upon construction
            // and is exclusively owned by `ScopedHandle`.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

pub fn last_win32_error(api: &str) -> AppError {
    // SAFETY: `GetLastError` reads thread-local Win32 error state without side effects.
    let err = unsafe { GetLastError() };
    AppError::Win32Error {
        api: api.to_string(),
        code: err.0,
        message: format!("Win32 error code {}", err.0),
    }
}

/// Queries `(creation_time_100ns, exe_path)` from an already-opened process handle
/// with at least `PROCESS_QUERY_LIMITED_INFORMATION`.
pub fn query_identity_from_handle(pid: u32, handle: HANDLE) -> Result<SessionIdentity, AppError> {
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();

    // SAFETY: All four `FILETIME` pointers point to valid stack-allocated structs
    // and `handle` carries `PROCESS_QUERY_LIMITED_INFORMATION`.
    unsafe {
        GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user)
            .map_err(|_| last_win32_error("GetProcessTimes"))?;
    }

    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` has capacity `len` UTF-16 code units; `QueryFullProcessImageNameW`
    // writes at most `len` elements and updates `len` to the actual character count.
    unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .map_err(|_| last_win32_error("QueryFullProcessImageNameW"))?;
    }

    let exe_path = String::from_utf16_lossy(&buf[..len as usize]);
    Ok(SessionIdentity::new(
        pid,
        filetime_to_u64(creation),
        exe_path,
    ))
}

/// Opens `expected.pid` using least-privilege `PROCESS_QUERY_LIMITED_INFORMATION | extra_access`
/// and immediately verifies that the OS process creation timestamp and executable path
/// match `expected` before any caller operation proceeds.
pub fn verify_and_open_process(
    expected: &SessionIdentity,
    extra_access: PROCESS_ACCESS_RIGHTS,
    context: &str,
) -> Result<ScopedHandle, AppError> {
    // First open strictly with `PROCESS_QUERY_LIMITED_INFORMATION` so even if an extra right
    // is denied, we still accurately detect process exit vs PID reuse vs access denial.
    let probe_res = unsafe {
        // SAFETY: `OpenProcess` is a documented Win32 syscall taking value arguments.
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, expected.pid)
    };

    let probe_raw = match probe_res {
        Ok(h) => h,
        Err(_) => {
            // SAFETY: Thread-local Win32 error inspection.
            let code = unsafe { GetLastError() };
            if code == ERROR_ACCESS_DENIED {
                return Err(AppError::AccessDenied {
                    pid: expected.pid,
                    context: context.to_string(),
                });
            }
            return Err(AppError::ProcessExitedDuringOperation { pid: expected.pid });
        }
    };
    let probe_handle = ScopedHandle::new(probe_raw)?;
    let observed = query_identity_from_handle(expected.pid, probe_handle.raw())?;

    if !observed.matches_exact(expected) {
        return Err(AppError::PidReused { pid: expected.pid });
    }

    // Verify executable is still a classified official Roblox executable.
    if crate::security::classify_roblox_executable(&observed.exe_path_normalized).is_none() {
        return Err(AppError::SecurityViolation {
            reason: format!(
                "Refusing to operate on non-Roblox executable '{}'.",
                observed.exe_path_normalized
            ),
        });
    }

    if extra_access.0 == 0 || extra_access == PROCESS_QUERY_LIMITED_INFORMATION {
        return Ok(probe_handle);
    }

    let desired = PROCESS_QUERY_LIMITED_INFORMATION | extra_access;
    let full_res = unsafe {
        // SAFETY: Documented Win32 syscall with least-privilege flags.
        OpenProcess(desired, false, expected.pid)
    };

    let full_raw = match full_res {
        Ok(h) => h,
        Err(_) => {
            // SAFETY: Thread-local Win32 error inspection.
            let code = unsafe { GetLastError() };
            if code == ERROR_ACCESS_DENIED {
                return Err(AppError::AccessDenied {
                    pid: expected.pid,
                    context: context.to_string(),
                });
            }
            return Err(AppError::ProcessExitedDuringOperation { pid: expected.pid });
        }
    };
    let full_handle = ScopedHandle::new(full_raw)?;

    // Re-check creation timestamp on `full_handle` to eliminate any narrow TOCTOU window
    // between closing/opening `probe_handle` and `full_handle`.
    let reobserved = query_identity_from_handle(expected.pid, full_handle.raw())?;
    if !reobserved.matches_exact(expected) {
        return Err(AppError::PidReused { pid: expected.pid });
    }

    Ok(full_handle)
}
