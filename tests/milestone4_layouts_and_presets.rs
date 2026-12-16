use std::collections::BTreeMap;
use std::sync::Arc;

use roblox_session_manager::config::{AppConfig, GridLayoutMode, WindowLayoutSettings};
use roblox_session_manager::domain::{
    CpuPriorityClass, RobloxExecutableKind, SessionIdentity, WindowRect, WindowSnapshot,
};
use roblox_session_manager::logging::ActivityLogger;
use roblox_session_manager::platform::mock::{FakeProcessRecord, MockPlatformBackend};
use roblox_session_manager::profiles::PresetManager;
use roblox_session_manager::sessions::SessionRegistry;
use roblox_session_manager::window_manager::{
    calculate_layout_rects, scale_for_dpi, WindowLayoutEngine,
};

fn add_playable_session(mock: &MockPlatformBackend, pid: u32, hwnd: usize) {
    mock.upsert_process(FakeProcessRecord {
        identity: SessionIdentity::new(
            pid,
            133_400_000_000_000_000 + pid as u64,
            "C:\\Users\\Alice\\AppData\\Local\\Roblox\\Versions\\v1\\RobloxPlayerBeta.exe",
        ),
        kind: RobloxExecutableKind::DesktopPlayer,
        parent_pid: 1000,
        cpu_100ns: 100_000,
        working_set_bytes: 800 * 1024 * 1024,
        private_bytes: 700 * 1024 * 1024,
        priority: CpuPriorityClass::Normal,
        affinity_mask: 0x0FFF,
        eco_qos: false,
        gpu_percent: Some(15.0),
        trim_reclaim_bytes: 100 * 1024 * 1024,
        deny_access: false,
    });
    mock.upsert_window(WindowSnapshot {
        hwnd,
        pid,
        title: "Roblox".to_string(),
        class_name: "WINDOWSCLIENT".to_string(),
        visible: true,
        minimized: false,
        maximized: false,
        focused: false,
        always_on_top: false,
        responsive: true,
        rect: WindowRect::new(120, 90, 1024, 640),
        monitor_device: Some("\\\\.\\DISPLAY1".to_string()),
    });
}

#[test]
fn grid_layout_respects_work_area_mixed_dpi_and_monitor_disconnection() {
    let mock = Arc::new(MockPlatformBackend::new());
    for i in 0..4 {
        add_playable_session(&mock, 8001 + i, 0x3001 + i as usize);
    }

    let logger = ActivityLogger::default();
    let mut registry = SessionRegistry::new(mock.clone(), logger.clone(), false);
    registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();

    let engine = WindowLayoutEngine::new(mock.clone(), logger);

    // 1. Tile onto Secondary 4K 150%-DPI Monitor (`\\.\DISPLAY2`, DPI=144, work_area=1920,0..5760,2088)
    let settings = WindowLayoutSettings {
        mode: GridLayoutMode::AutoGrid,
        gap_px: 10,
        margin_px: 20,
        target_monitor_device: Some("\\\\.\\DISPLAY2".to_string()),
        ..Default::default()
    };

    assert_eq!(scale_for_dpi(20, 144), 30); // 20px @ 150% DPI = 30 physical px

    let report = engine
        .apply_layout(registry.sessions_map_mut(), &settings, false)
        .unwrap();
    assert!(report.fallback_notice.is_none());
    assert_eq!(report.placements.len(), 4);

    let work2 = report.monitor_used.work_area;
    for p in &report.placements {
        assert!(p.target_rect.left >= work2.left + 30);
        assert!(p.target_rect.top >= work2.top + 30);
        assert!(p.target_rect.right <= work2.right - 30);
        assert!(p.target_rect.bottom <= work2.bottom - 30); // strictly above taskbar!
    }

    // Verify pairwise non-overlap of 2x2 grid cells
    for i in 0..4 {
        for j in (i + 1)..4 {
            let a = report.placements[i].target_rect;
            let b = report.placements[j].target_rect;
            let separated =
                a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top;
            assert!(
                separated,
                "Grid cells {i} ({a:?}) and {j} ({b:?}) overlapped!"
            );
        }
    }

    // 2. Unplug `\\.\DISPLAY2` and re-apply -> must fall back gracefully to `\\.\DISPLAY1`!
    mock.disconnect_monitor("\\\\.\\DISPLAY2");
    let fallback_report = engine
        .apply_layout(registry.sessions_map_mut(), &settings, false)
        .unwrap();
    assert!(fallback_report.fallback_notice.is_some());
    assert_eq!(fallback_report.monitor_used.device_id, "\\\\.\\DISPLAY1");

    // 3. Reorder slots (drag session 3 to slot 0) & restore original baseline geometries
    assert!(WindowLayoutEngine::reorder_playable_slot(
        registry.sessions_map_mut(),
        3,
        0
    ));
    let restored_count = engine.restore_original_geometries(registry.sessions_map_mut());
    assert_eq!(restored_count, 4);
    assert_eq!(
        mock.get_window(0x3001).unwrap().rect,
        WindowRect::new(120, 90, 1024, 640)
    );

    // 4. FixedWindowSlots DPI scaling check
    let fixed_rects = calculate_layout_rects(
        2,
        &WindowLayoutSettings {
            mode: GridLayoutMode::FixedWindowSlots,
            fixed_width: 800,
            fixed_height: 600,
            ..Default::default()
        },
        &fallback_report.monitor_used,
        &[None, None],
    );
    assert_eq!(fixed_rects.len(), 2);
    assert_eq!(fixed_rects[0].width(), 800);
}

#[test]
fn preset_crud_import_export_validation_and_missing_session_handling() {
    let mut cfg = AppConfig::default();

    // Create preset
    let created = PresetManager::create_preset(
        &mut cfg,
        "4-Window Trade Setup",
        "Four tiled windows for trading",
        "Traders",
        "Trader 1, Trader 2, Trader 3, Trader 4",
        "1818",
    )
    .unwrap();
    assert_eq!(created.session_aliases.len(), 4);
    assert_eq!(created.game_link, "roblox://experiences/start?placeId=1818");

    // Rename & Duplicate
    PresetManager::rename_preset(&mut cfg, &created.id, "4-Window Trade Pro").unwrap();
    let dup = PresetManager::duplicate_preset(&mut cfg, &created.id).unwrap();
    assert_eq!(dup.name, "4-Window Trade Pro (Copy)");
    assert_ne!(dup.id, created.id);

    // Export & Import roundtrip
    let exported_json = PresetManager::export_preset_to_json(&cfg, &created.id).unwrap();
    assert!(exported_json.contains("\"credentials_included\": false"));
    let imported = PresetManager::import_preset_from_json(&mut cfg, &exported_json).unwrap();
    assert_ne!(imported.id, created.id);
    assert_eq!(imported.name, "4-Window Trade Pro");

    // Malicious import carrying cookie or exploit link must be rejected!
    let bad_cookie_json = exported_json.replace(
        "Four tiled windows for trading",
        "_|WARNING:-DO-NOT-SHARE-THIS.--secret-cookie",
    );
    assert!(PresetManager::import_preset_from_json(&mut cfg, &bad_cookie_json).is_err());

    let bad_url_json = exported_json.replace(
        "roblox://experiences/start?placeId=1818",
        "file:///C:/Windows/System32/calc.exe",
    );
    assert!(PresetManager::import_preset_from_json(&mut cfg, &bad_url_json).is_err());

    // Apply 4-alias preset when only 2 sessions are running -> applies 2 and reports 2 missing gracefully!
    let mock = Arc::new(MockPlatformBackend::new());
    add_playable_session(&mock, 9001, 0x4001);
    add_playable_session(&mock, 9002, 0x4002);
    let mut registry = SessionRegistry::new(mock, ActivityLogger::default(), true);
    registry
        .refresh_discovery(&BTreeMap::new(), &[], "Main")
        .unwrap();

    let summary =
        PresetManager::apply_preset_to_runtime(&mut cfg, &created.id, &mut registry).unwrap();
    assert_eq!(summary.aliases_applied, 2);
    assert_eq!(
        summary.missing_session_aliases,
        vec!["Trader 3".to_string(), "Trader 4".to_string()]
    );

    // Delete & Restore Defaults
    PresetManager::delete_preset(&mut cfg, &dup.id).unwrap();
    PresetManager::restore_defaults(&mut cfg);
    assert_eq!(cfg.presets.len(), 2);
}
