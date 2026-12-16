pub mod mock;
#[cfg(windows)]
pub mod windows;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::domain::{
    AppError, CpuPriorityClass, MonitorDescriptor, RobloxExecutableKind, SessionIdentity,
    WindowRect, WindowSnapshot,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawProcessObserve {
    pub identity: SessionIdentity,
    pub kind: RobloxExecutableKind,
    pub parent_pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawProcessCounters {
    /// Process kernel + user time in 100-nanosecond units (`FILETIME` ticks).
    pub cpu_kernel_plus_user_100ns: u64,
    /// Wall-clock observation timestamp in 100-nanosecond units (`FILETIME` ticks).
    pub wall_clock_100ns: u64,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
    pub priority: CpuPriorityClass,
    pub process_affinity_mask: u64,
    pub system_affinity_mask: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawSelfCounters {
    pub cpu_kernel_plus_user_100ns: u64,
    pub wall_clock_100ns: u64,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemHardwareSummary {
    pub logical_processors: u32,
    pub system_affinity_mask: u64,
    pub total_physical_memory_bytes: u64,
    pub available_physical_memory_bytes: u64,
    pub memory_load_percent: u32,
    pub os_version_label: String,
    pub running_as_standard_user: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RobloxInstallStatus {
    pub desktop_player_installed: bool,
    pub store_player_installed: bool,
    pub protocol_handler_registered: bool,
    pub detected_version_folder: Option<PathBuf>,
    pub global_settings_xml_path: Option<PathBuf>,
}

impl RobloxInstallStatus {
    pub fn any_installed(&self) -> bool {
        self.desktop_player_installed
            || self.store_player_installed
            || self.protocol_handler_registered
    }
}

/// Read-only inspection summary of Roblox's legitimate `GlobalBasicSettings_13.xml`
/// and allowlisted `ClientAppSettings.json` (if present).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfficialGraphicsSummary {
    pub settings_xml_exists: bool,
    pub settings_xml_path: Option<PathBuf>,
    pub configured_framerate_cap: Option<i32>,
    pub saved_quality_level: Option<i32>,
    pub fullscreen_preferred: Option<bool>,
    pub client_app_settings_exists: bool,
    pub allowlisted_fast_flags_count: usize,
    pub guidance_note: String,
}

/// Abstraction over all OS process, memory, CPU, window, monitor, and launcher APIs.
///
/// Enables deterministic unit and integration testing with [`mock::MockPlatformBackend`]
/// while isolating all `unsafe` Win32 FFI inside `platform::windows`.
pub trait PlatformBackend: Send + Sync {
    fn query_system_info(&self) -> SystemHardwareSummary;

    fn enumerate_roblox_processes(&self) -> Result<Vec<RawProcessObserve>, AppError>;

    /// Verifies that `expected.pid` still exists AND its creation timestamp + normalized image path
    /// match `expected`. Returns `Err(AppError::PidReused)` on mismatch.
    fn verify_process_identity(&self, expected: &SessionIdentity) -> Result<(), AppError>;

    fn sample_process_counters(
        &self,
        expected: &SessionIdentity,
    ) -> Result<RawProcessCounters, AppError>;

    fn sample_manager_self_counters(&self) -> Result<RawSelfCounters, AppError>;

    /// Returns per-PID GPU utilization % if Windows `GPU Engine` PDH counters are available.
    /// Never fabricates numbers; returns `None` if unavailable or disabled.
    fn sample_gpu_utilization_by_pid(&self, pids: &[u32]) -> Option<HashMap<u32, f32>>;

    /// Releases expensive performance counter handles when zero Roblox processes are running.
    fn notify_zero_sessions(&self);

    /// Safely trims the working set of a verified Roblox process using `K32EmptyWorkingSet`.
    /// Returns `(before_working_set_bytes, after_working_set_bytes, private_bytes_snapshot)`.
    fn trim_working_set(&self, expected: &SessionIdentity) -> Result<(u64, u64, u64), AppError>;

    fn set_process_priority(
        &self,
        expected: &SessionIdentity,
        priority: CpuPriorityClass,
    ) -> Result<(), AppError>;

    fn set_process_affinity(
        &self,
        expected: &SessionIdentity,
        affinity_mask: u64,
    ) -> Result<(), AppError>;

    fn set_process_eco_qos(
        &self,
        expected: &SessionIdentity,
        enabled: bool,
    ) -> Result<(), AppError>;

    /// Posts `WM_CLOSE` to the verified session window if present.
    fn request_graceful_close(
        &self,
        expected: &SessionIdentity,
        hwnd: Option<usize>,
    ) -> Result<(), AppError>;

    /// Terminates a verified Roblox process only after explicit user confirmation.
    fn terminate_verified_process(&self, expected: &SessionIdentity) -> Result<(), AppError>;

    fn enumerate_windows_for_pids(&self, pids: &[u32]) -> Result<Vec<WindowSnapshot>, AppError>;

    fn enumerate_monitors(&self) -> Result<Vec<MonitorDescriptor>, AppError>;

    fn set_window_geometry(
        &self,
        hwnd: usize,
        expected_pid: u32,
        rect: WindowRect,
        always_on_top: Option<bool>,
        activate: bool,
    ) -> Result<(), AppError>;

    fn set_window_minimized(
        &self,
        hwnd: usize,
        expected_pid: u32,
        minimize: bool,
    ) -> Result<(), AppError>;

    fn focus_window(&self, hwnd: usize, expected_pid: u32) -> Result<(), AppError>;

    fn set_window_label(
        &self,
        hwnd: usize,
        expected_pid: u32,
        new_title: &str,
    ) -> Result<(), AppError>;

    fn detect_roblox_installation(&self) -> RobloxInstallStatus;

    fn inspect_official_graphics_settings(&self) -> OfficialGraphicsSummary;

    fn open_official_roblox_uri(&self, validated_uri: &str) -> Result<(), AppError>;

    fn open_local_folder_in_explorer(&self, path: &Path) -> Result<(), AppError>;
}
