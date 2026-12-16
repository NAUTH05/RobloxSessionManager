use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::domain::{AppError, CpuPolicy, MemoryPolicy, WindowRect};
use crate::security::{validate_official_roblox_link, validate_user_text_field};

pub const CURRENT_SCHEMA_VERSION: u32 = 2;
pub const MAX_CONFIG_FILE_BYTES: u64 = 1024 * 1024; // 1 MiB strict DoS guard

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl ThemeMode {
    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GridLayoutMode {
    #[default]
    AutoGrid,
    CustomRowsCols,
    FixedWindowSlots,
    HorizontalStrip,
    VerticalStack,
}

impl GridLayoutMode {
    pub fn from_index(idx: i32) -> Self {
        match idx {
            0 => Self::AutoGrid,
            1 => Self::CustomRowsCols,
            2 => Self::FixedWindowSlots,
            3 => Self::HorizontalStrip,
            4 => Self::VerticalStack,
            _ => Self::AutoGrid,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::AutoGrid => 0,
            Self::CustomRowsCols => 1,
            Self::FixedWindowSlots => 2,
            Self::HorizontalStrip => 3,
            Self::VerticalStack => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AutoGrid => "Automatic Grid",
            Self::CustomRowsCols => "Custom Rows & Columns",
            Self::FixedWindowSlots => "Fixed Window Positions",
            Self::HorizontalStrip => "Horizontal Strip",
            Self::VerticalStack => "Vertical Stack",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedSlotSpec {
    pub slot_index: usize,
    pub label: String,
    pub rect: WindowRect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowLayoutSettings {
    pub mode: GridLayoutMode,
    pub custom_rows: u32,
    pub custom_cols: u32,
    pub gap_px: i32,
    pub margin_px: i32,
    pub target_monitor_device: Option<String>,
    pub fixed_width: i32,
    pub fixed_height: i32,
    pub fixed_slots: Vec<FixedSlotSpec>,
    pub preserve_session_order: Vec<String>,
    pub apply_always_on_top: bool,
    pub rename_windows_to_alias: bool,
}

impl Default for WindowLayoutSettings {
    fn default() -> Self {
        Self {
            mode: GridLayoutMode::AutoGrid,
            custom_rows: 2,
            custom_cols: 2,
            gap_px: 8,
            margin_px: 10,
            target_monitor_device: None,
            fixed_width: 960,
            fixed_height: 540,
            fixed_slots: Vec::new(),
            preserve_session_order: Vec::new(),
            apply_always_on_top: false,
            rename_windows_to_alias: true,
        }
    }
}

impl WindowLayoutSettings {
    pub fn sanitized(mut self) -> Self {
        self.custom_rows = self.custom_rows.clamp(1, 8);
        self.custom_cols = self.custom_cols.clamp(1, 8);
        self.gap_px = self.gap_px.clamp(0, 120);
        self.margin_px = self.margin_px.clamp(0, 200);
        self.fixed_width = self.fixed_width.clamp(320, 7680);
        self.fixed_height = self.fixed_height.clamp(240, 4320);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitoringPreferences {
    /// Active sampling cadence in milliseconds when Roblox processes exist and UI is visible.
    pub active_interval_ms: u64,
    /// Reduced sampling cadence when the manager window is minimized.
    pub minimized_interval_ms: u64,
    /// Lightweight process-discovery cadence when zero Roblox processes are running.
    pub idle_discovery_interval_ms: u64,
    /// Enable Windows PDH GPU Engine counter collection while sessions exist.
    pub enable_gpu_counters: bool,
    /// Number of historical samples retained per session (bounded ring buffer).
    pub history_points: usize,
}

impl Default for MonitoringPreferences {
    fn default() -> Self {
        Self {
            active_interval_ms: 1500,
            minimized_interval_ms: 5000,
            idle_discovery_interval_ms: 3500,
            enable_gpu_counters: true,
            history_points: 90,
        }
    }
}

impl MonitoringPreferences {
    pub fn sanitized(mut self) -> Self {
        self.active_interval_ms = self.active_interval_ms.clamp(500, 30_000);
        self.minimized_interval_ms = self.minimized_interval_ms.clamp(2000, 60_000);
        self.idle_discovery_interval_ms = self.idle_discovery_interval_ms.clamp(1500, 60_000);
        self.history_points = self.history_points.clamp(20, 360);
        self
    }
}

/// Persisted local metadata for a session slot/identity (never contains credentials).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SavedSessionMetadata {
    pub alias: String,
    pub group: String,
    pub notes: String,
    pub order_index: usize,
    pub pinned_rect: Option<WindowRect>,
    pub custom_memory_policy: Option<MemoryPolicy>,
    pub custom_cpu_policy: Option<CpuPolicy>,
}

impl SavedSessionMetadata {
    pub fn validate(&self) -> Result<Self, AppError> {
        let alias = validate_user_text_field("Session alias", &self.alias, 64)?;
        let group = validate_user_text_field("Session group", &self.group, 48)?;
        let notes = validate_user_text_field("Session notes", &self.notes, 280)?;
        Ok(Self {
            alias,
            group,
            notes,
            order_index: self.order_index,
            pinned_rect: self.pinned_rect,
            custom_memory_policy: self.custom_memory_policy.clone().map(|p| p.sanitized()),
            custom_cpu_policy: self.custom_cpu_policy.clone(),
        })
    }
}

/// Reusable user preset / profile (zero credentials).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPreset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub default_group: String,
    pub session_aliases: Vec<String>,
    pub game_link: String,
    pub layout: WindowLayoutSettings,
    pub global_memory_policy: MemoryPolicy,
    pub global_cpu_policy: CpuPolicy,
    pub monitoring: MonitoringPreferences,
    pub launch_delay_secs: u32,
}

impl SessionPreset {
    pub fn validate(mut self) -> Result<Self, AppError> {
        self.name = validate_user_text_field("Preset name", &self.name, 64)?;
        if self.name.is_empty() {
            return Err(AppError::ValidationError {
                reason: "Preset name cannot be empty.".to_string(),
            });
        }
        self.description = validate_user_text_field("Preset description", &self.description, 240)?;
        self.default_group = validate_user_text_field("Preset group", &self.default_group, 48)?;
        self.game_link = validate_official_roblox_link(&self.game_link)?;
        let mut clean_aliases = Vec::with_capacity(self.session_aliases.len().min(32));
        for alias in self.session_aliases.into_iter().take(32) {
            let clean = validate_user_text_field("Preset session alias", &alias, 64)?;
            if !clean.is_empty() {
                clean_aliases.push(clean);
            }
        }
        self.session_aliases = clean_aliases;
        self.layout = self.layout.sanitized();
        self.global_memory_policy = self.global_memory_policy.sanitized();
        self.monitoring = self.monitoring.sanitized();
        self.launch_delay_secs = self.launch_delay_secs.clamp(0, 120);
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    pub schema_version: u32,
    pub theme: ThemeMode,
    pub monitoring: MonitoringPreferences,
    pub global_memory_policy: MemoryPolicy,
    pub global_cpu_policy: CpuPolicy,
    pub active_layout: WindowLayoutSettings,
    pub saved_layouts: BTreeMap<String, WindowLayoutSettings>,
    /// Keyed by session_key (`pid:creation_time`) or reusable slot label.
    pub session_metadata: BTreeMap<String, SavedSessionMetadata>,
    pub presets: Vec<SessionPreset>,
    pub active_preset_id: Option<String>,
    pub default_game_link: String,
    pub confirm_before_terminate: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        let balanced_preset = SessionPreset {
            id: "preset-balanced-grid".to_string(),
            name: "Balanced 2x2 Grid".to_string(),
            description: "Taskbar-safe 2x2 automatic grid with conservative background Below-Normal CPU policy and 90s working-set cooldown.".to_string(),
            default_group: "Main".to_string(),
            session_aliases: vec![
                "Session Alpha".to_string(),
                "Session Bravo".to_string(),
                "Session Charlie".to_string(),
                "Session Delta".to_string(),
            ],
            game_link: String::new(),
            layout: WindowLayoutSettings::default(),
            global_memory_policy: MemoryPolicy {
                auto_trim_enabled: false,
                threshold_mb: 1400,
                rearm_below_mb: 1100,
                cooldown_secs: 90,
                suspend_when_foreground: true,
                manually_suspended: false,
            },
            global_cpu_policy: CpuPolicy {
                enabled: false,
                adaptive_foreground_background: true,
                foreground_priority: CpuPriorityClass::Normal,
                background_priority: CpuPriorityClass::BelowNormal,
                affinity_mask: None,
                background_eco_qos: false,
            },
            monitoring: MonitoringPreferences::default(),
            launch_delay_secs: 5,
        };

        let low_ram_preset = SessionPreset {
            id: "preset-multi-efficiency".to_string(),
            name: "Multi-Window Efficiency".to_string(),
            description: "Enables background EcoQoS efficiency mode, Below-Normal background priority, and guarded auto working-set trimming over 1200 MiB.".to_string(),
            default_group: "Background Group".to_string(),
            session_aliases: vec!["Primary Window".to_string(), "Secondary Window".to_string()],
            game_link: String::new(),
            layout: WindowLayoutSettings {
                mode: GridLayoutMode::HorizontalStrip,
                gap_px: 6,
                margin_px: 8,
                ..WindowLayoutSettings::default()
            },
            global_memory_policy: MemoryPolicy {
                auto_trim_enabled: true,
                threshold_mb: 1200,
                rearm_below_mb: 950,
                cooldown_secs: 90,
                suspend_when_foreground: true,
                manually_suspended: false,
            },
            global_cpu_policy: CpuPolicy {
                enabled: true,
                adaptive_foreground_background: true,
                foreground_priority: CpuPriorityClass::Normal,
                background_priority: CpuPriorityClass::BelowNormal,
                affinity_mask: None,
                background_eco_qos: true,
            },
            monitoring: MonitoringPreferences::default(),
            launch_delay_secs: 6,
        };

        use crate::domain::CpuPriorityClass;

        let mut saved_layouts = BTreeMap::new();
        saved_layouts.insert(
            "Default 2x2 Auto Grid".to_string(),
            WindowLayoutSettings::default(),
        );
        saved_layouts.insert(
            "Side-by-Side Strip".to_string(),
            WindowLayoutSettings {
                mode: GridLayoutMode::HorizontalStrip,
                gap_px: 8,
                margin_px: 8,
                ..WindowLayoutSettings::default()
            },
        );

        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            theme: ThemeMode::Dark,
            monitoring: MonitoringPreferences::default(),
            global_memory_policy: MemoryPolicy::default(),
            global_cpu_policy: CpuPolicy::default(),
            active_layout: WindowLayoutSettings::default(),
            saved_layouts,
            session_metadata: BTreeMap::new(),
            presets: vec![balanced_preset, low_ram_preset],
            active_preset_id: Some("preset-balanced-grid".to_string()),
            default_game_link: String::new(),
            confirm_before_terminate: true,
        }
    }
}

impl AppConfig {
    pub fn validate_and_sanitize(mut self) -> Result<Self, AppError> {
        self.schema_version = CURRENT_SCHEMA_VERSION;
        self.monitoring = self.monitoring.sanitized();
        self.global_memory_policy = self.global_memory_policy.sanitized();
        self.active_layout = self.active_layout.sanitized();
        self.default_game_link = validate_official_roblox_link(&self.default_game_link)?;

        let mut clean_layouts = BTreeMap::new();
        for (name, layout) in self.saved_layouts.into_iter().take(64) {
            let clean_name = validate_user_text_field("Saved layout name", &name, 64)?;
            if !clean_name.is_empty() {
                clean_layouts.insert(clean_name, layout.sanitized());
            }
        }
        self.saved_layouts = clean_layouts;

        let mut clean_meta = BTreeMap::new();
        for (key, meta) in self.session_metadata.into_iter().take(256) {
            let clean_key = validate_user_text_field("Session metadata key", &key, 96)?;
            if !clean_key.is_empty() {
                clean_meta.insert(clean_key, meta.validate()?);
            }
        }
        self.session_metadata = clean_meta;

        let mut clean_presets = Vec::new();
        for preset in self.presets.into_iter().take(64) {
            clean_presets.push(preset.validate()?);
        }
        if clean_presets.is_empty() {
            clean_presets = AppConfig::default().presets;
        }
        self.presets = clean_presets;
        Ok(self)
    }
}

/// Legacy v1 schema representation used to perform deterministic v1 -> v2 migration.
#[derive(Debug, Deserialize)]
struct LegacyConfigV1 {
    schema_version: u32,
    #[serde(default)]
    dark_mode: Option<bool>,
    #[serde(default)]
    poll_ms: Option<u64>,
    #[serde(default)]
    auto_trim: Option<bool>,
    #[serde(default)]
    trim_threshold_mb: Option<u64>,
    #[serde(default)]
    default_game_link: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ConfigLoadOutcome {
    pub config: AppConfig,
    pub migrated_from_version: Option<u32>,
    pub recovered_from_corruption: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ConfigStore {
    config_path: PathBuf,
}

impl ConfigStore {
    pub fn new(config_path: PathBuf) -> Self {
        Self { config_path }
    }

    pub fn default_user_data_dir() -> PathBuf {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            let trimmed = local_app_data.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("RobloxSessionManager");
            }
        }
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(".roblox-session-manager-data")
    }

    pub fn default_store() -> Self {
        Self::new(Self::default_user_data_dir().join("config.json"))
    }

    pub fn path(&self) -> &Path {
        &self.config_path
    }

    pub fn load_or_recover(&self) -> ConfigLoadOutcome {
        if !self.config_path.exists() {
            let default_cfg = AppConfig::default();
            let _ = self.save_atomic(&default_cfg);
            return ConfigLoadOutcome {
                config: default_cfg,
                migrated_from_version: None,
                recovered_from_corruption: None,
            };
        }

        match self.try_read_and_migrate() {
            Ok((config, migrated_from_version)) => {
                if migrated_from_version.is_some() {
                    let _ = self.save_atomic(&config);
                }
                ConfigLoadOutcome {
                    config,
                    migrated_from_version,
                    recovered_from_corruption: None,
                }
            }
            Err(err) => {
                let ts = Utc::now().timestamp();
                let backup_name = format!("config.corrupt.{ts}.bak");
                let backup_path = self.config_path.with_file_name(backup_name);
                let _ = fs::rename(&self.config_path, &backup_path);

                let fresh = AppConfig::default();
                let _ = self.save_atomic(&fresh);

                ConfigLoadOutcome {
                    config: fresh,
                    migrated_from_version: None,
                    recovered_from_corruption: Some(format!(
                        "Recovered from corrupted configuration ({err}). Backed up broken file to '{}'.",
                        backup_path.display()
                    )),
                }
            }
        }
    }

    fn try_read_and_migrate(&self) -> Result<(AppConfig, Option<u32>), AppError> {
        let raw = read_bounded_utf8(&self.config_path, MAX_CONFIG_FILE_BYTES)?;
        let raw_value: serde_json::Value =
            serde_json::from_str(&raw).map_err(|e| AppError::ConfigError {
                message: format!("Invalid JSON syntax: {e}"),
            })?;

        let version = raw_value
            .get("schema_version")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| AppError::ConfigError {
                message: "Missing numeric 'schema_version' field.".to_string(),
            })? as u32;

        if version == 1 {
            let legacy: LegacyConfigV1 =
                serde_json::from_value(raw_value).map_err(|e| AppError::ConfigError {
                    message: format!("Failed to parse v1 configuration: {e}"),
                })?;
            let _ = legacy.schema_version;
            let mut migrated = AppConfig::default();
            if let Some(dark) = legacy.dark_mode {
                migrated.theme = if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                };
            }
            if let Some(poll_ms) = legacy.poll_ms {
                migrated.monitoring.active_interval_ms = poll_ms;
            }
            if let Some(auto_trim) = legacy.auto_trim {
                migrated.global_memory_policy.auto_trim_enabled = auto_trim;
            }
            if let Some(threshold) = legacy.trim_threshold_mb {
                migrated.global_memory_policy.threshold_mb = threshold;
            }
            if let Some(link) = legacy.default_game_link {
                migrated.default_game_link = link;
            }
            return Ok((migrated.validate_and_sanitize()?, Some(1)));
        }

        if version != CURRENT_SCHEMA_VERSION {
            return Err(AppError::ConfigError {
                message: format!(
                    "Unsupported configuration schema_version {version} (expected {CURRENT_SCHEMA_VERSION})."
                ),
            });
        }

        let parsed: AppConfig =
            serde_json::from_value(raw_value).map_err(|e| AppError::ConfigError {
                message: format!("Schema validation failed: {e}"),
            })?;
        Ok((parsed.validate_and_sanitize()?, None))
    }

    /// Atomically writes validated JSON configuration via a sibling `.tmp` file + `sync_all` + `rename`.
    pub fn save_atomic(&self, config: &AppConfig) -> Result<(), AppError> {
        let validated = config.clone().validate_and_sanitize()?;
        if let Some(parent) = self.config_path.parent() {
            fs::create_dir_all(parent).map_err(|e| AppError::ConfigError {
                message: format!(
                    "Failed to create config directory '{}': {e}",
                    parent.display()
                ),
            })?;
        }

        let payload =
            serde_json::to_string_pretty(&validated).map_err(|e| AppError::ConfigError {
                message: format!("Failed to serialize configuration: {e}"),
            })?;

        let tmp_path = self
            .config_path
            .with_extension(format!("json.tmp.{}", std::process::id()));

        {
            let mut file = File::create(&tmp_path).map_err(|e| AppError::ConfigError {
                message: format!("Failed to create temporary config file: {e}"),
            })?;
            file.write_all(payload.as_bytes())
                .map_err(|e| AppError::ConfigError {
                    message: format!("Failed to write temporary config file: {e}"),
                })?;
            file.sync_all().map_err(|e| AppError::ConfigError {
                message: format!("Failed to flush temporary config file: {e}"),
            })?;
        }

        fs::rename(&tmp_path, &self.config_path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            AppError::ConfigError {
                message: format!(
                    "Atomic rename to '{}' failed: {e}",
                    self.config_path.display()
                ),
            }
        })?;

        Ok(())
    }
}

/// Reads a UTF-8 file strictly bounded by `max_bytes` to prevent out-of-memory DoS on malformed imports.
pub fn read_bounded_utf8(path: &Path, max_bytes: u64) -> Result<String, AppError> {
    let meta = fs::metadata(path).map_err(|e| AppError::ConfigError {
        message: format!("Cannot access '{}': {e}", path.display()),
    })?;
    if meta.len() > max_bytes {
        return Err(AppError::SecurityViolation {
            reason: format!(
                "File '{}' is {} bytes, exceeding maximum allowed {} bytes.",
                path.display(),
                meta.len(),
                max_bytes
            ),
        });
    }
    let mut file = File::open(path).map_err(|e| AppError::ConfigError {
        message: format!("Cannot open '{}': {e}", path.display()),
    })?;
    let mut buf = Vec::with_capacity(meta.len() as usize);
    std::io::Read::by_ref(&mut file)
        .take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| AppError::ConfigError {
            message: format!("Failed reading '{}': {e}", path.display()),
        })?;
    if buf.len() as u64 > max_bytes {
        return Err(AppError::SecurityViolation {
            reason: "File grew past maximum size limit while reading.".to_string(),
        });
    }
    String::from_utf8(buf).map_err(|_| AppError::ConfigError {
        message: "File is not valid UTF-8 text.".to_string(),
    })
}
