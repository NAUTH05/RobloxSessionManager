use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use roblox_session_manager::config::MonitoringPreferences;
use roblox_session_manager::domain::{
    AppError, CpuPriorityClass, MemoryPolicy, RobloxExecutableKind, SessionIdentity, WindowRect,
    WindowSnapshot,
};
use roblox_session_manager::logging::ActivityLogger;
use roblox_session_manager::memory::MemoryOptimizer;
use roblox_session_manager::monitoring::PerformanceMonitor;
use roblox_session_manager::platform::mock::{FakeProcessRecord, MockPlatformBackend};
use roblox_session_manager::platform::PlatformBackend;
use roblox_session_manager::sessions::SessionRegistry;

#[test]
fn integration_access_denied_and_low_yield_trim_streak_auto_suspension() {
    let mock = Arc::new(MockPlatformBackend::new());
    let logger = ActivityLogger::default();

    // Process 1: Access Denied simulation
    let denied_id = SessionIdentity::new(
        3100,
        133_900_000_000_000_001,
        "C:\\Users\\Alice\\AppData\\Local\\Roblox\\Versions\\v1\\RobloxPlayerBeta.exe",
    );
    mock.upsert_process(FakeProcessRecord {
        identity: denied_id.clone(),
        kind: RobloxExecutableKind::DesktopPlayer,
        parent_pid: 100,
        cpu_100ns: 1000,
        working_set_bytes: 1600 * 1024 * 1024,
        private_bytes: 1500 * 1024 * 1024,
        priority: CpuPriorityClass::Normal,
        affinity_mask: 0x0FFF,
        eco_qos: false,
        gpu_percent: None,
        trim_reclaim_bytes: 0,
        deny_access: true,
    });

    let err = mock
        .set_process_priority(&denied_id, CpuPriorityClass::BelowNormal)
        .unwrap_err();
    assert!(matches!(err, AppError::AccessDenied { pid: 3100, .. }));
    mock.remove_process(3100);

    // Process 2: Hot working set where each trim yields only 2 MiB (< 16 MiB threshold).
    // After 3 low-yield automatic trims, the watchdog MUST auto-suspend automatic trimming!
    let hot_id = SessionIdentity::new(
        3200,
        133_900_000_000_000_002,
        "C:\\Users\\Alice\\AppData\\Local\\Roblox\\Versions\\v1\\RobloxPlayerBeta.exe",
    );
    let hot_key = hot_id.session_key();
    mock.upsert_process(FakeProcessRecord {
        identity: hot_id,
        kind: RobloxExecutableKind::DesktopPlayer,
        parent_pid: 100,
        cpu_100ns: 5000,
        working_set_bytes: 1500 * 1024 * 1024,
        private_bytes: 1450 * 1024 * 1024,
        priority: CpuPriorityClass::Normal,
        affinity_mask: 0x0FFF,
        eco_qos: false,
        gpu_percent: None,
        trim_reclaim_bytes: 2 * 1024 * 1024, // only 2 MiB reclaimed
        deny_access: false,
    });
    mock.upsert_window(WindowSnapshot {
        hwnd: 0x9900,
        pid: 3200,
        title: "Roblox".to_string(),
        class_name: "WINDOWSCLIENT".to_string(),
        visible: true,
        minimized: false,
        maximized: false,
        focused: false,
        always_on_top: false,
        responsive: true,
        rect: WindowRect::new(0, 0, 800, 600),
        monitor_device: Some("\\\\.\\DISPLAY1".to_string()),
    });

    let mut registry = SessionRegistry::new(mock.clone(), logger.clone(), false);
    let mut monitor = PerformanceMonitor::new(mock.clone());
    let mut mem_opt = MemoryOptimizer::new(mock.clone(), logger);
    let prefs = MonitoringPreferences::default();

    registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();

    let policy = MemoryPolicy {
        auto_trim_enabled: true,
        threshold_mb: 1200,
        rearm_below_mb: 1000,
        cooldown_secs: 30,
        suspend_when_foreground: false,
        manually_suspended: false,
    };

    let t0 = Instant::now();
    for step in 0..3 {
        // Surge above threshold + 256 (= 1456 MiB) and advance 2x cooldown (65s per step)
        let mut rec = mock.get_process(3200).unwrap();
        rec.working_set_bytes = 1520 * 1024 * 1024;
        mock.upsert_process(rec);
        monitor.sample_all(
            registry.sessions_map_mut(),
            &prefs,
            false,
            &Default::default(),
        );
        let out = mem_opt.evaluate_automatic_policies_at(
            registry.sessions_map_mut(),
            &policy,
            t0 + Duration::from_secs(step * 70),
        );
        assert_eq!(out.len(), 1);
    }

    // Policy should now be automatically suspended due to 3 consecutive low-yield trims!
    let sess = registry.get_session(&hot_key).unwrap();
    assert!(sess
        .memory_policy_auto_suspended_reason
        .as_ref()
        .unwrap()
        .contains("Auto-suspended"));

    // 4th evaluation must NOT trim while suspended
    let mut rec = mock.get_process(3200).unwrap();
    rec.working_set_bytes = 1800 * 1024 * 1024;
    mock.upsert_process(rec);
    monitor.sample_all(
        registry.sessions_map_mut(),
        &prefs,
        false,
        &Default::default(),
    );
    let out4 = mem_opt.evaluate_automatic_policies_at(
        registry.sessions_map_mut(),
        &policy,
        t0 + Duration::from_secs(300),
    );
    assert!(out4.is_empty());
}

#[test]
fn integration_concurrent_launch_limitation_graceful_handling() {
    let mock = Arc::new(MockPlatformBackend::new());
    let mut registry = SessionRegistry::new(mock.clone(), ActivityLogger::default(), false);

    // Launch first playable session normally
    registry.launch_official_session("1818").unwrap();
    registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();
    assert_eq!(registry.playable_count(), 1);

    // Simulate official Roblox client enforcing singleton mode on second launch
    mock.set_simulate_concurrent_launch_blocked(true);
    let msg = registry.launch_official_session("1818").unwrap();
    assert!(msg.contains("already active"));
}
