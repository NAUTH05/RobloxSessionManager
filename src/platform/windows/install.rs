use std::fs;
use std::path::{Path, PathBuf};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::config::read_bounded_utf8;
use crate::domain::AppError;
use crate::platform::{OfficialGraphicsSummary, RobloxInstallStatus};
use crate::security::to_launch_protocol_uri;

/// Official FastFlag allowlist published by Roblox (post-Sept 2025 allowlist model),
/// used strictly for read-only inspection so users know whether any local overrides exist.
const OFFICIAL_FASTFLAG_ALLOWLIST: &[&str] = &[
    "DFIntCSGLevelOfDetailSwitchingDistance",
    "DFIntCSGLevelOfDetailSwitchingDistanceL12",
    "DFIntCSGLevelOfDetailSwitchingDistanceL23",
    "DFIntCSGLevelOfDetailSwitchingDistanceL34",
    "FFlagHandleAltEnterFullscreenManually",
    "DFFlagTextureQualityOverrideEnabled",
    "DFIntTextureQualityOverride",
    "FIntDebugForceMSAASamples",
    "DFFlagDisableDPIScale",
    "FFlagDebugGraphicsPreferD3D11",
    "FFlagDebugSkyGray",
    "DFFlagDebugPauseVoxelizer",
    "DFIntDebugFRMQualityLevelOverride",
    "FIntFRMMaxGrassDistance",
    "FIntFRMMinGrassDistance",
    "FFlagDebugGraphicsPreferVulkan",
    "FFlagDebugGraphicsPreferOpenGL",
    "FIntGrassMovementReducedMotionFactor",
];

fn local_appdata_roblox_dir() -> Option<PathBuf> {
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let trimmed = base.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(trimmed).join("Roblox"))
}

pub fn detect_roblox_installation() -> RobloxInstallStatus {
    let mut desktop_player_installed = false;
    let mut detected_version_folder = None;
    let mut global_settings_xml_path = None;

    if let Some(rbx_dir) = local_appdata_roblox_dir() {
        let xml = rbx_dir.join("GlobalBasicSettings_13.xml");
        if xml.exists() {
            global_settings_xml_path = Some(xml);
        }

        let versions_dir = rbx_dir.join("Versions");
        if let Ok(entries) = fs::read_dir(&versions_dir) {
            let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && path.join("RobloxPlayerBeta.exe").exists() {
                    desktop_player_installed = true;
                    let mtime = entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::UNIX_EPOCH);
                    if newest.as_ref().is_none_or(|(prev, _)| mtime > *prev) {
                        newest = Some((mtime, path));
                    }
                }
            }
            detected_version_folder = newest.map(|(_, p)| p);
        }
    }

    // Check Microsoft Store package directory under `%LOCALAPPDATA%\Packages\ROBLOXCORPORATION.ROBLOX*`
    let mut store_player_installed = false;
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let packages = PathBuf::from(local_app).join("Packages");
        if let Ok(entries) = fs::read_dir(packages) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.starts_with("robloxcorporation.roblox") {
                    store_player_installed = true;
                    if global_settings_xml_path.is_none() {
                        let uwp_xml = entry
                            .path()
                            .join("LocalState")
                            .join("GlobalBasicSettings_13.xml");
                        if uwp_xml.exists() {
                            global_settings_xml_path = Some(uwp_xml);
                        }
                    }
                    break;
                }
            }
        }
    }

    let protocol_handler_registered = desktop_player_installed || store_player_installed;

    RobloxInstallStatus {
        desktop_player_installed,
        store_player_installed,
        protocol_handler_registered,
        detected_version_folder,
        global_settings_xml_path,
    }
}

/// Read-only inspection of Roblox's legitimate `GlobalBasicSettings_13.xml` and
/// allowlisted `ClientAppSettings.json`. Never patches memory or injects flags into running clients.
pub fn inspect_official_graphics_settings() -> OfficialGraphicsSummary {
    let status = detect_roblox_installation();
    let mut configured_framerate_cap = None;
    let mut saved_quality_level = None;
    let mut fullscreen_preferred = None;

    if let Some(ref xml_path) = status.global_settings_xml_path {
        if let Ok(xml) = read_bounded_utf8(xml_path, 512 * 1024) {
            configured_framerate_cap = extract_xml_int_prop(&xml, "FramerateCap");
            saved_quality_level = extract_xml_token_or_int_prop(&xml, "SavedQualityLevel");
            fullscreen_preferred = extract_xml_bool_prop(&xml, "Fullscreen");
        }
    }

    let mut client_app_settings_exists = false;
    let mut allowlisted_fast_flags_count = 0;
    if let Some(ref ver_dir) = status.detected_version_folder {
        let cas_path = ver_dir
            .join("ClientSettings")
            .join("ClientAppSettings.json");
        if cas_path.exists() {
            client_app_settings_exists = true;
            if let Ok(raw_json) = read_bounded_utf8(&cas_path, 256 * 1024) {
                if let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&raw_json) {
                    allowlisted_fast_flags_count = map
                        .keys()
                        .filter(|k| OFFICIAL_FASTFLAG_ALLOWLIST.contains(&k.as_str()))
                        .count();
                }
            }
        }
    }

    let guidance_note = "Roblox natively supports Maximum Frame Rate (60–240 FPS) and Graphics Quality in the in-game Esc -> Settings menu (persisted globally in GlobalBasicSettings_13.xml). Per-instance external FPS injection is intentionally unsupported because patching client memory or bypassing FastFlag allowlists violates Roblox anti-cheat boundaries."
        .to_string();

    OfficialGraphicsSummary {
        settings_xml_exists: status.global_settings_xml_path.is_some(),
        settings_xml_path: status.global_settings_xml_path,
        configured_framerate_cap,
        saved_quality_level,
        fullscreen_preferred,
        client_app_settings_exists,
        allowlisted_fast_flags_count,
        guidance_note,
    }
}

fn extract_xml_int_prop(xml: &str, prop_name: &str) -> Option<i32> {
    let needle = format!("name=\"{prop_name}\">");
    let start = xml.find(&needle)? + needle.len();
    let rest = &xml[start..];
    let end = rest.find('<')?;
    rest[..end].trim().parse::<i32>().ok()
}

fn extract_xml_token_or_int_prop(xml: &str, prop_name: &str) -> Option<i32> {
    extract_xml_int_prop(xml, prop_name)
}

fn extract_xml_bool_prop(xml: &str, prop_name: &str) -> Option<bool> {
    let needle = format!("name=\"{prop_name}\">");
    let start = xml.find(&needle)? + needle.len();
    let rest = &xml[start..];
    let end = rest.find('<')?;
    match rest[..end].trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// Launches Roblox strictly via its registered Windows `roblox://` URI handler.
/// Never passes authentication tickets, cookies, or command-line bypass flags.
pub fn open_official_roblox_uri(raw_or_validated_uri: &str) -> Result<(), AppError> {
    let status = detect_roblox_installation();
    if !status.any_installed() {
        return Err(AppError::RobloxNotInstalled);
    }

    let uri = to_launch_protocol_uri(raw_or_validated_uri)?;
    let mut wide_uri: Vec<u16> = uri.encode_utf16().collect();
    wide_uri.push(0);

    // SAFETY: `wide_uri` is a validated `roblox://...` null-terminated UTF-16 URI string
    // free of quotes, spaces, or shell metacharacters.
    let hinst = unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("open"),
            PCWSTR(wide_uri.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };

    if (hinst.0 as isize) <= 32 {
        return Err(AppError::Win32Error {
            api: "ShellExecuteW(roblox://)".to_string(),
            code: hinst.0 as u32,
            message: "Windows could not invoke the registered roblox:// protocol handler."
                .to_string(),
        });
    }
    Ok(())
}

/// Opens an existing local directory in Windows File Explorer.
pub fn open_local_folder_in_explorer(path: &Path) -> Result<(), AppError> {
    if !path.exists() || !path.is_dir() {
        return Err(AppError::ValidationError {
            reason: format!("Directory '{}' does not exist.", path.display()),
        });
    }
    let canonical = path.to_string_lossy();
    let mut wide: Vec<u16> = canonical.encode_utf16().collect();
    wide.push(0);

    // SAFETY: `wide` is a verified existing local directory path opened with verb `"explore"`.
    let hinst = unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("explore"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (hinst.0 as isize) <= 32 {
        return Err(AppError::Win32Error {
            api: "ShellExecuteW(explore)".to_string(),
            code: hinst.0 as u32,
            message: format!("Could not open folder '{}' in Explorer.", path.display()),
        });
    }
    Ok(())
}
