use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Local;

use crate::config::{AppConfig, ConfigStore, GridLayoutMode, ThemeMode, WindowLayoutSettings};
use crate::cpu::CpuResourceManager;
use crate::domain::{
    AggregateTelemetry, AppError, CpuPolicy, CpuPriorityClass, MemoryPolicy, MonitorDescriptor,
    SessionClassification, SessionLifecycleState,
};
use crate::logging::{ActivityLogEntry, ActivityLogger, LogSeverity};
use crate::memory::MemoryOptimizer;
use crate::monitoring::{compute_adaptive_poll_interval, PerformanceMonitor};
use crate::platform::{OfficialGraphicsSummary, PlatformBackend, RobloxInstallStatus};
use crate::profiles::PresetManager;
use crate::security::validate_user_text_field;
use crate::sessions::{
    ManagedSession, SessionFilterKind, SessionQuery, SessionRegistry, SessionSortField,
};
use crate::window_manager::WindowLayoutEngine;

#[derive(Debug, Clone)]
pub enum UiCommand {
    RefreshNow,
    SetWindowMinimizedState(bool),
    ToggleTheme,
    DismissBanner,

    LaunchOfficialRoblox(String),
    TileAllWindows,
    TileSelectedWindows,
    TrimAllSessions,
    FocusSession(String),
    TrimSession(String),
    MinimizeToggleSession(String),
    InspectSession(String),

    UpdateSessionFilter {
        search: String,
        filter_idx: i32,
        sort_idx: i32,
    },
    ToggleSelectSession(String),
    SelectAllPlayable(bool),
    BatchTrimSelected,
    BatchMinimizeSelected(bool),
    BatchRestoreCpuSelected,
    BatchCloseSelected,

    SaveSessionMetadata {
        key: String,
        alias: String,
        group: String,
        notes: String,
    },
    MoveSessionSlot {
        key: String,
        move_up: bool,
    },
    RestoreWindowTitle(String),
    ApplySessionPriority {
        key: String,
        priority_idx: i32,
    },
    ApplySessionAffinityPreset {
        key: String,
        preset_kind: i32,
    },
    ToggleSessionEcoQos {
        key: String,
        enabled: bool,
    },
    ToggleSessionTopmost {
        key: String,
        always_on_top: bool,
    },
    RestoreSessionCpu(String),
    SaveSessionRamOverride {
        key: String,
        enabled: bool,
        threshold_mb_str: String,
    },
    ResumeSuspendedRamPolicy(String),
    GracefulCloseSession(String),
    RequestForceTerminate(String),
    ConfirmForceTerminate(String),

    SelectGraphSession(i32),
    SaveGlobalCpuPolicy {
        enabled: bool,
        adaptive: bool,
        fg_idx: i32,
        bg_idx: i32,
        bg_eco_qos: bool,
    },
    RestoreAllCpuBaselines,
    SaveGlobalRamPolicy {
        enabled: bool,
        threshold_str: String,
        rearm_str: String,
        cooldown_str: String,
        suspend_fg: bool,
    },
    OpenOfficialRobloxSettingsFolder,

    EditLayoutConfig {
        monitor_idx: i32,
        mode_idx: i32,
        rows_str: String,
        cols_str: String,
        gap_str: String,
        margin_str: String,
        fixed_w_str: String,
        fixed_h_str: String,
        always_on_top: bool,
        rename_alias: bool,
    },
    RefreshMonitors,
    CaptureFixedPositions,
    RestoreOriginalPositions,
    SwapOrMoveSlot {
        from_slot: i32,
        to_slot: i32,
    },
    SaveNamedLayout(String),
    LoadNamedLayout(i32),
    DeleteNamedLayout(i32),

    SelectPreset(String),
    ApplyPreset(String),
    CreatePreset {
        name: String,
        desc: String,
        group: String,
        aliases_csv: String,
        game_link: String,
    },
    UpdatePreset {
        id: String,
        name: String,
        desc: String,
        group: String,
        aliases_csv: String,
        game_link: String,
    },
    DuplicatePreset(String),
    DeletePreset(String),
    RestoreDefaultPresets,
    ExportPreset {
        id: String,
        file_input: String,
    },
    ImportPreset(String),
    OpenExportsFolder,

    FilterLogs {
        search: String,
        severity_idx: i32,
    },
    ClearLogsView,
    OpenLogsFolder,

    SaveSettings {
        dark_mode: bool,
        active_ms_str: String,
        minimized_ms_str: String,
        idle_ms_str: String,
        enable_gpu: bool,
        history_pts_str: String,
        confirm_terminate: bool,
        rename_alias: bool,
        default_link: String,
    },
    OpenConfigFolder,
}

#[derive(Debug, Clone)]
pub struct SessionRowDto {
    pub session_key: String,
    pub pid: i32,
    pub alias: String,
    pub group: String,
    pub notes: String,
    pub exe_type: String,
    pub classification: String,
    pub status_label: String,
    pub status_tone: i32,
    pub cpu_text: String,
    pub working_set_text: String,
    pub private_bytes_text: String,
    pub gpu_text: String,
    pub uptime_text: String,
    pub priority_text: String,
    pub priority_index: i32,
    pub window_vis_text: String,
    pub responsive_text: String,
    pub policy_text: String,
    pub selected: bool,
    pub is_playable: bool,
    pub always_on_top: bool,
    pub eco_qos: bool,
    pub auto_trim_override: bool,
    pub custom_threshold_mb: i32,
    pub policy_suspended: bool,
    pub suspended_reason: String,
    pub order_slot: i32,
}

#[derive(Debug, Clone)]
pub struct InspectedSessionDto {
    pub key: String,
    pub pid: i32,
    pub exe: String,
    pub alias: String,
    pub group: String,
    pub notes: String,
    pub priority_index: i32,
    pub eco_qos: bool,
    pub always_on_top: bool,
    pub auto_trim: bool,
    pub threshold_mb_str: String,
    pub policy_suspended: bool,
    pub suspended_reason: String,
}

#[derive(Debug, Clone)]
pub struct TrimRecordDto {
    pub timestamp: String,
    pub alias: String,
    pub pid: i32,
    pub mode: String,
    pub before_mb: String,
    pub after_mb: String,
    pub reclaimed_mb: String,
    pub private_mb: String,
}

#[derive(Debug, Clone)]
pub struct LayoutSlotPreviewDto {
    pub slot_index: i32,
    pub session_key: String,
    pub label: String,
    pub coords_text: String,
    pub norm_x: f32,
    pub norm_y: f32,
    pub norm_w: f32,
    pub norm_h: f32,
}

#[derive(Debug, Clone)]
pub struct PresetItemDto {
    pub id: String,
    pub name: String,
    pub description: String,
    pub group_name: String,
    pub aliases_csv: String,
    pub game_link: String,
    pub layout_summary: String,
    pub policy_summary: String,
    pub is_active: bool,
}

#[derive(Debug, Clone)]
pub struct LogEntryDto {
    pub timestamp: String,
    pub severity: String,
    pub severity_tone: i32,
    pub category: String,
    pub message: String,
}

/// Complete, pre-formatted immutable view snapshot sent from the background worker to the Slint UI.
#[derive(Debug, Clone)]
pub struct UiSnapshot {
    pub sync_form_fields: bool,
    pub dark_mode: bool,
    pub banner_message: String,
    pub banner_tone: i32,
    pub pending_terminate_confirm: Option<(String, String)>,

    pub active_session_count_text: String,
    pub active_session_sub_text: String,
    pub roblox_ram_text: String,
    pub roblox_ram_sub_text: String,
    pub roblox_cpu_text: String,
    pub roblox_gpu_sub_text: String,
    pub manager_usage_text: String,
    pub manager_poll_sub_text: String,

    pub playable_sessions: Vec<SessionRowDto>,
    pub filtered_sessions: Vec<SessionRowDto>,
    pub inspected: Option<InspectedSessionDto>,
    pub inspect_changed: bool,

    pub agg_cpu_svg: String,
    pub agg_ram_svg: String,
    pub system_ram_note: String,
    pub graph_session_names: Vec<String>,
    pub selected_graph_session_index: i32,
    pub sess_graph_title: String,
    pub sess_cpu_current: String,
    pub sess_cpu_svg: String,
    pub sess_ram_current: String,
    pub sess_ram_svg: String,

    pub cpu_policy: CpuPolicy,
    pub ram_policy: MemoryPolicy,
    pub official_fps_cap_text: String,
    pub official_quality_text: String,
    pub official_fastflags_text: String,
    pub official_gfx_guidance: String,
    pub trim_history: Vec<TrimRecordDto>,

    pub monitor_labels: Vec<String>,
    pub selected_monitor_index: i32,
    pub selected_monitor_details: String,
    pub active_layout: WindowLayoutSettings,
    pub preview_slots: Vec<LayoutSlotPreviewDto>,
    pub saved_layout_names: Vec<String>,

    pub presets: Vec<PresetItemDto>,
    pub selected_preset_editor: Option<PresetItemDto>,
    pub preset_selection_changed: bool,
    pub exports_dir_hint: String,

    pub recent_logs: Vec<LogEntryDto>,
    pub filtered_logs: Vec<LogEntryDto>,
    pub log_file_path_text: String,

    pub config: AppConfig,
    pub config_path_display: String,
    pub privilege_mode_display: String,
    pub is_standard_user: bool,
    pub roblox_install_display: String,
    pub app_version: String,
    pub hardware_summary: String,
}

pub struct AppCoordinator {
    backend: Arc<dyn PlatformBackend>,
    store: ConfigStore,
    pub config: AppConfig,
    pub logger: ActivityLogger,
    pub registry: SessionRegistry,
    pub monitor: PerformanceMonitor,
    pub memory_opt: MemoryOptimizer,
    pub cpu_mgr: CpuResourceManager,
    pub layout_engine: WindowLayoutEngine,

    session_query: SessionQuery,
    inspected_key: Option<String>,
    inspect_dirty: bool,
    selected_graph_idx: usize,
    selected_preset_id: String,
    preset_dirty: bool,
    sync_forms_next: bool,

    log_search: String,
    log_severity_idx: i32,

    banner_message: String,
    banner_tone: i32,
    pending_terminate_confirm: Option<(String, String)>,
    ui_minimized: bool,

    cached_monitors: Vec<MonitorDescriptor>,
    cached_install: RobloxInstallStatus,
    cached_gfx: OfficialGraphicsSummary,
    latest_telemetry: AggregateTelemetry,
}

impl AppCoordinator {
    pub fn new(
        backend: Arc<dyn PlatformBackend>,
        store: ConfigStore,
        logger: ActivityLogger,
    ) -> Self {
        let outcome = store.load_or_recover();
        let config = outcome.config;

        let mut banner_message = String::new();
        let mut banner_tone = 0;

        if let Some(migrated) = outcome.migrated_from_version {
            let msg = format!(
                "Migrated configuration from schema v{migrated} to v{}.",
                config.schema_version
            );
            logger.info("Config", msg.clone());
            banner_message = msg;
            banner_tone = 1;
        }
        if let Some(recovered) = outcome.recovered_from_corruption {
            logger.warn("Config", recovered.clone());
            banner_message = recovered;
            banner_tone = 2;
        }

        let registry = SessionRegistry::new(
            backend.clone(),
            logger.clone(),
            config.active_layout.rename_windows_to_alias,
        );
        let monitor = PerformanceMonitor::new(backend.clone());
        let memory_opt = MemoryOptimizer::new(backend.clone(), logger.clone());
        let cpu_mgr = CpuResourceManager::new(backend.clone(), logger.clone());
        let layout_engine = WindowLayoutEngine::new(backend.clone(), logger.clone());

        let cached_monitors = backend.enumerate_monitors().unwrap_or_default();
        let cached_install = backend.detect_roblox_installation();
        let cached_gfx = backend.inspect_official_graphics_settings();

        let selected_preset_id = config
            .active_preset_id
            .clone()
            .or_else(|| config.presets.first().map(|p| p.id.clone()))
            .unwrap_or_default();

        logger.info(
            "Startup",
            "Roblox Session Manager initialized in local-only zero-credential mode.",
        );

        let mut coord = Self {
            backend,
            store,
            config,
            logger,
            registry,
            monitor,
            memory_opt,
            cpu_mgr,
            layout_engine,
            session_query: SessionQuery::default(),
            inspected_key: None,
            inspect_dirty: true,
            selected_graph_idx: 0,
            selected_preset_id,
            preset_dirty: true,
            sync_forms_next: true,
            log_search: String::new(),
            log_severity_idx: 0,
            banner_message,
            banner_tone,
            pending_terminate_confirm: None,
            ui_minimized: false,
            cached_monitors,
            cached_install,
            cached_gfx,
            latest_telemetry: AggregateTelemetry::default(),
        };

        coord.tick_background();
        coord
    }

    pub fn next_poll_interval(&self) -> Duration {
        compute_adaptive_poll_interval(
            &self.config.monitoring,
            self.registry.total_count(),
            self.ui_minimized,
        )
    }

    /// Runs one full non-UI background cycle: process/window discovery, CPU/RAM/GPU counter sampling,
    /// adaptive CPU policy reconciliation, and guarded automatic working-set trimming.
    pub fn tick_background(&mut self) {
        let (preset_aliases, preset_group) = self.active_preset_defaults();
        match self.registry.refresh_discovery(
            &self.config.session_metadata,
            &preset_aliases,
            &preset_group,
        ) {
            Ok(disc) => {
                if let Some(notice) = disc.concurrent_launch_notice {
                    self.set_banner(notice, 2);
                }
            }
            Err(err) => {
                self.logger
                    .error("Discovery", format!("Process discovery failed: {err}"));
            }
        }

        // Auto-select first playable session in inspector if previous one closed
        if let Some(ref key) = self.inspected_key {
            if self.registry.get_session(key).is_none() {
                self.inspected_key = None;
                self.inspect_dirty = true;
            }
        }
        if self.inspected_key.is_none() {
            if let Some(first_key) = self.registry.sessions_map().keys().next().cloned() {
                self.inspected_key = Some(first_key);
                self.inspect_dirty = true;
            }
        }

        let eco_states = self.cpu_mgr.eco_qos_map();
        self.latest_telemetry = self.monitor.sample_all(
            self.registry.sessions_map_mut(),
            &self.config.monitoring,
            self.ui_minimized,
            &eco_states,
        );

        self.cpu_mgr.reconcile_policies(
            self.registry.sessions_map_mut(),
            &self.config.global_cpu_policy,
        );

        let outcomes = self.memory_opt.evaluate_automatic_policies(
            self.registry.sessions_map_mut(),
            &self.config.global_memory_policy,
        );
        if !outcomes.is_empty() {
            // Check if any session just auto-suspended so we notify the user prominently
            let suspended_msg = self.registry.sessions_map().values().find_map(|s| {
                s.memory_policy_auto_suspended_reason
                    .as_ref()
                    .map(|reason| format!("{}: {}", s.display_label(), reason))
            });
            if let Some(msg) = suspended_msg {
                self.set_banner(msg, 2);
            }
        }
    }

    pub fn handle_command(&mut self, cmd: UiCommand) {
        self.pending_terminate_confirm = None;
        if let Err(err) = self.try_handle_command(cmd) {
            self.logger.error("Action", err.to_string());
            self.set_banner(err.to_string(), 3);
        }
    }

    fn try_handle_command(&mut self, cmd: UiCommand) -> Result<(), AppError> {
        match cmd {
            UiCommand::RefreshNow => {
                self.cached_monitors = self.backend.enumerate_monitors().unwrap_or_default();
                self.cached_install = self.backend.detect_roblox_installation();
                self.cached_gfx = self.backend.inspect_official_graphics_settings();
                self.tick_background();
            }
            UiCommand::SetWindowMinimizedState(min) => {
                self.ui_minimized = min;
            }
            UiCommand::ToggleTheme => {
                self.config.theme = match self.config.theme {
                    ThemeMode::Dark => ThemeMode::Light,
                    ThemeMode::Light => ThemeMode::Dark,
                };
                self.store.save_atomic(&self.config)?;
                self.sync_forms_next = true;
            }
            UiCommand::DismissBanner => {
                self.banner_message.clear();
                self.banner_tone = 0;
            }
            UiCommand::LaunchOfficialRoblox(link) => {
                let target = if link.trim().is_empty() {
                    self.config.default_game_link.clone()
                } else {
                    link
                };
                let msg = self.registry.launch_official_session(&target)?;
                self.set_banner(msg, 1);
                self.tick_background();
            }
            UiCommand::TileAllWindows => {
                let report = self.layout_engine.apply_layout(
                    self.registry.sessions_map_mut(),
                    &self.config.active_layout,
                    false,
                )?;
                if let Some(warn) = report.fallback_notice {
                    self.set_banner(warn, 2);
                } else {
                    self.set_banner(
                        format!(
                            "Tiled {} window(s) on '{}'.",
                            report.placements.len(),
                            report.monitor_used.friendly_name
                        ),
                        1,
                    );
                }
            }
            UiCommand::TileSelectedWindows => {
                let report = self.layout_engine.apply_layout(
                    self.registry.sessions_map_mut(),
                    &self.config.active_layout,
                    true,
                )?;
                self.set_banner(
                    format!(
                        "Tiled {} selected window(s) on '{}'.",
                        report.placements.len(),
                        report.monitor_used.friendly_name
                    ),
                    1,
                );
            }
            UiCommand::TrimAllSessions => {
                let keys: Vec<String> = self
                    .registry
                    .sessions_map()
                    .iter()
                    .filter(|(_, s)| s.executable_kind.is_playable_candidate())
                    .map(|(k, _)| k.clone())
                    .collect();
                if keys.is_empty() {
                    return Err(AppError::NoSessionsRunning);
                }
                let mut total_reclaimed: i64 = 0;
                let mut count = 0usize;
                for k in keys {
                    if let Some(sess) = self.registry.get_session_mut(&k) {
                        if let Ok(out) = self.memory_opt.trim_session_manual(sess) {
                            total_reclaimed += out.reclaimed_working_set_bytes();
                            count += 1;
                        }
                    }
                }
                self.set_banner(
                    format!(
                        "Trimmed working sets across {} session(s), reclaiming {:.1} MiB physical RAM.",
                        count,
                        total_reclaimed as f64 / (1024.0 * 1024.0)
                    ),
                    1,
                );
                self.tick_background();
            }
            UiCommand::FocusSession(key) => {
                let sess = self
                    .registry
                    .get_session(&key)
                    .ok_or(AppError::NoSessionsRunning)?;
                self.layout_engine.focus_session(sess)?;
                self.tick_background();
            }
            UiCommand::TrimSession(key) => {
                let sess = self
                    .registry
                    .get_session_mut(&key)
                    .ok_or(AppError::NoSessionsRunning)?;
                let out = self.memory_opt.trim_session_manual(sess)?;
                self.set_banner(
                    format!(
                        "Trimmed {}: {:.1} MiB -> {:.1} MiB ({:+.1} MiB working set).",
                        out.alias,
                        out.before_working_set_bytes as f64 / (1024.0 * 1024.0),
                        out.after_working_set_bytes as f64 / (1024.0 * 1024.0),
                        out.reclaimed_working_set_bytes() as f64 / (1024.0 * 1024.0)
                    ),
                    1,
                );
                self.tick_background();
            }
            UiCommand::MinimizeToggleSession(key) => {
                let currently_min = self
                    .registry
                    .get_session(&key)
                    .and_then(|s| s.primary_window.as_ref())
                    .map(|w| w.minimized)
                    .unwrap_or(false);
                self.layout_engine.set_minimized_batch(
                    self.registry.sessions_map_mut(),
                    std::slice::from_ref(&key),
                    !currently_min,
                );
                self.tick_background();
            }
            UiCommand::InspectSession(key) => {
                if self.registry.get_session(&key).is_some() {
                    self.inspected_key = Some(key);
                    self.inspect_dirty = true;
                }
            }
            UiCommand::UpdateSessionFilter {
                search,
                filter_idx,
                sort_idx,
            } => {
                self.session_query.search_text = search;
                self.session_query.kind_filter = SessionFilterKind::from_index(filter_idx);
                self.session_query.sort_by = SessionSortField::from_index(sort_idx);
            }
            UiCommand::ToggleSelectSession(key) => {
                let next = !self
                    .registry
                    .get_session(&key)
                    .map(|s| s.selected)
                    .unwrap_or(false);
                self.registry.set_session_selected(&key, next);
            }
            UiCommand::SelectAllPlayable(sel) => {
                self.registry.set_all_playable_selected(sel);
            }
            UiCommand::BatchTrimSelected => {
                let keys = self.registry.selected_keys();
                if keys.is_empty() {
                    return Err(AppError::ValidationError {
                        reason: "Select at least one session checkbox first.".to_string(),
                    });
                }
                let mut count = 0;
                for k in keys {
                    if let Some(s) = self.registry.get_session_mut(&k) {
                        if self.memory_opt.trim_session_manual(s).is_ok() {
                            count += 1;
                        }
                    }
                }
                self.set_banner(
                    format!("Trimmed working sets for {count} selected session(s)."),
                    1,
                );
                self.tick_background();
            }
            UiCommand::BatchMinimizeSelected(minimize) => {
                let keys = self.registry.selected_keys();
                if keys.is_empty() {
                    return Err(AppError::ValidationError {
                        reason: "Select at least one session checkbox first.".to_string(),
                    });
                }
                let count = self.layout_engine.set_minimized_batch(
                    self.registry.sessions_map_mut(),
                    &keys,
                    minimize,
                );
                self.set_banner(
                    format!(
                        "{} {} selected session window(s).",
                        if minimize { "Minimized" } else { "Restored" },
                        count
                    ),
                    1,
                );
                self.tick_background();
            }
            UiCommand::BatchRestoreCpuSelected => {
                let keys = self.registry.selected_keys();
                for k in keys {
                    if let Some(s) = self.registry.get_session_mut(&k) {
                        let _ = self.cpu_mgr.restore_session_baseline(s);
                    }
                }
                self.set_banner(
                    "Restored original OS CPU baselines on selected sessions.".to_string(),
                    1,
                );
                self.tick_background();
            }
            UiCommand::BatchCloseSelected => {
                let keys = self.registry.selected_keys();
                if keys.is_empty() {
                    return Err(AppError::ValidationError {
                        reason: "Select at least one session checkbox first.".to_string(),
                    });
                }
                for k in keys {
                    let _ = self.registry.close_session_gracefully(&k);
                }
                self.set_banner(
                    "Sent graceful WM_CLOSE to selected session windows.".to_string(),
                    1,
                );
                self.tick_background();
            }
            UiCommand::SaveSessionMetadata {
                key,
                alias,
                group,
                notes,
            } => {
                let saved = self
                    .registry
                    .update_session_metadata(&key, &alias, &group, &notes)?;
                self.config.session_metadata.insert(key, saved);
                self.store.save_atomic(&self.config)?;
                self.inspect_dirty = true;
                self.set_banner(
                    "Saved local session alias, group, and notes.".to_string(),
                    1,
                );
            }
            UiCommand::MoveSessionSlot { key, move_up } => {
                if self.registry.move_session_order(&key, move_up) {
                    self.set_banner("Updated session layout slot order.".to_string(), 1);
                }
            }
            UiCommand::RestoreWindowTitle(key) => {
                self.registry.restore_original_window_title(&key)?;
                self.set_banner("Restored original Roblox window title.".to_string(), 1);
            }
            UiCommand::ApplySessionPriority { key, priority_idx } => {
                let prio = CpuPriorityClass::from_index(priority_idx);
                let sess = self
                    .registry
                    .get_session_mut(&key)
                    .ok_or(AppError::NoSessionsRunning)?;
                self.cpu_mgr.set_manual_priority(sess, prio)?;
                self.inspect_dirty = true;
            }
            UiCommand::ApplySessionAffinityPreset { key, preset_kind } => {
                let sess = self
                    .registry
                    .get_session_mut(&key)
                    .ok_or(AppError::NoSessionsRunning)?;
                let sys = sess.baseline.system_affinity_mask;
                let mask = compute_affinity_preset_mask(sys, preset_kind);
                self.cpu_mgr.set_manual_affinity(sess, mask)?;
                let label = sess.display_label();
                self.set_banner(
                    format!("Applied CPU affinity mask 0x{mask:X} to {label}."),
                    1,
                );
            }
            UiCommand::ToggleSessionEcoQos { key, enabled } => {
                let sess = self
                    .registry
                    .get_session_mut(&key)
                    .ok_or(AppError::NoSessionsRunning)?;
                self.cpu_mgr.set_manual_eco_qos(sess, enabled)?;
                self.inspect_dirty = true;
            }
            UiCommand::ToggleSessionTopmost { key, always_on_top } => {
                let sess = self
                    .registry
                    .get_session_mut(&key)
                    .ok_or(AppError::NoSessionsRunning)?;
                self.layout_engine
                    .set_always_on_top_session(sess, always_on_top)?;
                self.inspect_dirty = true;
            }
            UiCommand::RestoreSessionCpu(key) => {
                let sess = self
                    .registry
                    .get_session_mut(&key)
                    .ok_or(AppError::NoSessionsRunning)?;
                self.cpu_mgr.restore_session_baseline(sess)?;
                self.inspect_dirty = true;
                self.set_banner(
                    "Restored original CPU priority, affinity, and EcoQoS.".to_string(),
                    1,
                );
            }
            UiCommand::SaveSessionRamOverride {
                key,
                enabled,
                threshold_mb_str,
            } => {
                let mb: u64 =
                    threshold_mb_str
                        .trim()
                        .parse()
                        .map_err(|_| AppError::ValidationError {
                            reason: "Threshold MiB must be a valid positive integer.".to_string(),
                        })?;
                let sess = self
                    .registry
                    .get_session_mut(&key)
                    .ok_or(AppError::NoSessionsRunning)?;
                if enabled {
                    sess.custom_memory_policy = Some(
                        MemoryPolicy {
                            auto_trim_enabled: true,
                            threshold_mb: mb,
                            rearm_below_mb: (mb * 80 / 100).max(192),
                            cooldown_secs: self.config.global_memory_policy.cooldown_secs,
                            suspend_when_foreground: self
                                .config
                                .global_memory_policy
                                .suspend_when_foreground,
                            manually_suspended: false,
                        }
                        .sanitized(),
                    );
                } else {
                    sess.custom_memory_policy = None;
                }
                self.inspect_dirty = true;
                self.set_banner(
                    "Updated per-session RAM optimization override.".to_string(),
                    1,
                );
            }
            UiCommand::ResumeSuspendedRamPolicy(key) => {
                let sess = self
                    .registry
                    .get_session_mut(&key)
                    .ok_or(AppError::NoSessionsRunning)?;
                self.memory_opt.resume_suspended_policy(sess);
                self.inspect_dirty = true;
                self.set_banner(
                    "Resumed automatic working-set trimming for session.".to_string(),
                    1,
                );
            }
            UiCommand::GracefulCloseSession(key) => {
                self.registry.close_session_gracefully(&key)?;
                self.tick_background();
            }
            UiCommand::RequestForceTerminate(key) => {
                let sess = self
                    .registry
                    .get_session(&key)
                    .ok_or(AppError::NoSessionsRunning)?;
                if self.config.confirm_before_terminate {
                    self.pending_terminate_confirm = Some((
                        key,
                        format!("{} (PID {})", sess.display_label(), sess.identity.pid),
                    ));
                } else {
                    self.registry.force_terminate_session(&key)?;
                    self.tick_background();
                }
            }
            UiCommand::ConfirmForceTerminate(key) => {
                self.registry.force_terminate_session(&key)?;
                self.set_banner("Terminated verified Roblox process.".to_string(), 2);
                self.tick_background();
            }
            UiCommand::SelectGraphSession(idx) => {
                self.selected_graph_idx = idx.max(0) as usize;
            }
            UiCommand::SaveGlobalCpuPolicy {
                enabled,
                adaptive,
                fg_idx,
                bg_idx,
                bg_eco_qos,
            } => {
                self.config.global_cpu_policy = CpuPolicy {
                    enabled,
                    adaptive_foreground_background: adaptive,
                    foreground_priority: CpuPriorityClass::from_index(fg_idx),
                    background_priority: CpuPriorityClass::from_index(bg_idx),
                    affinity_mask: None,
                    background_eco_qos: bg_eco_qos,
                };
                self.store.save_atomic(&self.config)?;
                self.cpu_mgr.reconcile_policies(
                    self.registry.sessions_map_mut(),
                    &self.config.global_cpu_policy,
                );
                self.sync_forms_next = true;
                self.set_banner(
                    "Saved and reconciled global CPU resource policy.".to_string(),
                    1,
                );
            }
            UiCommand::RestoreAllCpuBaselines => {
                self.config.global_cpu_policy.enabled = false;
                for sess in self.registry.sessions_map_mut().values_mut() {
                    let _ = self.cpu_mgr.restore_session_baseline(sess);
                }
                self.store.save_atomic(&self.config)?;
                self.sync_forms_next = true;
                self.set_banner(
                    "Disabled global CPU policy and restored all original baselines.".to_string(),
                    1,
                );
            }
            UiCommand::SaveGlobalRamPolicy {
                enabled,
                threshold_str,
                rearm_str,
                cooldown_str,
                suspend_fg,
            } => {
                let threshold_mb: u64 =
                    threshold_str
                        .trim()
                        .parse()
                        .map_err(|_| AppError::ValidationError {
                            reason: "Soft trigger threshold must be a valid integer (MiB)."
                                .to_string(),
                        })?;
                let rearm_below_mb: u64 =
                    rearm_str
                        .trim()
                        .parse()
                        .map_err(|_| AppError::ValidationError {
                            reason: "Rearm hysteresis watermark must be a valid integer (MiB)."
                                .to_string(),
                        })?;
                let cooldown_secs: u64 =
                    cooldown_str
                        .trim()
                        .parse()
                        .map_err(|_| AppError::ValidationError {
                            reason: "Cooldown interval must be a valid integer (seconds)."
                                .to_string(),
                        })?;
                self.config.global_memory_policy = MemoryPolicy {
                    auto_trim_enabled: enabled,
                    threshold_mb,
                    rearm_below_mb,
                    cooldown_secs,
                    suspend_when_foreground: suspend_fg,
                    manually_suspended: false,
                }
                .sanitized();
                self.store.save_atomic(&self.config)?;
                self.sync_forms_next = true;
                self.set_banner(
                    "Saved global working-set RAM optimization policy.".to_string(),
                    1,
                );
            }
            UiCommand::OpenOfficialRobloxSettingsFolder => {
                if let Some(ref xml_path) = self.cached_gfx.settings_xml_path {
                    if let Some(parent) = xml_path.parent() {
                        self.backend.open_local_folder_in_explorer(parent)?;
                        return Ok(());
                    }
                }
                return Err(AppError::RobloxNotInstalled);
            }
            UiCommand::EditLayoutConfig {
                monitor_idx,
                mode_idx,
                rows_str,
                cols_str,
                gap_str,
                margin_str,
                fixed_w_str,
                fixed_h_str,
                always_on_top,
                rename_alias,
            } => {
                let target_device = self
                    .cached_monitors
                    .get(monitor_idx.max(0) as usize)
                    .map(|m| m.device_id.clone());
                self.config.active_layout.target_monitor_device = target_device;
                self.config.active_layout.mode = GridLayoutMode::from_index(mode_idx);
                if let Ok(r) = rows_str.trim().parse::<u32>() {
                    self.config.active_layout.custom_rows = r;
                }
                if let Ok(c) = cols_str.trim().parse::<u32>() {
                    self.config.active_layout.custom_cols = c;
                }
                if let Ok(g) = gap_str.trim().parse::<i32>() {
                    self.config.active_layout.gap_px = g;
                }
                if let Ok(m) = margin_str.trim().parse::<i32>() {
                    self.config.active_layout.margin_px = m;
                }
                if let Ok(fw) = fixed_w_str.trim().parse::<i32>() {
                    self.config.active_layout.fixed_width = fw;
                }
                if let Ok(fh) = fixed_h_str.trim().parse::<i32>() {
                    self.config.active_layout.fixed_height = fh;
                }
                self.config.active_layout.apply_always_on_top = always_on_top;
                self.config.active_layout.rename_windows_to_alias = rename_alias;
                self.config.active_layout = self.config.active_layout.clone().sanitized();
                self.registry.set_rename_windows_to_alias(rename_alias);
                self.store.save_atomic(&self.config)?;
            }
            UiCommand::RefreshMonitors => {
                self.cached_monitors = self.backend.enumerate_monitors()?;
                self.set_banner(
                    format!("Detected {} active display(s).", self.cached_monitors.len()),
                    1,
                );
            }
            UiCommand::CaptureFixedPositions => {
                let count = self.layout_engine.capture_current_positions_as_fixed_slots(
                    self.registry.sessions_map_mut(),
                    &mut self.config.active_layout,
                );
                self.store.save_atomic(&self.config)?;
                self.sync_forms_next = true;
                self.set_banner(
                    format!(
                        "Captured {count} live window position(s) into Fixed Window Positions."
                    ),
                    1,
                );
            }
            UiCommand::RestoreOriginalPositions => {
                let count = self
                    .layout_engine
                    .restore_original_geometries(self.registry.sessions_map_mut());
                self.set_banner(
                    format!("Restored original geometry on {count} window(s)."),
                    1,
                );
            }
            UiCommand::SwapOrMoveSlot { from_slot, to_slot } => {
                if from_slot >= 0
                    && to_slot >= 0
                    && WindowLayoutEngine::reorder_playable_slot(
                        self.registry.sessions_map_mut(),
                        from_slot as usize,
                        to_slot as usize,
                    )
                {
                    self.set_banner(
                        format!(
                            "Moved session from Slot #{} to Slot #{}.",
                            from_slot + 1,
                            to_slot + 1
                        ),
                        1,
                    );
                }
            }
            UiCommand::SaveNamedLayout(name) => {
                let clean = validate_user_text_field("Layout name", &name, 64)?;
                if clean.is_empty() {
                    return Err(AppError::ValidationError {
                        reason: "Enter a layout name before saving.".to_string(),
                    });
                }
                self.config
                    .saved_layouts
                    .insert(clean.clone(), self.config.active_layout.clone());
                self.store.save_atomic(&self.config)?;
                self.sync_forms_next = true;
                self.set_banner(format!("Saved window layout '{clean}'."), 1);
            }
            UiCommand::LoadNamedLayout(idx) => {
                let names: Vec<String> = self.config.saved_layouts.keys().cloned().collect();
                if let Some(name) = names.get(idx.max(0) as usize) {
                    if let Some(layout) = self.config.saved_layouts.get(name).cloned() {
                        self.config.active_layout = layout;
                        self.registry.set_rename_windows_to_alias(
                            self.config.active_layout.rename_windows_to_alias,
                        );
                        self.store.save_atomic(&self.config)?;
                        self.sync_forms_next = true;
                        self.set_banner(format!("Loaded saved layout '{name}'."), 1);
                    }
                }
            }
            UiCommand::DeleteNamedLayout(idx) => {
                let names: Vec<String> = self.config.saved_layouts.keys().cloned().collect();
                if let Some(name) = names.get(idx.max(0) as usize) {
                    self.config.saved_layouts.remove(name);
                    self.store.save_atomic(&self.config)?;
                    self.sync_forms_next = true;
                    self.set_banner(format!("Deleted saved layout '{name}'."), 1);
                }
            }
            UiCommand::SelectPreset(id) => {
                self.selected_preset_id = id;
                self.preset_dirty = true;
            }
            UiCommand::ApplyPreset(id) => {
                let summary = PresetManager::apply_preset_to_runtime(
                    &mut self.config,
                    &id,
                    &mut self.registry,
                )?;
                self.selected_preset_id = id;
                self.preset_dirty = true;
                self.sync_forms_next = true;
                self.store.save_atomic(&self.config)?;

                if self.registry.playable_count() > 0 {
                    let _ = self.layout_engine.apply_layout(
                        self.registry.sessions_map_mut(),
                        &self.config.active_layout,
                        false,
                    );
                }

                if summary.missing_session_aliases.is_empty() {
                    self.set_banner(
                        format!(
                            "Applied preset '{}' across {} active session(s).",
                            summary.preset_name, summary.aliases_applied
                        ),
                        1,
                    );
                } else {
                    let msg = format!(
                        "Applied preset '{}' ({} running; {} preset slot(s) not currently open: {}).",
                        summary.preset_name,
                        summary.aliases_applied,
                        summary.missing_session_aliases.len(),
                        summary.missing_session_aliases.join(", ")
                    );
                    self.logger.info("Presets", msg.clone());
                    self.set_banner(msg, 2);
                }
                self.tick_background();
            }
            UiCommand::CreatePreset {
                name,
                desc,
                group,
                aliases_csv,
                game_link,
            } => {
                let created = PresetManager::create_preset(
                    &mut self.config,
                    &name,
                    &desc,
                    &group,
                    &aliases_csv,
                    &game_link,
                )?;
                self.selected_preset_id = created.id;
                self.preset_dirty = true;
                self.store.save_atomic(&self.config)?;
                self.logger
                    .success("Presets", format!("Created preset '{}'.", created.name));
                self.set_banner(format!("Created preset '{}'.", created.name), 1);
            }
            UiCommand::UpdatePreset {
                id,
                name,
                desc,
                group,
                aliases_csv,
                game_link,
            } => {
                PresetManager::rename_preset(&mut self.config, &id, &name)?;
                let updated = PresetManager::update_preset_from_current_settings(
                    &mut self.config,
                    &id,
                    &desc,
                    &group,
                    &aliases_csv,
                    &game_link,
                )?;
                self.preset_dirty = true;
                self.store.save_atomic(&self.config)?;
                self.set_banner(format!("Updated preset '{}'.", updated.name), 1);
            }
            UiCommand::DuplicatePreset(id) => {
                let copy = PresetManager::duplicate_preset(&mut self.config, &id)?;
                self.selected_preset_id = copy.id;
                self.preset_dirty = true;
                self.store.save_atomic(&self.config)?;
                self.set_banner(format!("Duplicated preset as '{}'.", copy.name), 1);
            }
            UiCommand::DeletePreset(id) => {
                PresetManager::delete_preset(&mut self.config, &id)?;
                if self.selected_preset_id == id {
                    self.selected_preset_id = self
                        .config
                        .presets
                        .first()
                        .map(|p| p.id.clone())
                        .unwrap_or_default();
                }
                self.preset_dirty = true;
                self.store.save_atomic(&self.config)?;
                self.set_banner("Deleted preset.".to_string(), 1);
            }
            UiCommand::RestoreDefaultPresets => {
                PresetManager::restore_defaults(&mut self.config);
                self.selected_preset_id = self.config.active_preset_id.clone().unwrap_or_default();
                self.preset_dirty = true;
                self.store.save_atomic(&self.config)?;
                self.set_banner("Restored built-in default presets.".to_string(), 1);
            }
            UiCommand::ExportPreset { id, file_input } => {
                let target = self.resolve_export_import_path(&file_input, "preset-export.json");
                PresetManager::export_preset_to_file(&self.config, &id, &target)?;
                let msg = format!("Exported validated preset JSON to '{}'.", target.display());
                self.logger.success("Presets", msg.clone());
                self.set_banner(msg, 1);
            }
            UiCommand::ImportPreset(file_input) => {
                let source = self.resolve_export_import_path(&file_input, "preset-export.json");
                let imported = PresetManager::import_preset_from_file(&mut self.config, &source)?;
                self.selected_preset_id = imported.id;
                self.preset_dirty = true;
                self.store.save_atomic(&self.config)?;
                let msg = format!("Imported and validated preset '{}'.", imported.name);
                self.logger.success("Presets", msg.clone());
                self.set_banner(msg, 1);
            }
            UiCommand::OpenExportsFolder => {
                let dir = self.exports_dir();
                let _ = std::fs::create_dir_all(&dir);
                self.backend.open_local_folder_in_explorer(&dir)?;
            }
            UiCommand::FilterLogs {
                search,
                severity_idx,
            } => {
                self.log_search = search;
                self.log_severity_idx = severity_idx;
            }
            UiCommand::ClearLogsView => {
                self.logger.clear_memory_entries();
            }
            UiCommand::OpenLogsFolder => {
                if let Some(path) = self.logger.log_file_path() {
                    if let Some(dir) = path.parent() {
                        self.backend.open_local_folder_in_explorer(dir)?;
                    }
                }
            }
            UiCommand::SaveSettings {
                dark_mode,
                active_ms_str,
                minimized_ms_str,
                idle_ms_str,
                enable_gpu,
                history_pts_str,
                confirm_terminate,
                rename_alias,
                default_link,
            } => {
                let act: u64 =
                    active_ms_str
                        .trim()
                        .parse()
                        .map_err(|_| AppError::ValidationError {
                            reason: "Active refresh interval must be an integer in ms.".to_string(),
                        })?;
                let min_ms: u64 =
                    minimized_ms_str
                        .trim()
                        .parse()
                        .map_err(|_| AppError::ValidationError {
                            reason: "Minimized refresh interval must be an integer in ms."
                                .to_string(),
                        })?;
                let idle_ms: u64 =
                    idle_ms_str
                        .trim()
                        .parse()
                        .map_err(|_| AppError::ValidationError {
                            reason: "Idle discovery interval must be an integer in ms.".to_string(),
                        })?;
                let hist: usize =
                    history_pts_str
                        .trim()
                        .parse()
                        .map_err(|_| AppError::ValidationError {
                            reason: "History buffer points must be an integer.".to_string(),
                        })?;

                self.config.theme = if dark_mode {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                };
                self.config.monitoring.active_interval_ms = act;
                self.config.monitoring.minimized_interval_ms = min_ms;
                self.config.monitoring.idle_discovery_interval_ms = idle_ms;
                self.config.monitoring.enable_gpu_counters = enable_gpu;
                self.config.monitoring.history_points = hist;
                self.config.confirm_before_terminate = confirm_terminate;
                self.config.active_layout.rename_windows_to_alias = rename_alias;
                self.config.default_game_link = default_link;
                self.config = self.config.clone().validate_and_sanitize()?;
                self.registry.set_rename_windows_to_alias(rename_alias);
                self.store.save_atomic(&self.config)?;
                self.sync_forms_next = true;
                self.set_banner("Saved application settings atomically.".to_string(), 1);
            }
            UiCommand::OpenConfigFolder => {
                if let Some(dir) = self.store.path().parent() {
                    let _ = std::fs::create_dir_all(dir);
                    self.backend.open_local_folder_in_explorer(dir)?;
                }
            }
        }
        Ok(())
    }

    pub fn build_ui_snapshot(&mut self) -> UiSnapshot {
        let sync_form_fields = self.sync_forms_next;
        self.sync_forms_next = false;
        let inspect_changed = self.inspect_dirty;
        self.inspect_dirty = false;
        let preset_selection_changed = self.preset_dirty;
        self.preset_dirty = false;

        let t = &self.latest_telemetry;
        let active_session_count_text = format!("{}", t.active_playable_sessions);
        let active_session_sub_text = if t.background_helper_processes == 0 {
            "0 background helpers".to_string()
        } else {
            format!("+ {} background helper(s)", t.background_helper_processes)
        };

        let roblox_ram_text = format_bytes_mib(t.roblox_total_working_set_bytes);
        let roblox_ram_sub_text = format!(
            "Private committed: {}",
            format_bytes_mib(t.roblox_total_private_bytes)
        );
        let roblox_cpu_text = format!("{:.1}%", t.roblox_total_cpu_percent);
        let roblox_gpu_sub_text = match t.roblox_total_gpu_percent {
            Some(g) => format!("GPU 3D/Compute: {g:.1}%"),
            None => "GPU: Unavailable".to_string(),
        };
        let manager_usage_text = format!(
            "{:.2}% CPU | {}",
            t.manager_cpu_percent,
            format_bytes_mib(t.manager_working_set_bytes)
        );
        let mode_tag = if self.registry.total_count() == 0 {
            "Idle"
        } else if self.ui_minimized {
            "Minimized"
        } else {
            "Active"
        };
        let manager_poll_sub_text = format!(
            "Poll: {} ms ({}) • Priv {}",
            t.sampling_interval_ms,
            mode_tag,
            format_bytes_mib(t.manager_private_bytes)
        );

        let playable_list = self.registry.query_sessions(&SessionQuery {
            kind_filter: SessionFilterKind::PlayableWindowsOnly,
            sort_by: SessionSortField::CustomOrder,
            ..Default::default()
        });
        let playable_sessions: Vec<SessionRowDto> = playable_list
            .iter()
            .map(|s| self.map_session_row(s))
            .collect();

        let filtered_list = self.registry.query_sessions(&self.session_query);
        let filtered_sessions: Vec<SessionRowDto> = filtered_list
            .iter()
            .map(|s| self.map_session_row(s))
            .collect();

        let inspected = self
            .inspected_key
            .as_ref()
            .and_then(|k| self.registry.get_session(k))
            .map(|s| InspectedSessionDto {
                key: s.session_key(),
                pid: s.identity.pid as i32,
                exe: s.identity.exe_path_normalized.clone(),
                alias: s.alias.clone(),
                group: s.group.clone(),
                notes: s.notes.clone(),
                priority_index: s
                    .latest_metrics
                    .as_ref()
                    .map(|m| m.priority.to_index())
                    .unwrap_or(2),
                eco_qos: s
                    .latest_metrics
                    .as_ref()
                    .map(|m| m.eco_qos_active)
                    .unwrap_or(false),
                always_on_top: s
                    .primary_window
                    .as_ref()
                    .map(|w| w.always_on_top)
                    .unwrap_or(false),
                auto_trim: s
                    .custom_memory_policy
                    .as_ref()
                    .map(|p| p.auto_trim_enabled)
                    .unwrap_or(false),
                threshold_mb_str: s
                    .custom_memory_policy
                    .as_ref()
                    .map(|p| p.threshold_mb.to_string())
                    .unwrap_or_else(|| self.config.global_memory_policy.threshold_mb.to_string()),
                policy_suspended: s.memory_policy_auto_suspended_reason.is_some(),
                suspended_reason: s
                    .memory_policy_auto_suspended_reason
                    .clone()
                    .unwrap_or_default(),
            });

        // SVG sparklines (300x100 viewbox)
        let agg_cpu_svg = build_svg_sparkline(&self.monitor.aggregate_cpu_history, Some(100.0));
        let agg_ram_svg = build_svg_sparkline(&self.monitor.aggregate_ram_mb_history, None);
        let system_ram_note = format!(
            "System RAM: {}% used ({} free of {})",
            t.system_memory_load_percent,
            format_bytes_gib(t.system_avail_phys_bytes),
            format_bytes_gib(t.system_total_phys_bytes)
        );

        let all_sessions_ordered: Vec<&ManagedSession> =
            self.registry.sessions_map().values().collect();
        let graph_session_names: Vec<String> = if all_sessions_ordered.is_empty() {
            vec!["No Active Roblox Sessions".to_string()]
        } else {
            all_sessions_ordered
                .iter()
                .map(|s| format!("{} (PID {})", s.display_label(), s.identity.pid))
                .collect()
        };
        let clamped_graph_idx = if all_sessions_ordered.is_empty() {
            0
        } else {
            self.selected_graph_idx.min(all_sessions_ordered.len() - 1)
        };
        let (sess_graph_title, sess_cpu_current, sess_cpu_svg, sess_ram_current, sess_ram_svg) =
            if let Some(gs) = all_sessions_ordered.get(clamped_graph_idx) {
                let cpu_cur = gs
                    .latest_metrics
                    .as_ref()
                    .map(|m| format!("{:.1}%", m.cpu_percent))
                    .unwrap_or_else(|| "0.0%".to_string());
                let ram_cur = gs
                    .latest_metrics
                    .as_ref()
                    .map(|m| format_bytes_mib(m.working_set_bytes))
                    .unwrap_or_else(|| "0.0 MiB".to_string());
                (
                    format!("{} (PID {})", gs.display_label(), gs.identity.pid),
                    cpu_cur,
                    build_svg_sparkline(&gs.cpu_history, Some(100.0)),
                    ram_cur,
                    build_svg_sparkline(&gs.working_set_mb_history, None),
                )
            } else {
                (
                    "No Active Session".to_string(),
                    "0.0%".to_string(),
                    "M 0 96 L 300 96".to_string(),
                    "0.0 MiB".to_string(),
                    "M 0 96 L 300 96".to_string(),
                )
            };

        let official_fps_cap_text = match self.cached_gfx.configured_framerate_cap {
            Some(cap) if cap > 0 => format!("Official FramerateCap: {cap} FPS"),
            _ => "Official FramerateCap: Client Default (In-Game Menu)".to_string(),
        };
        let official_quality_text = match self.cached_gfx.saved_quality_level {
            Some(0) => "Graphics Quality: Automatic".to_string(),
            Some(q) => format!("Graphics Quality Level: {q}/10"),
            None => "Graphics Quality: Default".to_string(),
        };
        let official_fastflags_text = format!(
            "Allowlisted FastFlags Detected: {}",
            self.cached_gfx.allowlisted_fast_flags_count
        );

        let trim_history: Vec<TrimRecordDto> = self
            .memory_opt
            .history()
            .iter()
            .rev()
            .take(25)
            .map(|o| TrimRecordDto {
                timestamp: o
                    .timestamp_utc
                    .with_timezone(&Local)
                    .format("%H:%M:%S")
                    .to_string(),
                alias: o.alias.clone(),
                pid: o.pid as i32,
                mode: if o.automatic {
                    "Auto".to_string()
                } else {
                    "Manual".to_string()
                },
                before_mb: format_bytes_mib(o.before_working_set_bytes),
                after_mb: format_bytes_mib(o.after_working_set_bytes),
                reclaimed_mb: format!(
                    "{:+.1} MiB",
                    o.reclaimed_working_set_bytes() as f64 / (1024.0 * 1024.0)
                ),
                private_mb: format_bytes_mib(o.private_bytes_snapshot),
            })
            .collect();

        // Monitor & Layout Preview DTOs
        let monitor_labels: Vec<String> = if self.cached_monitors.is_empty() {
            vec!["Primary Display (Default)".to_string()]
        } else {
            self.cached_monitors
                .iter()
                .map(|m| m.friendly_name.clone())
                .collect()
        };
        let selected_monitor_index = self
            .config
            .active_layout
            .target_monitor_device
            .as_ref()
            .and_then(|dev| {
                self.cached_monitors
                    .iter()
                    .position(|m| &m.device_id == dev)
            })
            .unwrap_or(0) as i32;

        let preview_report = self
            .layout_engine
            .preview_placements(
                self.registry.sessions_map(),
                &self.config.active_layout,
                false,
            )
            .ok();

        let (selected_monitor_details, preview_slots) = if let Some(rep) = preview_report {
            let m = &rep.monitor_used;
            let details = format!(
                "Device {} • Work Area {}x{} (Origin {},{}) • DPI {} ({}%)",
                m.device_id,
                m.work_area.width(),
                m.work_area.height(),
                m.work_area.left,
                m.work_area.top,
                m.dpi_x,
                m.scale_percent()
            );
            let ww = m.work_area.width().max(1) as f32;
            let wh = m.work_area.height().max(1) as f32;
            let slots = rep
                .placements
                .into_iter()
                .map(|p| {
                    let nx = ((p.target_rect.left - m.work_area.left) as f32 / ww).clamp(0.0, 1.0);
                    let ny = ((p.target_rect.top - m.work_area.top) as f32 / wh).clamp(0.0, 1.0);
                    let nw = (p.target_rect.width() as f32 / ww).clamp(0.05, 1.0);
                    let nh = (p.target_rect.height() as f32 / wh).clamp(0.05, 1.0);
                    LayoutSlotPreviewDto {
                        slot_index: p.slot_index as i32,
                        session_key: p.session_key,
                        label: p.alias,
                        coords_text: format!(
                            "{}x{} @ ({},{})",
                            p.target_rect.width(),
                            p.target_rect.height(),
                            p.target_rect.left,
                            p.target_rect.top
                        ),
                        norm_x: nx,
                        norm_y: ny,
                        norm_w: nw,
                        norm_h: nh,
                    }
                })
                .collect();
            (details, slots)
        } else {
            ("Work Area Ready".to_string(), Vec::new())
        };

        let saved_layout_names: Vec<String> = self.config.saved_layouts.keys().cloned().collect();

        // Presets DTOs
        let presets: Vec<PresetItemDto> = self
            .config
            .presets
            .iter()
            .map(|p| PresetItemDto {
                id: p.id.clone(),
                name: p.name.clone(),
                description: p.description.clone(),
                group_name: p.default_group.clone(),
                aliases_csv: p.session_aliases.join(", "),
                game_link: p.game_link.clone(),
                layout_summary: format!(
                    "{} (gap {}px, margin {}px)",
                    p.layout.mode.label(),
                    p.layout.gap_px,
                    p.layout.margin_px
                ),
                policy_summary: format!(
                    "CPU {} • AutoTrim {}",
                    if p.global_cpu_policy.enabled {
                        "On"
                    } else {
                        "Default"
                    },
                    if p.global_memory_policy.auto_trim_enabled {
                        format!(">{} MiB", p.global_memory_policy.threshold_mb)
                    } else {
                        "Manual".to_string()
                    }
                ),
                is_active: self.config.active_preset_id.as_deref() == Some(p.id.as_str()),
            })
            .collect();

        let selected_preset_editor = presets
            .iter()
            .find(|p| p.id == self.selected_preset_id)
            .cloned()
            .or_else(|| presets.first().cloned());

        // Logs DTOs
        let all_logs = self.logger.snapshot();
        let recent_logs: Vec<LogEntryDto> = all_logs.iter().take(15).map(map_log_dto).collect();
        let needle = self.log_search.trim().to_ascii_lowercase();
        let filtered_logs: Vec<LogEntryDto> = all_logs
            .iter()
            .filter(|e| match self.log_severity_idx {
                1 => e.severity == LogSeverity::Info,
                2 => e.severity == LogSeverity::Success,
                3 => e.severity == LogSeverity::Warning,
                4 => e.severity == LogSeverity::Error,
                _ => true,
            })
            .filter(|e| {
                if needle.is_empty() {
                    true
                } else {
                    e.message.to_ascii_lowercase().contains(&needle)
                        || e.category.to_ascii_lowercase().contains(&needle)
                }
            })
            .map(map_log_dto)
            .collect();

        let hw = self.backend.query_system_info();
        let privilege_mode_display = if hw.running_as_standard_user {
            "Standard Windows User (Least Privilege)".to_string()
        } else {
            "Elevated Administrator (Standard User Recommended)".to_string()
        };

        let roblox_install_display = match (
            self.cached_install.desktop_player_installed,
            self.cached_install.store_player_installed,
        ) {
            (true, true) => "Desktop Player + Microsoft Store Client Detected".to_string(),
            (true, false) => "Official Desktop Roblox Player Detected".to_string(),
            (false, true) => "Microsoft Store Roblox Client Detected".to_string(),
            (false, false) => "Not Detected in Standard %LOCALAPPDATA% Paths".to_string(),
        };

        let hardware_summary = format!(
            "{} • {} Logical Processors • {} Total RAM",
            hw.os_version_label,
            hw.logical_processors,
            format_bytes_gib(hw.total_physical_memory_bytes)
        );

        UiSnapshot {
            sync_form_fields,
            dark_mode: self.config.theme.is_dark(),
            banner_message: self.banner_message.clone(),
            banner_tone: self.banner_tone,
            pending_terminate_confirm: self.pending_terminate_confirm.clone(),
            active_session_count_text,
            active_session_sub_text,
            roblox_ram_text,
            roblox_ram_sub_text,
            roblox_cpu_text,
            roblox_gpu_sub_text,
            manager_usage_text,
            manager_poll_sub_text,
            playable_sessions,
            filtered_sessions,
            inspected,
            inspect_changed,
            agg_cpu_svg,
            agg_ram_svg,
            system_ram_note,
            graph_session_names,
            selected_graph_session_index: clamped_graph_idx as i32,
            sess_graph_title,
            sess_cpu_current,
            sess_cpu_svg,
            sess_ram_current,
            sess_ram_svg,
            cpu_policy: self.config.global_cpu_policy.clone(),
            ram_policy: self.config.global_memory_policy.clone(),
            official_fps_cap_text,
            official_quality_text,
            official_fastflags_text,
            official_gfx_guidance: self.cached_gfx.guidance_note.clone(),
            trim_history,
            monitor_labels,
            selected_monitor_index,
            selected_monitor_details,
            active_layout: self.config.active_layout.clone(),
            preview_slots,
            saved_layout_names,
            presets,
            selected_preset_editor,
            preset_selection_changed,
            exports_dir_hint: self.exports_dir().display().to_string(),
            recent_logs,
            filtered_logs,
            log_file_path_text: self
                .logger
                .log_file_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "In-memory only".to_string()),
            config: self.config.clone(),
            config_path_display: self.store.path().display().to_string(),
            privilege_mode_display,
            is_standard_user: hw.running_as_standard_user,
            roblox_install_display,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            hardware_summary,
        }
    }

    fn map_session_row(&self, s: &ManagedSession) -> SessionRowDto {
        let m = s.latest_metrics.as_ref();
        let status_tone = match s.state {
            SessionLifecycleState::ActiveFocused => 1,
            SessionLifecycleState::RunningVisible => 4,
            SessionLifecycleState::Minimized => 2,
            SessionLifecycleState::NotResponding => 3,
            SessionLifecycleState::Background | SessionLifecycleState::StaleOrExited => 0,
        };

        let cpu_text = m
            .map(|x| format!("{:.1}%", x.cpu_percent))
            .unwrap_or_else(|| "0.0%".to_string());
        let working_set_text = m
            .map(|x| format_bytes_mib(x.working_set_bytes))
            .unwrap_or_else(|| "0.0 MiB".to_string());
        let private_bytes_text = m
            .map(|x| format_bytes_mib(x.private_bytes))
            .unwrap_or_else(|| "0.0 MiB".to_string());
        let gpu_text = match m.and_then(|x| x.gpu_percent) {
            Some(g) => format!("{g:.1}%"),
            None => "Unavailable".to_string(),
        };
        let uptime_secs = m.map(|x| x.uptime_secs).unwrap_or(0);
        let uptime_text = format_duration_hms(uptime_secs);
        let priority_text = m
            .map(|x| x.priority.label().to_string())
            .unwrap_or_else(|| "Normal".to_string());
        let priority_index = m.map(|x| x.priority.to_index()).unwrap_or(2);
        let window_vis_text = match s.primary_window.as_ref() {
            Some(w) if w.minimized => "Minimized".to_string(),
            Some(w) if w.visible => "Visible".to_string(),
            _ => "Hidden".to_string(),
        };
        let responsive_text = if m.map(|x| x.responsive).unwrap_or(true) {
            "Responsive".to_string()
        } else {
            "Not Responding".to_string()
        };

        let policy_text = CpuResourceManager::policy_summary_label(
            s,
            &self.config.global_cpu_policy,
            &self.config.global_memory_policy,
        );

        SessionRowDto {
            session_key: s.session_key(),
            pid: s.identity.pid as i32,
            alias: s.display_label(),
            group: s.group.clone(),
            notes: s.notes.clone(),
            exe_type: s.executable_kind.display_name().to_string(),
            classification: s.classification.as_str().to_string(),
            status_label: s.state.label().to_string(),
            status_tone,
            cpu_text,
            working_set_text,
            private_bytes_text,
            gpu_text,
            uptime_text,
            priority_text,
            priority_index,
            window_vis_text,
            responsive_text,
            policy_text,
            selected: s.selected,
            is_playable: s.classification == SessionClassification::PlayableWindow,
            always_on_top: s
                .primary_window
                .as_ref()
                .map(|w| w.always_on_top)
                .unwrap_or(false),
            eco_qos: m.map(|x| x.eco_qos_active).unwrap_or(false),
            auto_trim_override: s
                .custom_memory_policy
                .as_ref()
                .map(|p| p.auto_trim_enabled)
                .unwrap_or(false),
            custom_threshold_mb: s
                .custom_memory_policy
                .as_ref()
                .map(|p| p.threshold_mb as i32)
                .unwrap_or(self.config.global_memory_policy.threshold_mb as i32),
            policy_suspended: s.memory_policy_auto_suspended_reason.is_some(),
            suspended_reason: s
                .memory_policy_auto_suspended_reason
                .clone()
                .unwrap_or_default(),
            order_slot: s.order_index as i32,
        }
    }

    fn active_preset_defaults(&self) -> (Vec<String>, String) {
        if let Some(ref active_id) = self.config.active_preset_id {
            if let Some(p) = self.config.presets.iter().find(|x| &x.id == active_id) {
                return (p.session_aliases.clone(), p.default_group.clone());
            }
        }
        (Vec::new(), "Main".to_string())
    }

    fn exports_dir(&self) -> PathBuf {
        self.store
            .path()
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("exports")
    }

    fn resolve_export_import_path(&self, user_input: &str, fallback_name: &str) -> PathBuf {
        let trimmed = user_input.trim();
        let candidate = if trimmed.is_empty() {
            fallback_name
        } else {
            trimmed
        };
        let path = PathBuf::from(candidate);
        if path.is_absolute() || candidate.contains('\\') || candidate.contains('/') {
            path
        } else {
            self.exports_dir().join(path)
        }
    }

    fn set_banner(&mut self, msg: String, tone: i32) {
        self.banner_message = msg;
        self.banner_tone = tone;
    }
}

fn map_log_dto(e: &ActivityLogEntry) -> LogEntryDto {
    let tone = match e.severity {
        LogSeverity::Info => 4,
        LogSeverity::Success => 1,
        LogSeverity::Warning => 2,
        LogSeverity::Error => 3,
    };
    LogEntryDto {
        timestamp: e.timestamp_local_str.clone(),
        severity: e.severity.label().to_string(),
        severity_tone: tone,
        category: e.category.clone(),
        message: e.message.clone(),
    }
}

pub fn compute_affinity_preset_mask(system_mask: u64, preset_kind: i32) -> u64 {
    let sys = if system_mask == 0 { 0xFF } else { system_mask };
    match preset_kind {
        // Even logical processors (often physical cores on SMT systems: bits 0, 2, 4, ...)
        1 => {
            let even = sys & 0x5555_5555_5555_5555;
            if even != 0 {
                even
            } else {
                sys
            }
        }
        // First half of available logical processors
        2 => {
            let total_bits = sys.count_ones().max(1);
            let keep = (total_bits / 2).max(1);
            let mut mask = 0u64;
            let mut kept = 0;
            for bit in 0..64 {
                if (sys & (1u64 << bit)) != 0 {
                    mask |= 1u64 << bit;
                    kept += 1;
                    if kept >= keep {
                        break;
                    }
                }
            }
            if mask != 0 {
                mask
            } else {
                sys
            }
        }
        _ => sys,
    }
}

/// Generates SVG polyline `M x y L x y ...` commands scaled cleanly into a `300 x 100` viewbox.
pub fn build_svg_sparkline(points: &VecDeque<f32>, fixed_max: Option<f32>) -> String {
    if points.is_empty() {
        return "M 0 96 L 300 96".to_string();
    }
    let max_val = fixed_max.unwrap_or_else(|| {
        points
            .iter()
            .copied()
            .fold(10.0f32, |acc, v| if v > acc { v } else { acc })
            * 1.15
    });
    let denom = max_val.max(1.0);

    if points.len() == 1 {
        let y = (96.0 - (points[0].clamp(0.0, denom) / denom) * 88.0).clamp(4.0, 96.0);
        return format!("M 0 {y:.1} L 300 {y:.1}");
    }

    let step_x = 300.0 / ((points.len() - 1) as f32);
    let mut out = String::with_capacity(points.len() * 14);
    for (idx, &val) in points.iter().enumerate() {
        let x = idx as f32 * step_x;
        let y = (96.0 - (val.clamp(0.0, denom) / denom) * 88.0).clamp(4.0, 96.0);
        if idx == 0 {
            out.push_str(&format!("M {x:.1} {y:.1}"));
        } else {
            out.push_str(&format!(" L {x:.1} {y:.1}"));
        }
    }
    out
}

pub fn format_bytes_mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
}

pub fn format_bytes_gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

pub fn format_duration_hms(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}
