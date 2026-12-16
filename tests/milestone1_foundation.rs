use std::fs;

use roblox_session_manager::config::{AppConfig, ConfigStore, ThemeMode, CURRENT_SCHEMA_VERSION};
use roblox_session_manager::domain::SessionIdentity;
use roblox_session_manager::security::{
    classify_roblox_executable, contains_credential_or_cookie_material, enforce_safe_affinity_mask,
    to_launch_protocol_uri, validate_official_roblox_link, validate_user_text_field,
};

#[test]
fn session_identity_distinguishes_pid_reuse() {
    let orig = SessionIdentity::new(
        4242,
        133_500_000_000_000_000,
        "C:/Users/Alice/AppData/Local/Roblox/Versions/version-1/RobloxPlayerBeta.exe",
    );
    let same = SessionIdentity::new(
        4242,
        133_500_000_000_000_000,
        "c:\\users\\alice\\appdata\\local\\roblox\\versions\\version-1\\robloxplayerbeta.exe",
    );
    let reused_time = SessionIdentity::new(
        4242,
        133_500_000_050_000_000,
        "c:\\users\\alice\\appdata\\local\\roblox\\versions\\version-1\\robloxplayerbeta.exe",
    );
    let reused_exe = SessionIdentity::new(
        4242,
        133_500_000_000_000_000,
        "C:\\Windows\\System32\\notepad.exe",
    );

    assert!(orig.matches_exact(&same));
    assert_eq!(orig.session_key(), same.session_key());
    assert!(!orig.matches_exact(&reused_time));
    assert!(!orig.matches_exact(&reused_exe));
}

#[test]
fn security_rejects_cookies_tokens_and_malicious_uris() {
    let fake_cookie = "_|WARNING:-DO-NOT-SHARE-THIS.--Sharing-this-will-allow-someone-to-log-in-as-you|ABCDEF123456";
    assert!(contains_credential_or_cookie_material(fake_cookie));
    assert!(validate_user_text_field("Session notes", fake_cookie, 300).is_err());
    assert!(validate_user_text_field("Alias", ".ROBLOSECURITY=secret", 64).is_err());

    // Malicious schemes & shell injection blocked
    assert!(validate_official_roblox_link("file:///C:/Windows/System32/cmd.exe").is_err());
    assert!(validate_official_roblox_link("javascript:alert(1)").is_err());
    assert!(validate_official_roblox_link("https://evil.example.com/games/1818").is_err());
    assert!(
        validate_official_roblox_link("roblox://experiences/start?placeId=1818\" --flag").is_err()
    );

    // Valid links accepted & normalized cleanly
    assert_eq!(
        to_launch_protocol_uri("1818").unwrap(),
        "roblox://experiences/start?placeId=1818"
    );
    assert_eq!(
        to_launch_protocol_uri("https://www.roblox.com/games/1537690962/Bee-Swarm-Simulator?privateServerLinkCode=12345").unwrap(),
        "roblox://experiences/start?placeId=1537690962&linkCode=12345"
    );
}

#[test]
fn executable_classifier_only_matches_verified_roblox_binaries() {
    assert!(classify_roblox_executable(
        "C:\\Users\\User\\AppData\\Local\\Roblox\\Versions\\version-99\\RobloxPlayerBeta.exe"
    )
    .unwrap()
    .is_playable_candidate());
    assert!(classify_roblox_executable(
        "C:\\Program Files\\WindowsApps\\ROBLOXCORPORATION.ROBLOX_2.600\\Windows10Universal.exe"
    )
    .unwrap()
    .is_playable_candidate());
    assert!(!classify_roblox_executable(
        "C:\\Users\\User\\AppData\\Local\\Roblox\\Versions\\version-99\\RobloxCrashHandler.exe"
    )
    .unwrap()
    .is_playable_candidate());
    assert!(classify_roblox_executable("C:\\Windows\\System32\\svchost.exe").is_none());
    assert!(classify_roblox_executable("C:\\Custom\\Windows10Universal.exe").is_none());
}

#[test]
fn config_migration_and_corrupted_recovery_work() {
    let temp_dir = std::env::temp_dir().join(format!("rsm_cfg_test_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&temp_dir).unwrap();
    let cfg_path = temp_dir.join("config.json");
    let store = ConfigStore::new(cfg_path.clone());

    // 1. Write legacy v1 config and verify migration to v2
    let v1_json = r#"{
        "schema_version": 1,
        "dark_mode": false,
        "poll_ms": 2200,
        "auto_trim": true,
        "trim_threshold_mb": 1500,
        "default_game_link": "1818"
    }"#;
    fs::write(&cfg_path, v1_json).unwrap();

    let migrated = store.load_or_recover();
    assert_eq!(migrated.migrated_from_version, Some(1));
    assert!(migrated.recovered_from_corruption.is_none());
    assert_eq!(migrated.config.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(migrated.config.theme, ThemeMode::Light);
    assert_eq!(migrated.config.monitoring.active_interval_ms, 2200);
    assert!(migrated.config.global_memory_policy.auto_trim_enabled);
    assert_eq!(migrated.config.global_memory_policy.threshold_mb, 1500);
    assert_eq!(
        migrated.config.default_game_link,
        "roblox://experiences/start?placeId=1818"
    );

    // 2. Write corrupted JSON and verify quarantine backup + clean default recovery
    fs::write(&cfg_path, "{ broken_json: [1, 2, ").unwrap();
    let recovered = store.load_or_recover();
    assert!(recovered.recovered_from_corruption.is_some());
    assert_eq!(recovered.config, AppConfig::default());

    let backups: Vec<_> = fs::read_dir(&temp_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".corrupt."))
        .collect();
    assert_eq!(backups.len(), 1);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn affinity_mask_validation_prevents_zero_processors() {
    assert!(enforce_safe_affinity_mask(0, 0x0FFF).is_err());
    assert!(enforce_safe_affinity_mask(0xF000, 0x0FFF).is_err());
    assert_eq!(enforce_safe_affinity_mask(0xFFFF, 0x00FF).unwrap(), 0x00FF);
}
