use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use roblox_session_manager::config::MonitoringPreferences;
use roblox_session_manager::cpu::CpuResourceManager;
use roblox_session_manager::domain::{
    CpuPolicy, CpuPriorityClass, MemoryPolicy, RobloxExecutableKind, SessionIdentity, WindowRect,
    WindowSnapshot,
};
use roblox_session_manager::logging::ActivityLogger;
use roblox_session_manager::memory::MemoryOptimizer;
use roblox_session_manager::monitoring::{
    calculate_normalized_cpu_percent, compute_adaptive_poll_interval, PerformanceMonitor,
};
use roblox_session_manager::platform::mock::{FakeProcessRecord, MockPlatformBackend};
use roblox_session_manager::sessions::SessionRegistry;

fn seed_session(
    mock: &MockPlatformBackend,
    pid: u32,
    ws_mb: u64,
    reclaim_mb: u64,
    focused: bool,
) -> SessionIdentity {
    let identity = SessionIdentity::new(
        pid,
        133_300_000_000_000_000 + pid as u64,
        "C:\\Users\\Alice\\AppData\\Local\\Roblox\\Versions\\v1\\RobloxPlayerBeta.exe",
    );
    mock.upsert_process(FakeProcessRecord {
        identity: identity.clone(),
        kind: RobloxExecutableKind::DesktopPlayer,
        parent_pid: 1000,
        cpu_100ns: 0,
        working_set_bytes: ws_mb * 1024 * 1024,
        private_bytes: (ws_mb.saturating_sub(100)) * 1024 * 1024,
        priority: CpuPriorityClass::AboveNormal, // distinct baseline to verify exact restore!
        affinity_mask: 0x0FFF,
        eco_qos: false,
        gpu_percent: Some(32.5),
        trim_reclaim_bytes: reclaim_mb * 1024 * 1024,
        deny_access: false,
    });
    mock.upsert_window(WindowSnapshot {
        hwnd: 0x20000 + pid as usize,
        pid,
        title: "Roblox".to_string(),
        class_name: "WINDOWSCLIENT".to_string(),
        visible: true,
        minimized: false,
        maximized: false,
        focused,
        always_on_top: false,
        responsive: true,
        rect: WindowRect::new(0, 0, 1280, 720),
        monitor_device: Some("\\\\.\\DISPLAY1".to_string()),
    });
    identity
}

#[test]
fn cpu_normalization_and_adaptive_polling_are_accurate() {
    // 1 second wall delta = 10_000_000 (100ns units).
    // On 12 logical cores, 6 seconds of CPU time in 1 wall second = 50.0%.
    let pct = calculate_normalized_cpu_percent(0, 60_000_000, 100, 10_000_100, 12);
    assert!((pct - 50.0).abs() < 0.01);

    // 1 full logical core on 12 cores = 8.333%
    let single_core = calculate_normalized_cpu_percent(0, 10_000_000, 0, 10_000_000, 12);
    assert!((single_core - 8.3333).abs() < 0.01);

    // Zero or inverted wall time safely returns 0.0 without NaN
    assert_eq!(
        calculate_normalized_cpu_percent(100, 200, 500, 500, 12),
        0.0
    );

    let prefs = MonitoringPreferences {
        active_interval_ms: 1500,
        minimized_interval_ms: 5000,
        idle_discovery_interval_ms: 3500,
        enable_gpu_counters: true,
        history_points: 60,
    };
    assert_eq!(
        compute_adaptive_poll_interval(&prefs, 0, false),
        Duration::from_millis(3500)
    );
    assert_eq!(
        compute_adaptive_poll_interval(&prefs, 2, true),
        Duration::from_millis(5000)
    );
    assert_eq!(
        compute_adaptive_poll_interval(&prefs, 2, false),
        Duration::from_millis(1500)
    );
}

#[test]
fn memory_trimming_enforces_cooldown_hysteresis_foreground_guard_and_watchdog() {
    let mock = Arc::new(MockPlatformBackend::new());
    let logger = ActivityLogger::default();
    let id = seed_session(&mock, 6100, 1500, 250, true); // focused initially
    let key = id.session_key();

    let mut registry = SessionRegistry::new(mock.clone(), logger.clone(), false);
    let mut monitor = PerformanceMonitor::new(mock.clone());
    let mut mem_opt = MemoryOptimizer::new(mock.clone(), logger);

    let prefs = MonitoringPreferences::default();
    registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();
    monitor.sample_all(
        registry.sessions_map_mut(),
        &prefs,
        false,
        &Default::default(),
    );

    let policy = MemoryPolicy {
        auto_trim_enabled: true,
        threshold_mb: 1400,
        rearm_below_mb: 1100,
        cooldown_secs: 60,
        suspend_when_foreground: true,
        manually_suspended: false,
    };

    let t0 = Instant::now();

    // 1. Focused session is skipped when `suspend_when_foreground == true`
    let out_fg = mem_opt.evaluate_automatic_policies_at(registry.sessions_map_mut(), &policy, t0);
    assert!(out_fg.is_empty());

    // Unfocus the window
    let mut win = mock.get_window(0x20000 + 6100).unwrap();
    win.focused = false;
    mock.upsert_window(win);
    registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();
    monitor.sample_all(
        registry.sessions_map_mut(),
        &prefs,
        false,
        &Default::default(),
    );

    // 2. First background evaluation triggers trim (1500 MiB -> 1250 MiB, private bytes preserved)
    let out1 = mem_opt.evaluate_automatic_policies_at(registry.sessions_map_mut(), &policy, t0);
    assert_eq!(out1.len(), 1);
    assert_eq!(out1[0].reclaimed_working_set_bytes(), 250 * 1024 * 1024);

    // 3. Suppose working set immediately bounces back to 1450 MiB.
    // Neither cooldown (only +20s) nor hysteresis (`1250 > rearm_below_mb=1100`) allows re-trimming!
    let mut rec = mock.get_process(6100).unwrap();
    rec.working_set_bytes = 1450 * 1024 * 1024;
    mock.upsert_process(rec);
    monitor.sample_all(
        registry.sessions_map_mut(),
        &prefs,
        false,
        &Default::default(),
    );

    let out_cooldown = mem_opt.evaluate_automatic_policies_at(
        registry.sessions_map_mut(),
        &policy,
        t0 + Duration::from_secs(20),
    );
    assert!(out_cooldown.is_empty());

    // Even at +65s (cooldown passed), hysteresis latch is STILL false because memory never dipped <= 1100 MiB
    // and hasn't surged above `1400 + 256 = 1656 MiB`!
    let out_hysteresis = mem_opt.evaluate_automatic_policies_at(
        registry.sessions_map_mut(),
        &policy,
        t0 + Duration::from_secs(65),
    );
    assert!(out_hysteresis.is_empty());

    // 4. Dip working set to 1050 MiB -> hysteresis re-arms!
    let mut rec = mock.get_process(6100).unwrap();
    rec.working_set_bytes = 1050 * 1024 * 1024;
    mock.upsert_process(rec);
    monitor.sample_all(
        registry.sessions_map_mut(),
        &prefs,
        false,
        &Default::default(),
    );
    let _ = mem_opt.evaluate_automatic_policies_at(
        registry.sessions_map_mut(),
        &policy,
        t0 + Duration::from_secs(70),
    );

    // Climb back to 1480 MiB -> trims cleanly once!
    let mut rec = mock.get_process(6100).unwrap();
    rec.working_set_bytes = 1480 * 1024 * 1024;
    mock.upsert_process(rec);
    monitor.sample_all(
        registry.sessions_map_mut(),
        &prefs,
        false,
        &Default::default(),
    );
    let out_rearmed = mem_opt.evaluate_automatic_policies_at(
        registry.sessions_map_mut(),
        &policy,
        t0 + Duration::from_secs(135),
    );
    assert_eq!(out_rearmed.len(), 1);

    // 5. Simulate window becoming Not Responding -> watchdog auto-suspends memory policy!
    mock.set_window_responsive(0x20000 + 6100, false);
    registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();
    monitor.sample_all(
        registry.sessions_map_mut(),
        &prefs,
        false,
        &Default::default(),
    );
    let _ = mem_opt.evaluate_automatic_policies_at(
        registry.sessions_map_mut(),
        &policy,
        t0 + Duration::from_secs(210),
    );

    let sess = registry.get_session(&key).unwrap();
    assert!(sess.memory_policy_auto_suspended_reason.is_some());
}

#[test]
fn cpu_resource_manager_applies_adaptive_profiles_and_restores_baseline() {
    let mock = Arc::new(MockPlatformBackend::new());
    let logger = ActivityLogger::default();
    let id1 = seed_session(&mock, 7101, 900, 100, true); // focused
    let id2 = seed_session(&mock, 7102, 900, 100, false); // background

    let mut registry = SessionRegistry::new(mock.clone(), logger.clone(), false);
    let mut cpu_mgr = CpuResourceManager::new(mock.clone(), logger);

    registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();

    let policy = CpuPolicy {
        enabled: true,
        adaptive_foreground_background: true,
        foreground_priority: CpuPriorityClass::Normal,
        background_priority: CpuPriorityClass::BelowNormal,
        affinity_mask: Some(0x00FF),
        background_eco_qos: true,
    };

    cpu_mgr.reconcile_policies(registry.sessions_map_mut(), &policy);

    let p1 = mock.get_process(7101).unwrap();
    assert_eq!(p1.priority, CpuPriorityClass::Normal);
    assert_eq!(p1.affinity_mask, 0x00FF);
    assert!(!p1.eco_qos);

    let p2 = mock.get_process(7102).unwrap();
    assert_eq!(p2.priority, CpuPriorityClass::BelowNormal);
    assert_eq!(p2.affinity_mask, 0x00FF);
    assert!(p2.eco_qos);

    // Restore original baseline on session 2 (seeded with AboveNormal & 0x0FFF)
    let sess2 = registry.get_session_mut(&id2.session_key()).unwrap();
    cpu_mgr.restore_session_baseline(sess2).unwrap();

    let p2_restored = mock.get_process(7102).unwrap();
    assert_eq!(p2_restored.priority, CpuPriorityClass::AboveNormal);
    assert_eq!(p2_restored.affinity_mask, 0x0FFF);
    assert!(!p2_restored.eco_qos);

    let _ = id1;
}
