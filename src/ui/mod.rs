use std::rc::Rc;
use std::sync::Arc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tokio::sync::mpsc;

use crate::app::{AppCoordinator, SessionRowDto, UiCommand, UiSnapshot};
use crate::config::ConfigStore;
use crate::logging::ActivityLogger;
use crate::platform::PlatformBackend;

slint::include_modules!();

/// Launches the Slint desktop GUI and spawns the non-blocking Tokio background coordinator.
pub fn run_desktop_app(
    backend: Arc<dyn PlatformBackend>,
    store: ConfigStore,
    logger: ActivityLogger,
) -> Result<(), String> {
    let ui = MainWindow::new().map_err(|e| format!("Failed to create Slint MainWindow: {e}"))?;
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<UiCommand>();

    // Synchronously build initial coordinator state once before showing window so first frame has zero flicker
    let mut coordinator = AppCoordinator::new(backend, store, logger);
    let initial_snapshot = coordinator.build_ui_snapshot();
    apply_snapshot_to_window(&ui, initial_snapshot);

    wire_ui_callbacks(&ui, cmd_tx.clone());

    let ui_weak = ui.as_weak();

    // Spawn dedicated background Tokio runtime thread so all Win32 process/window discovery,
    // PDH GPU counters, working-set trims, and atomic JSON writes NEVER touch the UI thread!
    std::thread::Builder::new()
        .name("rsm-tokio-coordinator".to_string())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .expect("Failed to initialize Tokio runtime");

            rt.block_on(async move {
                loop {
                    let delay = coordinator.next_poll_interval();
                    tokio::select! {
                        maybe_cmd = cmd_rx.recv() => {
                            let Some(first_cmd) = maybe_cmd else {
                                break;
                            };
                            coordinator.handle_command(first_cmd);
                            // Coalesce any burst of queued UI commands before pushing snapshot
                            while let Ok(extra_cmd) = cmd_rx.try_recv() {
                                coordinator.handle_command(extra_cmd);
                            }
                        }
                        _ = tokio::time::sleep(delay) => {
                            coordinator.tick_background();
                        }
                    }

                    let snap = coordinator.build_ui_snapshot();
                    let weak_copy = ui_weak.clone();
                    let post_res = slint::invoke_from_event_loop(move || {
                        if let Some(win) = weak_copy.upgrade() {
                            apply_snapshot_to_window(&win, snap);
                        }
                    });
                    if post_res.is_err() {
                        break;
                    }
                }
            });
        })
        .map_err(|e| format!("Failed to spawn background coordinator thread: {e}"))?;

    ui.run()
        .map_err(|e| format!("Slint UI event loop terminated with error: {e}"))
}

fn wire_ui_callbacks(ui: &MainWindow, tx: mpsc::UnboundedSender<UiCommand>) {
    {
        let tx = tx.clone();
        ui.on_toggle_theme(move || {
            let _ = tx.send(UiCommand::ToggleTheme);
        });
    }
    {
        let tx = tx.clone();
        ui.on_refresh_now(move || {
            let _ = tx.send(UiCommand::RefreshNow);
        });
    }
    {
        let tx = tx.clone();
        ui.on_dismiss_banner(move || {
            let _ = tx.send(UiCommand::DismissBanner);
        });
    }
    {
        let tx = tx.clone();
        ui.on_launch_official_roblox(move |link| {
            let _ = tx.send(UiCommand::LaunchOfficialRoblox(link.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_tile_all_windows(move || {
            let _ = tx.send(UiCommand::TileAllWindows);
        });
    }
    {
        let tx = tx.clone();
        ui.on_tile_selected_windows(move || {
            let _ = tx.send(UiCommand::TileSelectedWindows);
        });
    }
    {
        let tx = tx.clone();
        ui.on_trim_all_sessions(move || {
            let _ = tx.send(UiCommand::TrimAllSessions);
        });
    }
    {
        let tx = tx.clone();
        ui.on_focus_session(move |k| {
            let _ = tx.send(UiCommand::FocusSession(k.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_trim_session(move |k| {
            let _ = tx.send(UiCommand::TrimSession(k.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_minimize_toggle_session(move |k| {
            let _ = tx.send(UiCommand::MinimizeToggleSession(k.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_inspect_session(move |k| {
            let _ = tx.send(UiCommand::InspectSession(k.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_session_filter_changed(move |q, f, s| {
            let _ = tx.send(UiCommand::UpdateSessionFilter {
                search: q.to_string(),
                filter_idx: f,
                sort_idx: s,
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_toggle_select_session(move |k| {
            let _ = tx.send(UiCommand::ToggleSelectSession(k.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_select_all_playable(move |sel| {
            let _ = tx.send(UiCommand::SelectAllPlayable(sel));
        });
    }
    {
        let tx = tx.clone();
        ui.on_batch_trim_selected(move || {
            let _ = tx.send(UiCommand::BatchTrimSelected);
        });
    }
    {
        let tx = tx.clone();
        ui.on_batch_minimize_selected(move |m| {
            let _ = tx.send(UiCommand::BatchMinimizeSelected(m));
        });
    }
    {
        let tx = tx.clone();
        ui.on_batch_restore_cpu_selected(move || {
            let _ = tx.send(UiCommand::BatchRestoreCpuSelected);
        });
    }
    {
        let tx = tx.clone();
        ui.on_batch_close_selected(move || {
            let _ = tx.send(UiCommand::BatchCloseSelected);
        });
    }
    {
        let tx = tx.clone();
        ui.on_save_session_metadata(move |k, a, g, n| {
            let _ = tx.send(UiCommand::SaveSessionMetadata {
                key: k.to_string(),
                alias: a.to_string(),
                group: g.to_string(),
                notes: n.to_string(),
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_move_session_slot(move |k, up| {
            let _ = tx.send(UiCommand::MoveSessionSlot {
                key: k.to_string(),
                move_up: up,
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_restore_window_title(move |k| {
            let _ = tx.send(UiCommand::RestoreWindowTitle(k.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_apply_session_priority(move |k, idx| {
            let _ = tx.send(UiCommand::ApplySessionPriority {
                key: k.to_string(),
                priority_idx: idx,
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_apply_session_affinity_preset(move |k, p| {
            let _ = tx.send(UiCommand::ApplySessionAffinityPreset {
                key: k.to_string(),
                preset_kind: p,
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_toggle_session_eco_qos(move |k, en| {
            let _ = tx.send(UiCommand::ToggleSessionEcoQos {
                key: k.to_string(),
                enabled: en,
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_toggle_session_topmost(move |k, top| {
            let _ = tx.send(UiCommand::ToggleSessionTopmost {
                key: k.to_string(),
                always_on_top: top,
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_restore_session_cpu(move |k| {
            let _ = tx.send(UiCommand::RestoreSessionCpu(k.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_save_session_ram_override(move |k, en, mb| {
            let _ = tx.send(UiCommand::SaveSessionRamOverride {
                key: k.to_string(),
                enabled: en,
                threshold_mb_str: mb.to_string(),
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_resume_suspended_ram_policy(move |k| {
            let _ = tx.send(UiCommand::ResumeSuspendedRamPolicy(k.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_graceful_close_session(move |k| {
            let _ = tx.send(UiCommand::GracefulCloseSession(k.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_request_force_terminate(move |k| {
            let _ = tx.send(UiCommand::RequestForceTerminate(k.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_confirm_force_terminate(move |k| {
            let _ = tx.send(UiCommand::ConfirmForceTerminate(k.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_select_graph_session(move |idx| {
            let _ = tx.send(UiCommand::SelectGraphSession(idx));
        });
    }
    {
        let tx = tx.clone();
        ui.on_save_global_cpu_policy(move |en, ad, fg, bg, eco| {
            let _ = tx.send(UiCommand::SaveGlobalCpuPolicy {
                enabled: en,
                adaptive: ad,
                fg_idx: fg,
                bg_idx: bg,
                bg_eco_qos: eco,
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_restore_all_cpu_baselines(move || {
            let _ = tx.send(UiCommand::RestoreAllCpuBaselines);
        });
    }
    {
        let tx = tx.clone();
        ui.on_save_global_ram_policy(move |en, th, re, cd, sfg| {
            let _ = tx.send(UiCommand::SaveGlobalRamPolicy {
                enabled: en,
                threshold_str: th.to_string(),
                rearm_str: re.to_string(),
                cooldown_str: cd.to_string(),
                suspend_fg: sfg,
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_open_official_roblox_settings_folder(move || {
            let _ = tx.send(UiCommand::OpenOfficialRobloxSettingsFolder);
        });
    }
    {
        let tx = tx.clone();
        ui.on_layout_config_edited(move |m, mode, r, c, g, mar, fw, fh, top, ren| {
            let _ = tx.send(UiCommand::EditLayoutConfig {
                monitor_idx: m,
                mode_idx: mode,
                rows_str: r.to_string(),
                cols_str: c.to_string(),
                gap_str: g.to_string(),
                margin_str: mar.to_string(),
                fixed_w_str: fw.to_string(),
                fixed_h_str: fh.to_string(),
                always_on_top: top,
                rename_alias: ren,
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_refresh_monitors(move || {
            let _ = tx.send(UiCommand::RefreshMonitors);
        });
    }
    {
        let tx = tx.clone();
        ui.on_capture_fixed_positions(move || {
            let _ = tx.send(UiCommand::CaptureFixedPositions);
        });
    }
    {
        let tx = tx.clone();
        ui.on_restore_original_positions(move || {
            let _ = tx.send(UiCommand::RestoreOriginalPositions);
        });
    }
    {
        let tx = tx.clone();
        ui.on_swap_or_move_slot(move |from, to| {
            let _ = tx.send(UiCommand::SwapOrMoveSlot {
                from_slot: from,
                to_slot: to,
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_save_named_layout(move |name| {
            let _ = tx.send(UiCommand::SaveNamedLayout(name.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_load_named_layout(move |idx| {
            let _ = tx.send(UiCommand::LoadNamedLayout(idx));
        });
    }
    {
        let tx = tx.clone();
        ui.on_delete_named_layout(move |idx| {
            let _ = tx.send(UiCommand::DeleteNamedLayout(idx));
        });
    }
    {
        let tx = tx.clone();
        ui.on_select_preset(move |id| {
            let _ = tx.send(UiCommand::SelectPreset(id.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_apply_preset(move |id| {
            let _ = tx.send(UiCommand::ApplyPreset(id.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_create_preset(move |n, d, g, a, l| {
            let _ = tx.send(UiCommand::CreatePreset {
                name: n.to_string(),
                desc: d.to_string(),
                group: g.to_string(),
                aliases_csv: a.to_string(),
                game_link: l.to_string(),
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_update_preset(move |id, n, d, g, a, l| {
            let _ = tx.send(UiCommand::UpdatePreset {
                id: id.to_string(),
                name: n.to_string(),
                desc: d.to_string(),
                group: g.to_string(),
                aliases_csv: a.to_string(),
                game_link: l.to_string(),
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_duplicate_preset(move |id| {
            let _ = tx.send(UiCommand::DuplicatePreset(id.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_delete_preset(move |id| {
            let _ = tx.send(UiCommand::DeletePreset(id.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_restore_default_presets(move || {
            let _ = tx.send(UiCommand::RestoreDefaultPresets);
        });
    }
    {
        let tx = tx.clone();
        ui.on_export_preset(move |id, path| {
            let _ = tx.send(UiCommand::ExportPreset {
                id: id.to_string(),
                file_input: path.to_string(),
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_import_preset(move |path| {
            let _ = tx.send(UiCommand::ImportPreset(path.to_string()));
        });
    }
    {
        let tx = tx.clone();
        ui.on_open_exports_folder(move || {
            let _ = tx.send(UiCommand::OpenExportsFolder);
        });
    }
    {
        let tx = tx.clone();
        ui.on_filter_logs(move |q, s| {
            let _ = tx.send(UiCommand::FilterLogs {
                search: q.to_string(),
                severity_idx: s,
            });
        });
    }
    {
        let tx = tx.clone();
        ui.on_clear_logs_view(move || {
            let _ = tx.send(UiCommand::ClearLogsView);
        });
    }
    {
        let tx = tx.clone();
        ui.on_open_logs_folder(move || {
            let _ = tx.send(UiCommand::OpenLogsFolder);
        });
    }
    {
        let tx = tx.clone();
        ui.on_save_settings(move |dark, act, min, idle, gpu, hist, conf, ren, link| {
            let _ = tx.send(UiCommand::SaveSettings {
                dark_mode: dark,
                active_ms_str: act.to_string(),
                minimized_ms_str: min.to_string(),
                idle_ms_str: idle.to_string(),
                enable_gpu: gpu,
                history_pts_str: hist.to_string(),
                confirm_terminate: conf,
                rename_alias: ren,
                default_link: link.to_string(),
            });
        });
    }
    {
        let tx = tx;
        ui.on_open_config_folder(move || {
            let _ = tx.send(UiCommand::OpenConfigFolder);
        });
    }
}

fn apply_snapshot_to_window(ui: &MainWindow, snap: UiSnapshot) {
    // Track window minimized state and notify worker on transitions for adaptive background cadence
    ui.global::<Theme>().set_dark_mode(snap.dark_mode);
    ui.set_banner_message(snap.banner_message.into());
    ui.set_banner_tone(snap.banner_tone);

    if let Some((target_key, target_lbl)) = snap.pending_terminate_confirm {
        ui.set_terminate_target_key(target_key.into());
        ui.set_terminate_target_label(target_lbl.into());
        ui.set_show_terminate_confirm(true);
    }

    ui.set_active_session_count_text(snap.active_session_count_text.into());
    ui.set_active_session_sub_text(snap.active_session_sub_text.into());
    ui.set_roblox_ram_text(snap.roblox_ram_text.into());
    ui.set_roblox_ram_sub_text(snap.roblox_ram_sub_text.into());
    ui.set_roblox_cpu_text(snap.roblox_cpu_text.into());
    ui.set_roblox_gpu_sub_text(snap.roblox_gpu_sub_text.into());
    ui.set_manager_usage_text(snap.manager_usage_text.into());
    ui.set_manager_poll_sub_text(snap.manager_poll_sub_text.into());

    let playable_model: Vec<SessionRowUi> = snap
        .playable_sessions
        .iter()
        .map(to_slint_session_row)
        .collect();
    ui.set_playable_sessions(ModelRc::from(Rc::new(VecModel::from(playable_model))));

    let filtered_model: Vec<SessionRowUi> = snap
        .filtered_sessions
        .iter()
        .map(to_slint_session_row)
        .collect();
    ui.set_filtered_sessions(ModelRc::from(Rc::new(VecModel::from(filtered_model))));

    if let Some(ins) = snap.inspected {
        ui.set_has_inspected_session(true);
        ui.set_inspected_session_key(ins.key.into());
        ui.set_inspected_session_pid(ins.pid);
        ui.set_inspected_session_exe(ins.exe.into());
        ui.set_inspected_policy_suspended(ins.policy_suspended);
        ui.set_inspected_suspended_reason(ins.suspended_reason.into());
        if snap.inspect_changed {
            ui.set_edit_session_alias(ins.alias.into());
            ui.set_edit_session_group(ins.group.into());
            ui.set_edit_session_notes(ins.notes.into());
            ui.set_edit_session_priority_index(ins.priority_index);
            ui.set_edit_session_eco_qos(ins.eco_qos);
            ui.set_edit_session_topmost(ins.always_on_top);
            ui.set_edit_session_auto_trim(ins.auto_trim);
            ui.set_edit_session_threshold_mb(ins.threshold_mb_str.into());
        }
    } else {
        ui.set_has_inspected_session(false);
        ui.set_inspected_session_key(SharedString::default());
    }

    // Performance graphs & trim outcomes
    ui.set_agg_cpu_svg(snap.agg_cpu_svg.into());
    ui.set_agg_ram_svg(snap.agg_ram_svg.into());
    ui.set_system_ram_note(snap.system_ram_note.into());
    let graph_names: Vec<SharedString> = snap
        .graph_session_names
        .into_iter()
        .map(SharedString::from)
        .collect();
    ui.set_graph_session_names(ModelRc::from(Rc::new(VecModel::from(graph_names))));
    ui.set_selected_graph_session_index(snap.selected_graph_session_index);
    ui.set_sess_graph_title(snap.sess_graph_title.into());
    ui.set_sess_cpu_current(snap.sess_cpu_current.into());
    ui.set_sess_cpu_svg(snap.sess_cpu_svg.into());
    ui.set_sess_ram_current(snap.sess_ram_current.into());
    ui.set_sess_ram_svg(snap.sess_ram_svg.into());

    ui.set_official_fps_cap_text(snap.official_fps_cap_text.into());
    ui.set_official_quality_text(snap.official_quality_text.into());
    ui.set_official_fastflags_text(snap.official_fastflags_text.into());
    ui.set_official_gfx_guidance(snap.official_gfx_guidance.into());

    let trims_ui: Vec<TrimRecordUi> = snap
        .trim_history
        .into_iter()
        .map(|t| TrimRecordUi {
            timestamp: t.timestamp.into(),
            alias: t.alias.into(),
            pid: t.pid,
            mode: t.mode.into(),
            before_mb: t.before_mb.into(),
            after_mb: t.after_mb.into(),
            reclaimed_mb: t.reclaimed_mb.into(),
            private_mb: t.private_mb.into(),
        })
        .collect();
    ui.set_trim_history(ModelRc::from(Rc::new(VecModel::from(trims_ui))));

    // Window Layouts
    let mon_labels: Vec<SharedString> = snap
        .monitor_labels
        .into_iter()
        .map(SharedString::from)
        .collect();
    ui.set_monitor_labels(ModelRc::from(Rc::new(VecModel::from(mon_labels))));
    ui.set_selected_monitor_details(snap.selected_monitor_details.into());

    let slots_ui: Vec<LayoutSlotPreviewUi> = snap
        .preview_slots
        .into_iter()
        .map(|p| LayoutSlotPreviewUi {
            slot_index: p.slot_index,
            session_key: p.session_key.into(),
            label: p.label.into(),
            coords_text: p.coords_text.into(),
            norm_x: p.norm_x,
            norm_y: p.norm_y,
            norm_w: p.norm_w,
            norm_h: p.norm_h,
        })
        .collect();
    ui.set_preview_slots(ModelRc::from(Rc::new(VecModel::from(slots_ui))));

    let saved_names: Vec<SharedString> = snap
        .saved_layout_names
        .into_iter()
        .map(SharedString::from)
        .collect();
    ui.set_saved_layout_names(ModelRc::from(Rc::new(VecModel::from(saved_names))));

    // Presets
    let presets_ui: Vec<PresetItemUi> = snap
        .presets
        .into_iter()
        .map(|p| PresetItemUi {
            id: p.id.into(),
            name: p.name.into(),
            description: p.description.into(),
            group_name: p.group_name.into(),
            aliases_csv: p.aliases_csv.into(),
            game_link: p.game_link.into(),
            layout_summary: p.layout_summary.into(),
            policy_summary: p.policy_summary.into(),
            is_active: p.is_active,
        })
        .collect();
    ui.set_presets(ModelRc::from(Rc::new(VecModel::from(presets_ui))));
    ui.set_exports_dir_hint(snap.exports_dir_hint.into());

    if let Some(ed) = snap.selected_preset_editor {
        ui.set_selected_preset_id(ed.id.into());
        if snap.preset_selection_changed {
            ui.set_edit_preset_name(ed.name.into());
            ui.set_edit_preset_desc(ed.description.into());
            ui.set_edit_preset_group(ed.group_name.into());
            ui.set_edit_preset_aliases_csv(ed.aliases_csv.into());
            ui.set_edit_preset_game_link(ed.game_link.into());
        }
    }

    // Logs
    let recent_ui: Vec<LogEntryUi> = snap
        .recent_logs
        .into_iter()
        .map(|l| LogEntryUi {
            timestamp: l.timestamp.into(),
            severity: l.severity.into(),
            severity_tone: l.severity_tone,
            category: l.category.into(),
            message: l.message.into(),
        })
        .collect();
    ui.set_recent_logs(ModelRc::from(Rc::new(VecModel::from(recent_ui))));

    let filtered_logs_ui: Vec<LogEntryUi> = snap
        .filtered_logs
        .into_iter()
        .map(|l| LogEntryUi {
            timestamp: l.timestamp.into(),
            severity: l.severity.into(),
            severity_tone: l.severity_tone,
            category: l.category.into(),
            message: l.message.into(),
        })
        .collect();
    ui.set_filtered_logs(ModelRc::from(Rc::new(VecModel::from(filtered_logs_ui))));
    ui.set_log_file_path_text(snap.log_file_path_text.into());

    // Sync editable form fields only on startup or explicit save/load so user typing is never overwritten mid-keystroke!
    if snap.sync_form_fields {
        ui.set_selected_monitor_index(snap.selected_monitor_index);
        ui.set_layout_mode_index(snap.active_layout.mode.to_index());
        ui.set_custom_rows_text(snap.active_layout.custom_rows.to_string().into());
        ui.set_custom_cols_text(snap.active_layout.custom_cols.to_string().into());
        ui.set_gap_px_text(snap.active_layout.gap_px.to_string().into());
        ui.set_margin_px_text(snap.active_layout.margin_px.to_string().into());
        ui.set_fixed_width_text(snap.active_layout.fixed_width.to_string().into());
        ui.set_fixed_height_text(snap.active_layout.fixed_height.to_string().into());
        ui.set_layout_always_on_top(snap.active_layout.apply_always_on_top);
        ui.set_rename_windows_alias(snap.active_layout.rename_windows_to_alias);

        ui.set_cpu_policy_enabled(snap.cpu_policy.enabled);
        ui.set_cpu_adaptive_fg_bg(snap.cpu_policy.adaptive_foreground_background);
        ui.set_cpu_fg_priority_index(snap.cpu_policy.foreground_priority.to_index());
        ui.set_cpu_bg_priority_index(snap.cpu_policy.background_priority.to_index());
        ui.set_cpu_bg_eco_qos(snap.cpu_policy.background_eco_qos);

        ui.set_ram_auto_trim_enabled(snap.ram_policy.auto_trim_enabled);
        ui.set_ram_threshold_mb(snap.ram_policy.threshold_mb.to_string().into());
        ui.set_ram_rearm_mb(snap.ram_policy.rearm_below_mb.to_string().into());
        ui.set_ram_cooldown_secs(snap.ram_policy.cooldown_secs.to_string().into());
        ui.set_ram_suspend_fg(snap.ram_policy.suspend_when_foreground);

        ui.set_dark_mode_setting(snap.dark_mode);
        ui.set_active_interval_ms(snap.config.monitoring.active_interval_ms.to_string().into());
        ui.set_minimized_interval_ms(
            snap.config
                .monitoring
                .minimized_interval_ms
                .to_string()
                .into(),
        );
        ui.set_idle_interval_ms(
            snap.config
                .monitoring
                .idle_discovery_interval_ms
                .to_string()
                .into(),
        );
        ui.set_enable_gpu_counters(snap.config.monitoring.enable_gpu_counters);
        ui.set_history_points_text(snap.config.monitoring.history_points.to_string().into());
        ui.set_confirm_before_terminate(snap.config.confirm_before_terminate);
        ui.set_default_game_link(snap.config.default_game_link.clone().into());
        if ui.get_quick_launch_link().is_empty() && !snap.config.default_game_link.is_empty() {
            ui.set_quick_launch_link(snap.config.default_game_link.into());
        }
    }

    ui.set_config_path_display(snap.config_path_display.into());
    ui.set_privilege_mode_display(snap.privilege_mode_display.into());
    ui.set_is_standard_user(snap.is_standard_user);
    ui.set_roblox_install_display(snap.roblox_install_display.into());
    ui.set_app_version(snap.app_version.into());
    ui.set_hardware_summary(snap.hardware_summary.into());
}

fn to_slint_session_row(r: &SessionRowDto) -> SessionRowUi {
    SessionRowUi {
        session_key: r.session_key.clone().into(),
        pid: r.pid,
        alias: r.alias.clone().into(),
        group: r.group.clone().into(),
        notes: r.notes.clone().into(),
        exe_type: r.exe_type.clone().into(),
        classification: r.classification.clone().into(),
        status_label: r.status_label.clone().into(),
        status_tone: r.status_tone,
        cpu_text: r.cpu_text.clone().into(),
        working_set_text: r.working_set_text.clone().into(),
        private_bytes_text: r.private_bytes_text.clone().into(),
        gpu_text: r.gpu_text.clone().into(),
        uptime_text: r.uptime_text.clone().into(),
        priority_text: r.priority_text.clone().into(),
        priority_index: r.priority_index,
        window_vis_text: r.window_vis_text.clone().into(),
        responsive_text: r.responsive_text.clone().into(),
        policy_text: r.policy_text.clone().into(),
        selected: r.selected,
        is_playable: r.is_playable,
        always_on_top: r.always_on_top,
        eco_qos: r.eco_qos,
        auto_trim_override: r.auto_trim_override,
        custom_threshold_mb: r.custom_threshold_mb,
        policy_suspended: r.policy_suspended,
        suspended_reason: r.suspended_reason.clone().into(),
        order_slot: r.order_slot,
    }
}
