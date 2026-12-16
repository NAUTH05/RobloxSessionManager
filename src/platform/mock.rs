use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::domain::{
    AppError, CpuPriorityClass, MonitorDescriptor, RobloxExecutableKind, SessionIdentity,
    WindowRect, WindowSnapshot,
};
use crate::platform::{
    OfficialGraphicsSummary, PlatformBackend, RawProcessCounters, RawProcessObserve,
    RawSelfCounters, RobloxInstallStatus, SystemHardwareSummary,
};

#[derive(Debug, Clone)]
pub struct FakeProcessRecord {
    pub identity: SessionIdentity,
    pub kind: RobloxExecutableKind,
    pub parent_pid: u32,
    pub cpu_100ns: u64,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
    pub priority: CpuPriorityClass,
    pub affinity_mask: u64,
    pub eco_qos: bool,
    pub gpu_percent: Option<f32>,
    /// Amount of working set reclaimed when `trim_working_set` is called.
    pub trim_reclaim_bytes: u64,
    pub deny_access: bool,
}

#[derive(Debug)]
struct MockState {
    wall_clock_100ns: u64,
    hardware: SystemHardwareSummary,
    install_status: RobloxInstallStatus,
    graphics_summary: OfficialGraphicsSummary,
    processes: HashMap<u32, FakeProcessRecord>,
    windows: HashMap<usize, WindowSnapshot>,
    monitors: Vec<MonitorDescriptor>,
    gpu_available: bool,
    zero_sessions_notified_count: usize,
    launched_uris: Vec<String>,
    simulate_concurrent_launch_blocked: bool,
    spawn_on_launch: bool,
    next_spawn_pid: u32,
}

/// Deterministic in-memory Windows backend used for unit and integration testing
/// (PID reuse simulation, monitor disconnects, memory trimming hysteresis, CPU restoration, etc.).
#[derive(Debug, Clone)]
pub struct MockPlatformBackend {
    state: Arc<Mutex<MockState>>,
}

impl Default for MockPlatformBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockPlatformBackend {
    pub fn new() -> Self {
        let primary_monitor = MonitorDescriptor {
            device_id: "\\\\.\\DISPLAY1".to_string(),
            friendly_name: "Primary Display (1920x1080 @ 100%)".to_string(),
            bounds: WindowRect::new(0, 0, 1920, 1080),
            work_area: WindowRect::new(0, 0, 1920, 1032), // 48px taskbar excluded
            dpi_x: 96,
            dpi_y: 96,
            is_primary: true,
        };

        let secondary_hidpi = MonitorDescriptor {
            device_id: "\\\\.\\DISPLAY2".to_string(),
            friendly_name: "Secondary 4K Display (3840x2160 @ 150%)".to_string(),
            bounds: WindowRect::new(1920, 0, 3840, 2160),
            work_area: WindowRect::new(1920, 0, 3840, 2088),
            dpi_x: 144,
            dpi_y: 144,
            is_primary: false,
        };

        Self {
            state: Arc::new(Mutex::new(MockState {
                wall_clock_100ns: 133_000_000_000_000_000,
                hardware: SystemHardwareSummary {
                    logical_processors: 12,
                    system_affinity_mask: 0x0FFF,
                    total_physical_memory_bytes: 16 * 1024 * 1024 * 1024,
                    available_physical_memory_bytes: 8 * 1024 * 1024 * 1024,
                    memory_load_percent: 50,
                    os_version_label: "Windows 11 x64 (Mock Test Harness)".to_string(),
                    running_as_standard_user: true,
                },
                install_status: RobloxInstallStatus {
                    desktop_player_installed: true,
                    store_player_installed: false,
                    protocol_handler_registered: true,
                    detected_version_folder: None,
                    global_settings_xml_path: None,
                },
                graphics_summary: OfficialGraphicsSummary {
                    settings_xml_exists: true,
                    settings_xml_path: None,
                    configured_framerate_cap: Some(120),
                    saved_quality_level: Some(5),
                    fullscreen_preferred: Some(false),
                    client_app_settings_exists: false,
                    allowlisted_fast_flags_count: 0,
                    guidance_note: "Mock official Roblox graphics summary.".to_string(),
                },
                processes: HashMap::new(),
                windows: HashMap::new(),
                monitors: vec![primary_monitor, secondary_hidpi],
                gpu_available: true,
                zero_sessions_notified_count: 0,
                launched_uris: Vec::new(),
                simulate_concurrent_launch_blocked: false,
                spawn_on_launch: true,
                next_spawn_pid: 40_000,
            })),
        }
    }

    pub fn advance_clock_ms(&self, delta_ms: u64) {
        if let Ok(mut guard) = self.state.lock() {
            guard.wall_clock_100ns += delta_ms * 10_000;
        }
    }

    pub fn current_clock_100ns(&self) -> u64 {
        self.state.lock().unwrap().wall_clock_100ns
    }

    pub fn upsert_process(&self, record: FakeProcessRecord) {
        let mut guard = self.state.lock().unwrap();
        guard.processes.insert(record.identity.pid, record);
    }

    pub fn remove_process(&self, pid: u32) {
        let mut guard = self.state.lock().unwrap();
        guard.processes.remove(&pid);
        guard.windows.retain(|_, w| w.pid != pid);
    }

    /// Simulates Windows reusing `pid` for an unrelated process (or a newly spawned Roblox process)
    /// with a newer creation timestamp and/or different executable path.
    pub fn simulate_pid_reuse(&self, pid: u32, new_creation_100ns: u64, new_exe_path: &str) {
        let mut guard = self.state.lock().unwrap();
        let identity = SessionIdentity::new(pid, new_creation_100ns, new_exe_path);
        guard.processes.insert(
            pid,
            FakeProcessRecord {
                identity,
                kind: RobloxExecutableKind::DesktopPlayer,
                parent_pid: 1000,
                cpu_100ns: 0,
                working_set_bytes: 200 * 1024 * 1024,
                private_bytes: 180 * 1024 * 1024,
                priority: CpuPriorityClass::Normal,
                affinity_mask: 0x0FFF,
                eco_qos: false,
                gpu_percent: None,
                trim_reclaim_bytes: 0,
                deny_access: false,
            },
        );
    }

    pub fn upsert_window(&self, win: WindowSnapshot) {
        let mut guard = self.state.lock().unwrap();
        guard.windows.insert(win.hwnd, win);
    }

    pub fn set_window_responsive(&self, hwnd: usize, responsive: bool) {
        let mut guard = self.state.lock().unwrap();
        if let Some(w) = guard.windows.get_mut(&hwnd) {
            w.responsive = responsive;
        }
    }

    pub fn set_monitors(&self, monitors: Vec<MonitorDescriptor>) {
        let mut guard = self.state.lock().unwrap();
        guard.monitors = monitors;
    }

    pub fn disconnect_monitor(&self, device_id: &str) {
        let mut guard = self.state.lock().unwrap();
        guard.monitors.retain(|m| m.device_id != device_id);
    }

    pub fn set_install_status(&self, status: RobloxInstallStatus) {
        self.state.lock().unwrap().install_status = status;
    }

    pub fn set_simulate_concurrent_launch_blocked(&self, blocked: bool) {
        let mut guard = self.state.lock().unwrap();
        guard.simulate_concurrent_launch_blocked = blocked;
        guard.spawn_on_launch = !blocked;
    }

    pub fn get_process(&self, pid: u32) -> Option<FakeProcessRecord> {
        self.state.lock().unwrap().processes.get(&pid).cloned()
    }

    pub fn get_window(&self, hwnd: usize) -> Option<WindowSnapshot> {
        self.state.lock().unwrap().windows.get(&hwnd).cloned()
    }

    pub fn zero_sessions_notified_count(&self) -> usize {
        self.state.lock().unwrap().zero_sessions_notified_count
    }

    pub fn launched_uris(&self) -> Vec<String> {
        self.state.lock().unwrap().launched_uris.clone()
    }
}

impl PlatformBackend for MockPlatformBackend {
    fn query_system_info(&self) -> SystemHardwareSummary {
        self.state.lock().unwrap().hardware.clone()
    }

    fn enumerate_roblox_processes(&self) -> Result<Vec<RawProcessObserve>, AppError> {
        let guard = self.state.lock().unwrap();
        let mut out = Vec::new();
        for rec in guard.processes.values() {
            if crate::security::classify_roblox_executable(&rec.identity.exe_path_normalized)
                .is_some()
            {
                out.push(RawProcessObserve {
                    identity: rec.identity.clone(),
                    kind: rec.kind,
                    parent_pid: rec.parent_pid,
                });
            }
        }
        out.sort_by_key(|p| p.identity.pid);
        Ok(out)
    }

    fn verify_process_identity(&self, expected: &SessionIdentity) -> Result<(), AppError> {
        let guard = self.state.lock().unwrap();
        let Some(rec) = guard.processes.get(&expected.pid) else {
            return Err(AppError::ProcessExitedDuringOperation { pid: expected.pid });
        };
        if !rec.identity.matches_exact(expected) {
            return Err(AppError::PidReused { pid: expected.pid });
        }
        if rec.deny_access {
            return Err(AppError::AccessDenied {
                pid: expected.pid,
                context: "Simulated OS integrity restriction".to_string(),
            });
        }
        Ok(())
    }

    fn sample_process_counters(
        &self,
        expected: &SessionIdentity,
    ) -> Result<RawProcessCounters, AppError> {
        self.verify_process_identity(expected)?;
        let guard = self.state.lock().unwrap();
        let rec = guard.processes.get(&expected.pid).unwrap();
        Ok(RawProcessCounters {
            cpu_kernel_plus_user_100ns: rec.cpu_100ns,
            wall_clock_100ns: guard.wall_clock_100ns,
            working_set_bytes: rec.working_set_bytes,
            private_bytes: rec.private_bytes,
            priority: rec.priority,
            process_affinity_mask: rec.affinity_mask,
            system_affinity_mask: guard.hardware.system_affinity_mask,
        })
    }

    fn sample_manager_self_counters(&self) -> Result<RawSelfCounters, AppError> {
        let guard = self.state.lock().unwrap();
        Ok(RawSelfCounters {
            cpu_kernel_plus_user_100ns: 1_500_000,
            wall_clock_100ns: guard.wall_clock_100ns,
            working_set_bytes: 24 * 1024 * 1024,
            private_bytes: 18 * 1024 * 1024,
        })
    }

    fn sample_gpu_utilization_by_pid(&self, pids: &[u32]) -> Option<HashMap<u32, f32>> {
        let guard = self.state.lock().unwrap();
        if !guard.gpu_available {
            return None;
        }
        let mut map = HashMap::new();
        for &pid in pids {
            if let Some(rec) = guard.processes.get(&pid) {
                if let Some(gpu) = rec.gpu_percent {
                    map.insert(pid, gpu);
                }
            }
        }
        Some(map)
    }

    fn notify_zero_sessions(&self) {
        self.state.lock().unwrap().zero_sessions_notified_count += 1;
    }

    fn trim_working_set(&self, expected: &SessionIdentity) -> Result<(u64, u64, u64), AppError> {
        self.verify_process_identity(expected)?;
        let mut guard = self.state.lock().unwrap();
        let rec = guard.processes.get_mut(&expected.pid).unwrap();
        let before = rec.working_set_bytes;
        let after = before.saturating_sub(rec.trim_reclaim_bytes);
        rec.working_set_bytes = after;
        Ok((before, after, rec.private_bytes))
    }

    fn set_process_priority(
        &self,
        expected: &SessionIdentity,
        priority: CpuPriorityClass,
    ) -> Result<(), AppError> {
        self.verify_process_identity(expected)?;
        let mut guard = self.state.lock().unwrap();
        guard.processes.get_mut(&expected.pid).unwrap().priority = priority;
        Ok(())
    }

    fn set_process_affinity(
        &self,
        expected: &SessionIdentity,
        affinity_mask: u64,
    ) -> Result<(), AppError> {
        self.verify_process_identity(expected)?;
        let mut guard = self.state.lock().unwrap();
        let clean = crate::security::enforce_safe_affinity_mask(
            affinity_mask,
            guard.hardware.system_affinity_mask,
        )?;
        guard
            .processes
            .get_mut(&expected.pid)
            .unwrap()
            .affinity_mask = clean;
        Ok(())
    }

    fn set_process_eco_qos(
        &self,
        expected: &SessionIdentity,
        enabled: bool,
    ) -> Result<(), AppError> {
        self.verify_process_identity(expected)?;
        let mut guard = self.state.lock().unwrap();
        guard.processes.get_mut(&expected.pid).unwrap().eco_qos = enabled;
        Ok(())
    }

    fn request_graceful_close(
        &self,
        expected: &SessionIdentity,
        _hwnd: Option<usize>,
    ) -> Result<(), AppError> {
        self.verify_process_identity(expected)?;
        self.remove_process(expected.pid);
        Ok(())
    }

    fn terminate_verified_process(&self, expected: &SessionIdentity) -> Result<(), AppError> {
        self.verify_process_identity(expected)?;
        self.remove_process(expected.pid);
        Ok(())
    }

    fn enumerate_windows_for_pids(&self, pids: &[u32]) -> Result<Vec<WindowSnapshot>, AppError> {
        let guard = self.state.lock().unwrap();
        let mut out: Vec<WindowSnapshot> = guard
            .windows
            .values()
            .filter(|w| pids.contains(&w.pid))
            .cloned()
            .collect();
        out.sort_by_key(|w| w.hwnd);
        Ok(out)
    }

    fn enumerate_monitors(&self) -> Result<Vec<MonitorDescriptor>, AppError> {
        Ok(self.state.lock().unwrap().monitors.clone())
    }

    fn set_window_geometry(
        &self,
        hwnd: usize,
        expected_pid: u32,
        rect: WindowRect,
        always_on_top: Option<bool>,
        activate: bool,
    ) -> Result<(), AppError> {
        let mut guard = self.state.lock().unwrap();
        let Some(win) = guard.windows.get_mut(&hwnd) else {
            return Err(AppError::WindowInvalidOrRecreated { hwnd });
        };
        if win.pid != expected_pid {
            return Err(AppError::PidReused { pid: expected_pid });
        }
        win.rect = rect;
        win.minimized = false;
        if let Some(top) = always_on_top {
            win.always_on_top = top;
        }
        if activate {
            for other in guard.windows.values_mut() {
                other.focused = other.hwnd == hwnd;
            }
        }
        Ok(())
    }

    fn set_window_minimized(
        &self,
        hwnd: usize,
        expected_pid: u32,
        minimize: bool,
    ) -> Result<(), AppError> {
        let mut guard = self.state.lock().unwrap();
        let Some(win) = guard.windows.get_mut(&hwnd) else {
            return Err(AppError::WindowInvalidOrRecreated { hwnd });
        };
        if win.pid != expected_pid {
            return Err(AppError::PidReused { pid: expected_pid });
        }
        win.minimized = minimize;
        if minimize {
            win.focused = false;
        }
        Ok(())
    }

    fn focus_window(&self, hwnd: usize, expected_pid: u32) -> Result<(), AppError> {
        let mut guard = self.state.lock().unwrap();
        let Some(win) = guard.windows.get(&hwnd) else {
            return Err(AppError::WindowInvalidOrRecreated { hwnd });
        };
        if win.pid != expected_pid {
            return Err(AppError::PidReused { pid: expected_pid });
        }
        for w in guard.windows.values_mut() {
            w.focused = w.hwnd == hwnd;
            if w.hwnd == hwnd {
                w.minimized = false;
            }
        }
        Ok(())
    }

    fn set_window_label(
        &self,
        hwnd: usize,
        expected_pid: u32,
        new_title: &str,
    ) -> Result<(), AppError> {
        let mut guard = self.state.lock().unwrap();
        let Some(win) = guard.windows.get_mut(&hwnd) else {
            return Err(AppError::WindowInvalidOrRecreated { hwnd });
        };
        if win.pid != expected_pid {
            return Err(AppError::PidReused { pid: expected_pid });
        }
        win.title = new_title.to_string();
        Ok(())
    }

    fn detect_roblox_installation(&self) -> RobloxInstallStatus {
        self.state.lock().unwrap().install_status.clone()
    }

    fn inspect_official_graphics_settings(&self) -> OfficialGraphicsSummary {
        self.state.lock().unwrap().graphics_summary.clone()
    }

    fn open_official_roblox_uri(&self, validated_uri: &str) -> Result<(), AppError> {
        let clean = crate::security::to_launch_protocol_uri(validated_uri)?;
        let mut guard = self.state.lock().unwrap();
        if !guard.install_status.any_installed() {
            return Err(AppError::RobloxNotInstalled);
        }
        guard.launched_uris.push(clean);
        if guard.spawn_on_launch {
            let pid = guard.next_spawn_pid;
            guard.next_spawn_pid += 1;
            let created = guard.wall_clock_100ns;
            let identity = SessionIdentity::new(
                pid,
                created,
                "C:\\Users\\Test\\AppData\\Local\\Roblox\\Versions\\version-abc\\RobloxPlayerBeta.exe",
            );
            guard.processes.insert(
                pid,
                FakeProcessRecord {
                    identity,
                    kind: RobloxExecutableKind::DesktopPlayer,
                    parent_pid: 1000,
                    cpu_100ns: 100_000,
                    working_set_bytes: 950 * 1024 * 1024,
                    private_bytes: 820 * 1024 * 1024,
                    priority: CpuPriorityClass::Normal,
                    affinity_mask: 0x0FFF,
                    eco_qos: false,
                    gpu_percent: Some(18.5),
                    trim_reclaim_bytes: 250 * 1024 * 1024,
                    deny_access: false,
                },
            );
            let hwnd = 0x10000 + pid as usize;
            guard.windows.insert(
                hwnd,
                WindowSnapshot {
                    hwnd,
                    pid,
                    title: "Roblox".to_string(),
                    class_name: "WINDOWSCLIENT".to_string(),
                    visible: true,
                    minimized: false,
                    maximized: false,
                    focused: true,
                    always_on_top: false,
                    responsive: true,
                    rect: WindowRect::new(100, 100, 1280, 720),
                    monitor_device: Some("\\\\.\\DISPLAY1".to_string()),
                },
            );
        }
        Ok(())
    }

    fn open_local_folder_in_explorer(&self, _path: &Path) -> Result<(), AppError> {
        Ok(())
    }
}
