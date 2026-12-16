use std::collections::BTreeMap;
use std::sync::Arc;

use roblox_session_manager::domain::{
    AppError, CpuPriorityClass, RobloxExecutableKind, SessionClassification, SessionIdentity,
    WindowRect, WindowSnapshot,
};
use roblox_session_manager::logging::ActivityLogger;
use roblox_session_manager::platform::mock::{FakeProcessRecord, MockPlatformBackend};
use roblox_session_manager::platform::PlatformBackend;
use roblox_session_manager::sessions::{
    SessionFilterKind, SessionQuery, SessionRegistry, SessionSortField,
};

fn make_playable_proc(pid: u32, created: u64) -> FakeProcessRecord {
    FakeProcessRecord {
        identity: SessionIdentity::new(
            pid,
            created,
            "C:\\Users\\Alice\\AppData\\Local\\Roblox\\Versions\\version-1\\RobloxPlayerBeta.exe",
        ),
        kind: RobloxExecutableKind::DesktopPlayer,
        parent_pid: 900,
        cpu_100ns: 500_000,
        working_set_bytes: 900 * 1024 * 1024,
        private_bytes: 750 * 1024 * 1024,
        priority: CpuPriorityClass::Normal,
        affinity_mask: 0x0FFF,
        eco_qos: false,
        gpu_percent: Some(25.0),
        trim_reclaim_bytes: 200 * 1024 * 1024,
        deny_access: false,
    }
}

fn make_window(hwnd: usize, pid: u32, title: &str) -> WindowSnapshot {
    WindowSnapshot {
        hwnd,
        pid,
        title: title.to_string(),
        class_name: "WINDOWSCLIENT".to_string(),
        visible: true,
        minimized: false,
        maximized: false,
        focused: false,
        always_on_top: false,
        responsive: true,
        rect: WindowRect::new(50, 50, 1280, 720),
        monitor_device: Some("\\\\.\\DISPLAY1".to_string()),
    }
}

#[test]
fn distinguishes_playable_windows_from_background_processes_and_filters() {
    let mock = Arc::new(MockPlatformBackend::new());
    mock.upsert_process(make_playable_proc(5001, 133_000_000_000_000_001));
    mock.upsert_window(make_window(0xAA01, 5001, "Roblox"));

    // Playable executable without visible window yet (background startup)
    mock.upsert_process(make_playable_proc(5002, 133_000_000_000_000_002));

    // Crash handler companion process
    let mut crash = make_playable_proc(5003, 133_000_000_000_000_003);
    crash.identity = SessionIdentity::new(
        5003,
        133_000_000_000_000_003,
        "C:\\Users\\Alice\\AppData\\Local\\Roblox\\Versions\\version-1\\RobloxCrashHandler.exe",
    );
    crash.kind = RobloxExecutableKind::CrashHandler;
    mock.upsert_process(crash);

    let logger = ActivityLogger::default();
    let mut registry = SessionRegistry::new(mock.clone(), logger, true);
    let summary = registry
        .refresh_discovery(
            &BTreeMap::new(),
            &["Main Trading".to_string(), "Alt Holder".to_string()],
            "Farming",
        )
        .unwrap();

    assert_eq!(summary.opened_keys.len(), 3);
    assert_eq!(registry.playable_count(), 1);
    assert_eq!(registry.total_count(), 3);

    // Window label should have been safely updated to `Main Trading - Roblox`
    assert_eq!(
        mock.get_window(0xAA01).unwrap().title,
        "Main Trading - Roblox"
    );

    let playable_only = registry.query_sessions(&SessionQuery {
        kind_filter: SessionFilterKind::PlayableWindowsOnly,
        ..Default::default()
    });
    assert_eq!(playable_only.len(), 1);
    assert_eq!(
        playable_only[0].classification,
        SessionClassification::PlayableWindow
    );

    let background_only = registry.query_sessions(&SessionQuery {
        kind_filter: SessionFilterKind::BackgroundProcessesOnly,
        ..Default::default()
    });
    assert_eq!(background_only.len(), 2);
}

#[test]
fn detects_pid_reuse_and_blocks_stale_operations() {
    let mock = Arc::new(MockPlatformBackend::new());
    let proc1 = make_playable_proc(7777, 133_111_000_000_000_000);
    let old_identity = proc1.identity.clone();
    mock.upsert_process(proc1);
    mock.upsert_window(make_window(0xBB01, 7777, "Roblox"));

    let mut registry = SessionRegistry::new(mock.clone(), ActivityLogger::default(), false);
    registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();

    // Simulate OS reusing PID 7777 for a newer process instance before discovery runs
    mock.simulate_pid_reuse(
        7777,
        133_111_000_999_999_000,
        "C:\\Windows\\System32\\svchost.exe",
    );

    // Direct backend operation with old identity must immediately fail with PidReused!
    let err = mock
        .set_process_priority(&old_identity, CpuPriorityClass::BelowNormal)
        .unwrap_err();
    assert_eq!(err, AppError::PidReused { pid: 7777 });

    // Discovery purges the stale Roblox session because svchost.exe is not a Roblox process
    let summary = registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();
    assert_eq!(summary.closed_keys.len(), 1);
    assert_eq!(registry.total_count(), 0);
    assert!(mock.zero_sessions_notified_count() >= 1);
}

#[test]
fn detects_process_restart_and_preserves_alias_and_group() {
    let mock = Arc::new(MockPlatformBackend::new());
    let proc1 = make_playable_proc(8100, 133_200_000_000_000_000);
    let key1 = proc1.identity.session_key();
    mock.upsert_process(proc1);
    mock.upsert_window(make_window(0xCC01, 8100, "Roblox"));

    let mut registry = SessionRegistry::new(mock.clone(), ActivityLogger::default(), true);
    registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();
    registry
        .update_session_metadata(
            &key1,
            "Builder Session",
            "VIP Group",
            "Holding private server",
        )
        .unwrap();

    // Process exits during update/teleport restart
    mock.remove_process(8100);
    let close_sum = registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();
    assert_eq!(close_sum.closed_keys, vec![key1]);

    // New Roblox process spawns immediately after
    let proc2 = make_playable_proc(9450, 133_200_000_050_000_000);
    let key2 = proc2.identity.session_key();
    mock.upsert_process(proc2);
    mock.upsert_window(make_window(0xCC02, 9450, "Roblox"));

    let restart_sum = registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();
    assert_eq!(restart_sum.restarted_keys, vec![key2.clone()]);

    let restarted = registry.get_session(&key2).unwrap();
    assert_eq!(restarted.alias, "Builder Session");
    assert_eq!(restarted.group, "VIP Group");
    assert_eq!(restarted.notes, "Holding private server");
    assert_eq!(restarted.restart_count, 1);

    // Test search & sort
    let found = registry.query_sessions(&SessionQuery {
        search_text: "builder".to_string(),
        sort_by: SessionSortField::Alias,
        ..Default::default()
    });
    assert_eq!(found.len(), 1);
}

#[cfg(windows)]
#[test]
fn live_windows_backend_readonly_discovery_smoke_test() {
    use roblox_session_manager::platform::windows::gpu::parse_pid_from_gpu_engine_instance;
    use roblox_session_manager::platform::windows::WindowsPlatformBackend;

    assert_eq!(
        parse_pid_from_gpu_engine_instance(
            "pid_14820_luid_0x00000000_0x00013a92_phys_0_eng_0_engtype_3D"
        ),
        Some(14820)
    );

    let win_backend = WindowsPlatformBackend::new();
    let hw = win_backend.query_system_info();
    assert!(hw.logical_processors >= 1);
    assert!(hw.total_physical_memory_bytes > 512 * 1024 * 1024);

    let self_counters = win_backend.sample_manager_self_counters().unwrap();
    assert!(self_counters.working_set_bytes > 0);
    assert!(self_counters.private_bytes > 0);

    let monitors = win_backend.enumerate_monitors().unwrap();
    assert!(!monitors.is_empty());
    assert!(monitors[0].work_area.width() > 0);

    // Must succeed cleanly even when zero Roblox processes are running on the test host
    let procs = win_backend.enumerate_roblox_processes().unwrap();
    let pids: Vec<u32> = procs.iter().map(|p| p.identity.pid).collect();
    let _wins = win_backend.enumerate_windows_for_pids(&pids).unwrap();
    let _install = win_backend.detect_roblox_installation();
    let _gfx = win_backend.inspect_official_graphics_settings();
    win_backend.notify_zero_sessions();
}
