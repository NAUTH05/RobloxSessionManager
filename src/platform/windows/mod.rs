//! Isolated native Windows Win32 implementation of [`crate::platform::PlatformBackend`].
//!
//! Security & safety guarantees:
//! - Every `unsafe` FFI call is encapsulated in this module tree and documented with `// SAFETY:`.
//! - No process handle is ever opened with `PROCESS_ALL_ACCESS`, `PROCESS_VM_READ`,
//!   `PROCESS_VM_WRITE`, `PROCESS_VM_OPERATION`, or `PROCESS_CREATE_THREAD`.
//! - Every process mutation re-verifies `(pid, creation_time_100ns, exe_path_normalized)` first.

pub mod gpu;
pub mod handle;
pub mod install;
pub mod process;
pub mod window;

use std::collections::HashMap;
use std::path::Path;

use windows::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use crate::domain::{
    AppError, CpuPriorityClass, MonitorDescriptor, SessionIdentity, WindowRect, WindowSnapshot,
};
use crate::platform::{
    OfficialGraphicsSummary, PlatformBackend, RawProcessCounters, RawProcessObserve,
    RawSelfCounters, RobloxInstallStatus, SystemHardwareSummary,
};

use self::gpu::GpuEngineSampler;

pub struct WindowsPlatformBackend {
    gpu_sampler: GpuEngineSampler,
    cached_system_mask: u64,
}

impl Default for WindowsPlatformBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsPlatformBackend {
    pub fn new() -> Self {
        enable_per_monitor_v2_dpi_awareness();
        let hw = process::query_system_info();
        Self {
            gpu_sampler: GpuEngineSampler::new(),
            cached_system_mask: hw.system_affinity_mask,
        }
    }
}

/// Opts the process into Per-Monitor-V2 DPI awareness before any HWND is created
/// so `EnumDisplayMonitors`, `GetWindowRect`, and `SetWindowPos` operate in true physical pixels
/// across mixed-DPI multi-monitor setups without blurry bitmap scaling.
pub fn enable_per_monitor_v2_dpi_awareness() {
    // SAFETY: Documented Win32 call; returns error benignly if already set by manifest or winit.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

impl PlatformBackend for WindowsPlatformBackend {
    fn query_system_info(&self) -> SystemHardwareSummary {
        process::query_system_info()
    }

    fn enumerate_roblox_processes(&self) -> Result<Vec<RawProcessObserve>, AppError> {
        process::enumerate_roblox_processes()
    }

    fn verify_process_identity(&self, expected: &SessionIdentity) -> Result<(), AppError> {
        let _handle = handle::verify_and_open_process(
            expected,
            PROCESS_QUERY_LIMITED_INFORMATION,
            "verifying process identity",
        )?;
        Ok(())
    }

    fn sample_process_counters(
        &self,
        expected: &SessionIdentity,
    ) -> Result<RawProcessCounters, AppError> {
        process::sample_process_counters(expected, self.cached_system_mask)
    }

    fn sample_manager_self_counters(&self) -> Result<RawSelfCounters, AppError> {
        process::sample_manager_self_counters()
    }

    fn sample_gpu_utilization_by_pid(&self, pids: &[u32]) -> Option<HashMap<u32, f32>> {
        self.gpu_sampler.sample_for_pids(pids)
    }

    fn notify_zero_sessions(&self) {
        self.gpu_sampler.hibernate();
    }

    fn trim_working_set(&self, expected: &SessionIdentity) -> Result<(u64, u64, u64), AppError> {
        process::trim_working_set(expected)
    }

    fn set_process_priority(
        &self,
        expected: &SessionIdentity,
        priority: CpuPriorityClass,
    ) -> Result<(), AppError> {
        process::set_process_priority(expected, priority)
    }

    fn set_process_affinity(
        &self,
        expected: &SessionIdentity,
        affinity_mask: u64,
    ) -> Result<(), AppError> {
        process::set_process_affinity(expected, affinity_mask, self.cached_system_mask)
    }

    fn set_process_eco_qos(
        &self,
        expected: &SessionIdentity,
        enabled: bool,
    ) -> Result<(), AppError> {
        process::set_process_eco_qos(expected, enabled)
    }

    fn request_graceful_close(
        &self,
        expected: &SessionIdentity,
        hwnd: Option<usize>,
    ) -> Result<(), AppError> {
        self.verify_process_identity(expected)?;
        if let Some(h) = hwnd {
            window::post_graceful_close(h, expected.pid)
        } else {
            Err(AppError::ValidationError {
                reason: "Process has no interactive top-level window for graceful WM_CLOSE."
                    .to_string(),
            })
        }
    }

    fn terminate_verified_process(&self, expected: &SessionIdentity) -> Result<(), AppError> {
        process::terminate_verified_process(expected)
    }

    fn enumerate_windows_for_pids(&self, pids: &[u32]) -> Result<Vec<WindowSnapshot>, AppError> {
        window::enumerate_windows_for_pids(pids)
    }

    fn enumerate_monitors(&self) -> Result<Vec<MonitorDescriptor>, AppError> {
        window::enumerate_monitors()
    }

    fn set_window_geometry(
        &self,
        hwnd: usize,
        expected_pid: u32,
        rect: WindowRect,
        always_on_top: Option<bool>,
        activate: bool,
    ) -> Result<(), AppError> {
        window::set_window_geometry(hwnd, expected_pid, rect, always_on_top, activate)
    }

    fn set_window_minimized(
        &self,
        hwnd: usize,
        expected_pid: u32,
        minimize: bool,
    ) -> Result<(), AppError> {
        window::set_window_minimized(hwnd, expected_pid, minimize)
    }

    fn focus_window(&self, hwnd: usize, expected_pid: u32) -> Result<(), AppError> {
        window::focus_window(hwnd, expected_pid)
    }

    fn set_window_label(
        &self,
        hwnd: usize,
        expected_pid: u32,
        new_title: &str,
    ) -> Result<(), AppError> {
        window::set_window_label(hwnd, expected_pid, new_title)
    }

    fn detect_roblox_installation(&self) -> RobloxInstallStatus {
        install::detect_roblox_installation()
    }

    fn inspect_official_graphics_settings(&self) -> OfficialGraphicsSummary {
        install::inspect_official_graphics_settings()
    }

    fn open_official_roblox_uri(&self, validated_uri: &str) -> Result<(), AppError> {
        install::open_official_roblox_uri(validated_uri)
    }

    fn open_local_folder_in_explorer(&self, path: &Path) -> Result<(), AppError> {
        install::open_local_folder_in_explorer(path)
    }
}
