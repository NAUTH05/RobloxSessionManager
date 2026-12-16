use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Composite identity for a tracked OS process.
///
/// Security & reliability invariant:
/// Windows aggressively reuses PIDs once handles close. Therefore equality and
/// pre-operation verification ALWAYS compare `(pid, creation_time_100ns, exe_path_normalized)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionIdentity {
    pub pid: u32,
    /// Windows FILETIME process creation timestamp in 100-nanosecond intervals since 1601-01-01 UTC.
    pub creation_time_100ns: u64,
    /// Lowercase normalized full executable path.
    pub exe_path_normalized: String,
}

impl SessionIdentity {
    pub fn new(pid: u32, creation_time_100ns: u64, exe_path: impl Into<String>) -> Self {
        let raw = exe_path.into();
        let normalized = raw.trim().replace('/', "\\").to_ascii_lowercase();
        Self {
            pid,
            creation_time_100ns,
            exe_path_normalized: normalized,
        }
    }

    /// Stable unique key for maps, UI tables, and logs.
    pub fn session_key(&self) -> String {
        format!("{}:{:016x}", self.pid, self.creation_time_100ns)
    }

    pub fn exe_file_name(&self) -> &str {
        self.exe_path_normalized
            .rsplit('\\')
            .next()
            .unwrap_or(&self.exe_path_normalized)
    }

    /// Checks whether `other` represents the exact same OS process instance.
    pub fn matches_exact(&self, other: &SessionIdentity) -> bool {
        self.pid == other.pid
            && self.creation_time_100ns == other.creation_time_100ns
            && self.exe_path_normalized == other.exe_path_normalized
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RobloxExecutableKind {
    /// Win32 / Hyperion desktop player (`RobloxPlayerBeta.exe`).
    DesktopPlayer,
    /// Microsoft Store / UWP player (`Windows10Universal.exe`).
    StorePlayer,
    /// Official bootstrapper / launcher (`RobloxPlayerLauncher.exe`, `RobloxPlayerInstaller.exe`).
    LauncherOrUpdater,
    /// Crash handler companion process (`RobloxCrashHandler.exe`).
    CrashHandler,
}

impl RobloxExecutableKind {
    pub fn is_playable_candidate(self) -> bool {
        matches!(self, Self::DesktopPlayer | Self::StorePlayer)
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::DesktopPlayer => "Roblox Desktop Client",
            Self::StorePlayer => "Roblox Store Client",
            Self::LauncherOrUpdater => "Bootstrapper / Updater",
            Self::CrashHandler => "Crash Handler Companion",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionClassification {
    /// Main playable Roblox client with an interactive top-level game/app window.
    PlayableWindow,
    /// Playable executable running without a visible top-level window (starting up, shutting down, or headless helper).
    BackgroundClient,
    /// Official launcher, updater, or crash-handler companion process.
    SupportProcess,
}

impl SessionClassification {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PlayableWindow => "Playable Window",
            Self::BackgroundClient => "Background Client",
            Self::SupportProcess => "Background Helper",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionLifecycleState {
    ActiveFocused,
    RunningVisible,
    Minimized,
    Background,
    NotResponding,
    StaleOrExited,
}

impl SessionLifecycleState {
    pub fn label(self) -> &'static str {
        match self {
            Self::ActiveFocused => "Focused",
            Self::RunningVisible => "Running",
            Self::Minimized => "Minimized",
            Self::Background => "Background",
            Self::NotResponding => "Not Responding",
            Self::StaleOrExited => "Exited",
        }
    }
}

/// Safe Windows process priority classes.
///
/// Security & stability invariant:
/// `REALTIME_PRIORITY_CLASS` is intentionally unrepresentable so user or preset policies
/// can never starve Windows kernel input, audio, or disk threads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
pub enum CpuPriorityClass {
    Idle,
    BelowNormal,
    #[default]
    Normal,
    AboveNormal,
    High,
}

impl CpuPriorityClass {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle (Low)",
            Self::BelowNormal => "Below Normal",
            Self::Normal => "Normal",
            Self::AboveNormal => "Above Normal",
            Self::High => "High",
        }
    }

    pub fn from_index(idx: i32) -> Self {
        match idx {
            0 => Self::Idle,
            1 => Self::BelowNormal,
            2 => Self::Normal,
            3 => Self::AboveNormal,
            4 => Self::High,
            _ => Self::Normal,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::Idle => 0,
            Self::BelowNormal => 1,
            Self::Normal => 2,
            Self::AboveNormal => 3,
            Self::High => 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl WindowRect {
    pub fn new(left: i32, top: i32, width: i32, height: i32) -> Self {
        Self {
            left,
            top,
            right: left + width.max(0),
            bottom: top + height.max(0),
        }
    }

    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowSnapshot {
    pub hwnd: usize,
    pub pid: u32,
    pub title: String,
    pub class_name: String,
    pub visible: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub focused: bool,
    pub always_on_top: bool,
    pub responsive: bool,
    pub rect: WindowRect,
    pub monitor_device: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorDescriptor {
    pub device_id: String,
    pub friendly_name: String,
    pub bounds: WindowRect,
    pub work_area: WindowRect,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub is_primary: bool,
}

impl MonitorDescriptor {
    pub fn scale_percent(&self) -> u32 {
        ((self.dpi_x as f32 / 96.0) * 100.0).round() as u32
    }
}

/// Original OS settings captured when a Roblox process is first observed,
/// enabling 100% non-destructive restoration on demand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessBaseline {
    pub original_priority: CpuPriorityClass,
    pub original_affinity_mask: u64,
    pub system_affinity_mask: u64,
    pub original_window_title: Option<String>,
    pub original_window_rect: Option<WindowRect>,
    pub original_always_on_top: bool,
}

/// Safe per-session or global working-set optimization policy.
///
/// Distinguishes soft working-set trimming from private committed memory and
/// never enforces hard destructive commit quotas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryPolicy {
    pub auto_trim_enabled: bool,
    /// Soft working-set trigger threshold in MiB. Trimming runs only when working set >= this value.
    pub threshold_mb: u64,
    /// Hysteresis lower watermark in MiB. After a trim, if memory stays near threshold, cooldown and
    /// hysteresis prevent rapid thrashing; re-arms cleanly once working set dips below `rearm_below_mb`
    /// or exceeds `threshold_mb + hysteresis_step_mb` after full cooldown.
    pub rearm_below_mb: u64,
    /// Minimum seconds between trims on the same session (clamped to >= 30s).
    pub cooldown_secs: u64,
    /// Temporarily skip automatic trimming while the user is actively focused on this session window.
    pub suspend_when_foreground: bool,
    /// Operator-initiated temporary pause for this session.
    pub manually_suspended: bool,
}

impl Default for MemoryPolicy {
    fn default() -> Self {
        Self {
            auto_trim_enabled: false,
            threshold_mb: 1400,
            rearm_below_mb: 1100,
            cooldown_secs: 90,
            suspend_when_foreground: true,
            manually_suspended: false,
        }
    }
}

impl MemoryPolicy {
    pub fn sanitized(mut self) -> Self {
        self.threshold_mb = self.threshold_mb.clamp(256, 65_536);
        self.cooldown_secs = self.cooldown_secs.clamp(30, 86_400);
        if self.rearm_below_mb >= self.threshold_mb {
            self.rearm_below_mb = (self.threshold_mb * 80 / 100).max(192);
        }
        self
    }
}

/// Safe CPU scheduling policy for a tracked Roblox process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuPolicy {
    pub enabled: bool,
    pub adaptive_foreground_background: bool,
    pub foreground_priority: CpuPriorityClass,
    pub background_priority: CpuPriorityClass,
    /// Optional logical processor bitmask (`None` = allow all system processors).
    pub affinity_mask: Option<u64>,
    /// Enable Windows EcoQoS (`PROCESS_POWER_THROTTLING_EXECUTION_SPEED`) while session is in background.
    pub background_eco_qos: bool,
}

impl Default for CpuPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            adaptive_foreground_background: true,
            foreground_priority: CpuPriorityClass::Normal,
            background_priority: CpuPriorityClass::BelowNormal,
            affinity_mask: None,
            background_eco_qos: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessMetricsSample {
    pub timestamp_utc: DateTime<Utc>,
    /// Normalized 0.0..=100.0% across all logical processors.
    pub cpu_percent: f32,
    /// Physical RAM pages currently mapped into process working set (affected by trimming).
    pub working_set_bytes: u64,
    /// Private committed virtual memory owned exclusively by the process (NOT reduced by working-set trim).
    pub private_bytes: u64,
    /// Measured GPU 3D/Copy/Compute engine utilization % if Windows PDH counters are available.
    pub gpu_percent: Option<f32>,
    pub uptime_secs: u64,
    pub priority: CpuPriorityClass,
    pub affinity_mask: u64,
    pub eco_qos_active: bool,
    pub window_visible: bool,
    pub window_minimized: bool,
    pub window_focused: bool,
    pub responsive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrimOutcome {
    pub session_key: String,
    pub pid: u32,
    pub alias: String,
    pub timestamp_utc: DateTime<Utc>,
    pub before_working_set_bytes: u64,
    pub after_working_set_bytes: u64,
    pub private_bytes_snapshot: u64,
    pub automatic: bool,
}

impl TrimOutcome {
    pub fn reclaimed_working_set_bytes(&self) -> i64 {
        self.before_working_set_bytes as i64 - self.after_working_set_bytes as i64
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AggregateTelemetry {
    pub active_playable_sessions: usize,
    pub background_helper_processes: usize,
    pub roblox_total_cpu_percent: f32,
    pub roblox_total_working_set_bytes: u64,
    pub roblox_total_private_bytes: u64,
    pub roblox_total_gpu_percent: Option<f32>,
    pub manager_cpu_percent: f32,
    pub manager_working_set_bytes: u64,
    pub manager_private_bytes: u64,
    pub system_memory_load_percent: u32,
    pub system_total_phys_bytes: u64,
    pub system_avail_phys_bytes: u64,
    pub sampling_interval_ms: u64,
    pub gpu_counter_available: bool,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AppError {
    #[error("Roblox does not appear to be installed under standard user paths. Install the official Roblox Player from roblox.com or Microsoft Store first.")]
    RobloxNotInstalled,

    #[error("No active Roblox processes are currently running.")]
    NoSessionsRunning,

    #[error("The target Roblox process (PID {pid}) closed before the operation could complete.")]
    ProcessExitedDuringOperation { pid: u32 },

    #[error("Safety abort: PID {pid} was reused by Windows for a different process instance. Stale reference blocked.")]
    PidReused { pid: u32 },

    #[error("The target Roblox window handle (0x{hwnd:X}) is no longer valid or was recreated. Refreshing window list.")]
    WindowInvalidOrRecreated { hwnd: usize },

    #[error("Access denied by Windows when operating on PID {pid}: {context}. The process may run at a higher integrity level or under anti-tamper protection.")]
    AccessDenied { pid: u32, context: String },

    #[error("Operation requires elevated permissions that Roblox Session Manager intentionally avoids in standard-user mode: {detail}")]
    PrivilegeRequired { detail: String },

    #[error("Target display '{device}' was disconnected. Falling back to the primary monitor work area.")]
    MonitorDisconnected { device: String },

    #[error("Configuration error: {message}")]
    ConfigError { message: String },

    #[error("Preset references session alias/slot '{reference}' which is not currently active.")]
    MissingProfileSession { reference: String },

    #[error("Concurrent Roblox launch limitation: {explanation}")]
    ConcurrentSessionsUnsupported { explanation: String },

    #[error("Security policy blocked input: {reason}")]
    SecurityViolation { reason: String },

    #[error("Invalid parameter: {reason}")]
    ValidationError { reason: String },

    #[error("Windows API error in {api}: {message} (code 0x{code:08X})")]
    Win32Error {
        api: String,
        code: u32,
        message: String,
    },
}
