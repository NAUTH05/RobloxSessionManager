use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::{
    read_bounded_utf8, AppConfig, MonitoringPreferences, SessionPreset, WindowLayoutSettings,
    CURRENT_SCHEMA_VERSION, MAX_CONFIG_FILE_BYTES,
};
use crate::domain::{AppError, CpuPolicy, MemoryPolicy, SessionClassification};
use crate::security::{validate_official_roblox_link, validate_user_text_field};
use crate::sessions::SessionRegistry;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetExportEnvelope {
    pub schema_version: u32,
    pub application: String,
    pub exported_at_utc: DateTime<Utc>,
    pub credentials_included: bool,
    pub preset: SessionPreset,
}

#[derive(Debug, Clone)]
pub struct PresetApplySummary {
    pub preset_name: String,
    pub aliases_applied: usize,
    pub missing_session_aliases: Vec<String>,
}

/// Manages creation, renaming, duplication, deletion, validated JSON import/export,
/// default restoration, and runtime application of [`SessionPreset`]s.
pub struct PresetManager;

impl PresetManager {
    pub fn create_preset(
        config: &mut AppConfig,
        name: &str,
        description: &str,
        default_group: &str,
        aliases_csv: &str,
        game_link: &str,
    ) -> Result<SessionPreset, AppError> {
        let clean_name = validate_user_text_field("Preset name", name, 64)?;
        if clean_name.is_empty() {
            return Err(AppError::ValidationError {
                reason: "Preset name cannot be empty.".to_string(),
            });
        }
        let clean_desc = validate_user_text_field("Preset description", description, 240)?;
        let clean_group = validate_user_text_field("Preset group", default_group, 48)?;
        let clean_link = validate_official_roblox_link(game_link)?;

        let mut aliases = Vec::new();
        for part in aliases_csv.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                aliases.push(validate_user_text_field("Session alias", trimmed, 64)?);
            }
        }

        let preset = SessionPreset {
            id: format!("preset-{}", Uuid::new_v4()),
            name: clean_name,
            description: clean_desc,
            default_group: if clean_group.is_empty() {
                "Main".to_string()
            } else {
                clean_group
            },
            session_aliases: aliases,
            game_link: clean_link,
            layout: config.active_layout.clone(),
            global_memory_policy: config.global_memory_policy.clone(),
            global_cpu_policy: config.global_cpu_policy.clone(),
            monitoring: config.monitoring.clone(),
            launch_delay_secs: 5,
        }
        .validate()?;

        config.active_preset_id = Some(preset.id.clone());
        config.presets.push(preset.clone());
        Ok(preset)
    }

    pub fn rename_preset(
        config: &mut AppConfig,
        preset_id: &str,
        new_name: &str,
    ) -> Result<(), AppError> {
        let clean_name = validate_user_text_field("Preset name", new_name, 64)?;
        if clean_name.is_empty() {
            return Err(AppError::ValidationError {
                reason: "Preset name cannot be empty.".to_string(),
            });
        }
        let preset = config
            .presets
            .iter_mut()
            .find(|p| p.id == preset_id)
            .ok_or_else(|| AppError::ValidationError {
                reason: format!("Preset '{preset_id}' not found."),
            })?;
        preset.name = clean_name;
        Ok(())
    }

    pub fn update_preset_from_current_settings(
        config: &mut AppConfig,
        preset_id: &str,
        description: &str,
        default_group: &str,
        aliases_csv: &str,
        game_link: &str,
    ) -> Result<SessionPreset, AppError> {
        let clean_desc = validate_user_text_field("Preset description", description, 240)?;
        let clean_group = validate_user_text_field("Preset group", default_group, 48)?;
        let clean_link = validate_official_roblox_link(game_link)?;
        let mut aliases = Vec::new();
        for part in aliases_csv.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                aliases.push(validate_user_text_field("Session alias", trimmed, 64)?);
            }
        }

        let layout: WindowLayoutSettings = config.active_layout.clone();
        let mem: MemoryPolicy = config.global_memory_policy.clone();
        let cpu: CpuPolicy = config.global_cpu_policy.clone();
        let mon: MonitoringPreferences = config.monitoring.clone();

        let preset = config
            .presets
            .iter_mut()
            .find(|p| p.id == preset_id)
            .ok_or_else(|| AppError::ValidationError {
                reason: format!("Preset '{preset_id}' not found."),
            })?;

        preset.description = clean_desc;
        if !clean_group.is_empty() {
            preset.default_group = clean_group;
        }
        preset.session_aliases = aliases;
        preset.game_link = clean_link;
        preset.layout = layout.sanitized();
        preset.global_memory_policy = mem.sanitized();
        preset.global_cpu_policy = cpu;
        preset.monitoring = mon.sanitized();

        Ok(preset.clone())
    }

    pub fn duplicate_preset(
        config: &mut AppConfig,
        preset_id: &str,
    ) -> Result<SessionPreset, AppError> {
        let source = config
            .presets
            .iter()
            .find(|p| p.id == preset_id)
            .cloned()
            .ok_or_else(|| AppError::ValidationError {
                reason: format!("Preset '{preset_id}' not found."),
            })?;

        let mut copy = source;
        copy.id = format!("preset-{}", Uuid::new_v4());
        let mut copy_name = format!("{} (Copy)", copy.name);
        if copy_name.chars().count() > 64 {
            copy_name = copy_name.chars().take(64).collect();
        }
        copy.name = copy_name;
        let validated = copy.validate()?;
        config.active_preset_id = Some(validated.id.clone());
        config.presets.push(validated.clone());
        Ok(validated)
    }

    pub fn delete_preset(config: &mut AppConfig, preset_id: &str) -> Result<(), AppError> {
        if config.presets.len() <= 1 {
            return Err(AppError::ValidationError {
                reason:
                    "At least one preset must remain. Use 'Restore Defaults' to reset all presets."
                        .to_string(),
            });
        }
        let before = config.presets.len();
        config.presets.retain(|p| p.id != preset_id);
        if config.presets.len() == before {
            return Err(AppError::ValidationError {
                reason: format!("Preset '{preset_id}' not found."),
            });
        }
        if config.active_preset_id.as_deref() == Some(preset_id) {
            config.active_preset_id = config.presets.first().map(|p| p.id.clone());
        }
        Ok(())
    }

    pub fn restore_defaults(config: &mut AppConfig) {
        let defaults = AppConfig::default();
        config.presets = defaults.presets;
        config.active_preset_id = defaults.active_preset_id;
    }

    pub fn export_preset_to_json(config: &AppConfig, preset_id: &str) -> Result<String, AppError> {
        let preset = config
            .presets
            .iter()
            .find(|p| p.id == preset_id)
            .cloned()
            .ok_or_else(|| AppError::ValidationError {
                reason: format!("Preset '{preset_id}' not found."),
            })?
            .validate()?;

        let envelope = PresetExportEnvelope {
            schema_version: CURRENT_SCHEMA_VERSION,
            application: "Roblox Session Manager".to_string(),
            exported_at_utc: Utc::now(),
            credentials_included: false,
            preset,
        };

        serde_json::to_string_pretty(&envelope).map_err(|e| AppError::ConfigError {
            message: format!("Failed to serialize preset export: {e}"),
        })
    }

    pub fn export_preset_to_file(
        config: &AppConfig,
        preset_id: &str,
        target_path: &Path,
    ) -> Result<(), AppError> {
        let payload = Self::export_preset_to_json(config, preset_id)?;
        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent).map_err(|e| AppError::ConfigError {
                message: format!("Failed to create export folder '{}': {e}", parent.display()),
            })?;
        }
        let tmp = target_path.with_extension("preset.tmp");
        {
            let mut f = File::create(&tmp).map_err(|e| AppError::ConfigError {
                message: format!("Cannot write export file '{}': {e}", tmp.display()),
            })?;
            f.write_all(payload.as_bytes())
                .map_err(|e| AppError::ConfigError {
                    message: format!("Write error: {e}"),
                })?;
            f.sync_all().map_err(|e| AppError::ConfigError {
                message: format!("Flush error: {e}"),
            })?;
        }
        fs::rename(&tmp, target_path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            AppError::ConfigError {
                message: format!("Cannot finalize export '{}': {e}", target_path.display()),
            }
        })?;
        Ok(())
    }

    /// Validates and imports a preset JSON string (either `PresetExportEnvelope` or bare `SessionPreset`).
    /// Rejects oversized files, unknown fields carrying credentials/cookies, or unsafe URLs.
    pub fn import_preset_from_json(
        config: &mut AppConfig,
        raw_json: &str,
    ) -> Result<SessionPreset, AppError> {
        if raw_json.len() as u64 > MAX_CONFIG_FILE_BYTES {
            return Err(AppError::SecurityViolation {
                reason: "Imported preset exceeds 1 MiB safety limit.".to_string(),
            });
        }
        if crate::security::contains_credential_or_cookie_material(raw_json) {
            return Err(AppError::SecurityViolation {
                reason: "Rejected import: JSON payload contains authentication cookie or token patterns.".to_string(),
            });
        }

        let val: serde_json::Value =
            serde_json::from_str(raw_json).map_err(|e| AppError::ConfigError {
                message: format!("Invalid preset JSON: {e}"),
            })?;

        let mut preset: SessionPreset = if val.get("preset").is_some() {
            let env: PresetExportEnvelope =
                serde_json::from_value(val).map_err(|e| AppError::ConfigError {
                    message: format!("Invalid preset envelope schema: {e}"),
                })?;
            if env.schema_version > CURRENT_SCHEMA_VERSION {
                return Err(AppError::ConfigError {
                    message: format!(
                        "Preset schema_version {} is newer than supported version {}.",
                        env.schema_version, CURRENT_SCHEMA_VERSION
                    ),
                });
            }
            env.preset
        } else {
            serde_json::from_value(val).map_err(|e| AppError::ConfigError {
                message: format!("Invalid SessionPreset structure: {e}"),
            })?
        };

        // Ensure unique ID so importing an existing file never silently overwrites another preset
        if preset.id.trim().is_empty() || config.presets.iter().any(|p| p.id == preset.id) {
            preset.id = format!("preset-{}", Uuid::new_v4());
        }

        let validated = preset.validate()?;
        config.active_preset_id = Some(validated.id.clone());
        config.presets.push(validated.clone());
        Ok(validated)
    }

    pub fn import_preset_from_file(
        config: &mut AppConfig,
        path: &Path,
    ) -> Result<SessionPreset, AppError> {
        let raw = read_bounded_utf8(path, MAX_CONFIG_FILE_BYTES)?;
        Self::import_preset_from_json(config, &raw)
    }

    /// Applies a preset's policies, layout settings, and session aliases/groups to active sessions.
    /// Gracefully reports any preset session slots that are not currently running instead of failing.
    pub fn apply_preset_to_runtime(
        config: &mut AppConfig,
        preset_id: &str,
        registry: &mut SessionRegistry,
    ) -> Result<PresetApplySummary, AppError> {
        let preset = config
            .presets
            .iter()
            .find(|p| p.id == preset_id)
            .cloned()
            .ok_or_else(|| AppError::ValidationError {
                reason: format!("Preset '{preset_id}' not found."),
            })?;

        config.active_preset_id = Some(preset.id.clone());
        config.active_layout = preset.layout.clone();
        config.global_memory_policy = preset.global_memory_policy.clone();
        config.global_cpu_policy = preset.global_cpu_policy.clone();
        config.monitoring = preset.monitoring.clone();
        if !preset.game_link.is_empty() {
            config.default_game_link = preset.game_link.clone();
        }
        registry.set_rename_windows_to_alias(config.active_layout.rename_windows_to_alias);

        let mut ordered_keys: Vec<(String, usize)> = registry
            .sessions_map()
            .iter()
            .filter(|(_, s)| s.classification == SessionClassification::PlayableWindow)
            .map(|(k, s)| (k.clone(), s.order_index))
            .collect();
        ordered_keys.sort_by_key(|(_, idx)| *idx);

        let mut aliases_applied = 0usize;
        let mut missing_session_aliases = Vec::new();

        for (slot_idx, alias) in preset.session_aliases.iter().enumerate() {
            if let Some((sess_key, _)) = ordered_keys.get(slot_idx) {
                let current_notes = registry
                    .get_session(sess_key)
                    .map(|s| s.notes.clone())
                    .unwrap_or_default();
                let saved = registry.update_session_metadata(
                    sess_key,
                    alias,
                    &preset.default_group,
                    &current_notes,
                )?;
                config.session_metadata.insert(sess_key.clone(), saved);
                aliases_applied += 1;
            } else {
                missing_session_aliases.push(alias.clone());
            }
        }

        Ok(PresetApplySummary {
            preset_name: preset.name,
            aliases_applied,
            missing_session_aliases,
        })
    }
}
