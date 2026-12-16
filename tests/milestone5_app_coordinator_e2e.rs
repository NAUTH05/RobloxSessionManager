use std::fs;
use std::sync::Arc;

use roblox_session_manager::app::{AppCoordinator, UiCommand};
use roblox_session_manager::config::ConfigStore;
use roblox_session_manager::domain::CpuPriorityClass;
use roblox_session_manager::logging::ActivityLogger;
use roblox_session_manager::platform::mock::MockPlatformBackend;
use roblox_session_manager::platform::RobloxInstallStatus;

#[test]
fn end_to_end_coordinator_commands_and_error_handling() {
    let temp_dir = std::env::temp_dir().join(format!("rsm_e2e_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&temp_dir).unwrap();
    let store = ConfigStore::new(temp_dir.join("config.json"));
    let logger = ActivityLogger::new(Some(temp_dir.join("logs")));
    let mock = Arc::new(MockPlatformBackend::new());

    let mut app = AppCoordinator::new(mock.clone(), store, logger);

    // 1. Launch two sessions through official URI handler
    app.handle_command(UiCommand::LaunchOfficialRoblox("1818".to_string()));
    app.handle_command(UiCommand::LaunchOfficialRoblox("1537690962".to_string()));
    assert_eq!(app.registry.playable_count(), 2);

    let snap = app.build_ui_snapshot();
    assert_eq!(snap.active_session_count_text, "2");
    assert_eq!(snap.playable_sessions.len(), 2);

    let first_key = snap.playable_sessions[0].session_key.clone();
    let first_pid = snap.playable_sessions[0].pid as u32;

    // 2. Rename metadata, tile windows, trim RAM, apply CPU affinity & priority
    app.handle_command(UiCommand::SaveSessionMetadata {
        key: first_key.clone(),
        alias: "Alpha Builder".to_string(),
        group: "Core".to_string(),
        notes: "Primary creative session".to_string(),
    });
    app.handle_command(UiCommand::TileAllWindows);
    app.handle_command(UiCommand::TrimSession(first_key.clone()));
    app.handle_command(UiCommand::ApplySessionPriority {
        key: first_key.clone(),
        priority_idx: 1, // BelowNormal
    });
    app.handle_command(UiCommand::ApplySessionAffinityPreset {
        key: first_key.clone(),
        preset_kind: 1, // Even cores
    });

    let proc_after = mock.get_process(first_pid).unwrap();
    assert_eq!(proc_after.priority, CpuPriorityClass::BelowNormal);
    assert_eq!(proc_after.affinity_mask, 0x0555);

    // Restore CPU baseline
    app.handle_command(UiCommand::RestoreSessionCpu(first_key.clone()));
    assert_eq!(
        mock.get_process(first_pid).unwrap().priority,
        CpuPriorityClass::Normal
    );

    // 3. Export & Import preset through coordinator
    let preset_id = app.config.presets[0].id.clone();
    app.handle_command(UiCommand::ExportPreset {
        id: preset_id,
        file_input: "exported-test.json".to_string(),
    });
    app.handle_command(UiCommand::ImportPreset("exported-test.json".to_string()));
    assert_eq!(app.config.presets.len(), 3);

    // 4. Confirm-before-terminate modal workflow
    app.handle_command(UiCommand::RequestForceTerminate(first_key.clone()));
    let modal_snap = app.build_ui_snapshot();
    assert!(modal_snap.pending_terminate_confirm.is_some());
    assert_eq!(app.registry.playable_count(), 2); // not terminated until confirmed!

    app.handle_command(UiCommand::ConfirmForceTerminate(first_key));
    assert_eq!(app.registry.playable_count(), 1);

    // 5. Error handling: Roblox not installed -> sets actionable error banner without panicking!
    mock.set_install_status(RobloxInstallStatus {
        desktop_player_installed: false,
        store_player_installed: false,
        protocol_handler_registered: false,
        detected_version_folder: None,
        global_settings_xml_path: None,
    });
    app.handle_command(UiCommand::LaunchOfficialRoblox(String::new()));
    let err_snap = app.build_ui_snapshot();
    assert_eq!(err_snap.banner_tone, 3);
    assert!(err_snap
        .banner_message
        .contains("does not appear to be installed"));

    let _ = fs::remove_dir_all(&temp_dir);
}
