use std::collections::BTreeMap;
use std::sync::Arc;

use crate::config::{FixedSlotSpec, GridLayoutMode, WindowLayoutSettings};
use crate::domain::{AppError, MonitorDescriptor, SessionClassification, WindowRect};
use crate::logging::ActivityLogger;
use crate::platform::PlatformBackend;
use crate::sessions::ManagedSession;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputedWindowPlacement {
    pub session_key: String,
    pub pid: u32,
    pub hwnd: usize,
    pub alias: String,
    pub slot_index: usize,
    pub target_rect: WindowRect,
}

#[derive(Debug, Clone)]
pub struct LayoutExecutionReport {
    pub monitor_used: MonitorDescriptor,
    pub fallback_notice: Option<String>,
    pub placements: Vec<ComputedWindowPlacement>,
    pub failed_windows: Vec<String>,
}

/// Scales a 96-DPI logical pixel dimension (such as margin, gap, or fixed window size)
/// proportionally for a target monitor's effective DPI (`96` = 100%, `144` = 150%, `192` = 200%).
pub fn scale_for_dpi(logical_px: i32, monitor_dpi: u32) -> i32 {
    let dpi = monitor_dpi.max(96) as i64;
    ((logical_px as i64 * dpi + 48) / 96) as i32
}

/// Selects the requested monitor or falls back gracefully to the primary monitor if disconnected.
pub fn resolve_target_monitor(
    monitors: &[MonitorDescriptor],
    preferred_device: Option<&str>,
) -> Result<(MonitorDescriptor, Option<String>), AppError> {
    if monitors.is_empty() {
        // Defensive fallback if headless/RDP returns 0 monitors
        return Ok((
            MonitorDescriptor {
                device_id: "VIRTUAL_PRIMARY".to_string(),
                friendly_name: "Default Desktop (1920x1080)".to_string(),
                bounds: WindowRect::new(0, 0, 1920, 1080),
                work_area: WindowRect::new(0, 0, 1920, 1040),
                dpi_x: 96,
                dpi_y: 96,
                is_primary: true,
            },
            Some(
                "No physical display reported by OS; using default 1920x1040 work area."
                    .to_string(),
            ),
        ));
    }

    if let Some(dev) = preferred_device.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = monitors.iter().find(|m| m.device_id == dev) {
            return Ok((found.clone(), None));
        }
        let fallback = monitors
            .iter()
            .find(|m| m.is_primary)
            .unwrap_or(&monitors[0])
            .clone();
        let warning = format!(
            "Display '{}' is disconnected. Automatically fell back to '{}'.",
            dev, fallback.friendly_name
        );
        return Ok((fallback, Some(warning)));
    }

    let primary = monitors
        .iter()
        .find(|m| m.is_primary)
        .unwrap_or(&monitors[0])
        .clone();
    Ok((primary, None))
}

/// Computes optimal `(rows, cols)` for `count` windows inside `work_area`.
pub fn compute_auto_grid_dimensions(count: usize, work_area: WindowRect) -> (u32, u32) {
    if count <= 1 {
        return (1, 1);
    }
    let portrait = work_area.height() > work_area.width();
    if count == 2 {
        return if portrait { (2, 1) } else { (1, 2) };
    }
    let cols = (count as f64).sqrt().ceil() as u32;
    let rows = (count as u32).div_ceil(cols);
    if portrait {
        (cols, rows)
    } else {
        (rows, cols)
    }
}

/// Pure, deterministic layout calculator producing physical-pixel `WindowRect`s inside `monitor.work_area`.
/// Respects Windows taskbar exclusions (`work_area`) and mixed-DPI scaling.
pub fn calculate_layout_rects(
    count: usize,
    settings: &WindowLayoutSettings,
    monitor: &MonitorDescriptor,
    session_pinned_rects: &[Option<WindowRect>],
) -> Vec<WindowRect> {
    if count == 0 {
        return Vec::new();
    }

    let clean = settings.clone().sanitized();
    let work = monitor.work_area;
    let margin_x = scale_for_dpi(clean.margin_px, monitor.dpi_x);
    let margin_y = scale_for_dpi(clean.margin_px, monitor.dpi_y);
    let gap_x = scale_for_dpi(clean.gap_px, monitor.dpi_x);
    let gap_y = scale_for_dpi(clean.gap_px, monitor.dpi_y);

    let usable_left = work.left + margin_x;
    let usable_top = work.top + margin_y;
    let usable_w = (work.width() - 2 * margin_x).max(320);
    let usable_h = (work.height() - 2 * margin_y).max(240);

    if clean.mode == GridLayoutMode::FixedWindowSlots {
        let scaled_w = scale_for_dpi(clean.fixed_width, monitor.dpi_x).min(usable_w);
        let scaled_h = scale_for_dpi(clean.fixed_height, monitor.dpi_y).min(usable_h);
        let cascade_step_x = scale_for_dpi(36, monitor.dpi_x);
        let cascade_step_y = scale_for_dpi(36, monitor.dpi_y);

        let mut rects = Vec::with_capacity(count);
        for i in 0..count {
            if let Some(Some(pinned)) = session_pinned_rects.get(i) {
                rects.push(clamp_rect_to_work_area(*pinned, work));
                continue;
            }
            if let Some(slot) = clean.fixed_slots.iter().find(|s| s.slot_index == i) {
                rects.push(clamp_rect_to_work_area(slot.rect, work));
                continue;
            }
            let max_offset_x = (usable_w - scaled_w).max(0);
            let max_offset_y = (usable_h - scaled_h).max(0);
            let ox = if max_offset_x > 0 {
                ((i as i32) * cascade_step_x) % (max_offset_x + 1)
            } else {
                0
            };
            let oy = if max_offset_y > 0 {
                ((i as i32) * cascade_step_y) % (max_offset_y + 1)
            } else {
                0
            };
            rects.push(WindowRect::new(
                usable_left + ox,
                usable_top + oy,
                scaled_w,
                scaled_h,
            ));
        }
        return rects;
    }

    let (rows, cols) = match clean.mode {
        GridLayoutMode::AutoGrid => compute_auto_grid_dimensions(count, work),
        GridLayoutMode::CustomRowsCols => (clean.custom_rows.max(1), clean.custom_cols.max(1)),
        GridLayoutMode::HorizontalStrip => (1, count as u32),
        GridLayoutMode::VerticalStack => (count as u32, 1),
        GridLayoutMode::FixedWindowSlots => unreachable!(),
    };

    let rows_i = rows as i32;
    let cols_i = cols as i32;
    let total_cells = (rows * cols) as usize;

    let cell_w = ((usable_w - gap_x * (cols_i - 1).max(0)) / cols_i).max(200);
    let cell_h = ((usable_h - gap_y * (rows_i - 1).max(0)) / rows_i).max(150);

    let mut rects = Vec::with_capacity(count);
    for idx in 0..count {
        // If count exceeds custom rows*cols capacity, wrap onto grid cells with a slight cascade offset
        // so excess windows remain visible and accessible inside the work area.
        let page = idx / total_cells;
        let cell_idx = idx % total_cells;
        let row = (cell_idx as i32) / cols_i;
        let col = (cell_idx as i32) % cols_i;

        // In AutoGrid mode, if the final row has fewer items than `cols`, expand or center cleanly:
        let (x, width) = if clean.mode == GridLayoutMode::AutoGrid
            && page == 0
            && row == rows_i - 1
            && count < total_cells
        {
            let items_in_last_row = (count - (row as usize * cols as usize)).max(1) as i32;
            let last_cell_w =
                ((usable_w - gap_x * (items_in_last_row - 1).max(0)) / items_in_last_row).max(200);
            let lx = usable_left + col * (last_cell_w + gap_x);
            (lx, last_cell_w)
        } else {
            let lx = usable_left + col * (cell_w + gap_x);
            (lx, cell_w)
        };

        let y = usable_top + row * (cell_h + gap_y);
        let cascade = (page as i32) * scale_for_dpi(20, monitor.dpi_x);
        let rect = WindowRect::new(x + cascade, y + cascade, width, cell_h);
        rects.push(clamp_rect_to_work_area(rect, work));
    }

    rects
}

fn clamp_rect_to_work_area(rect: WindowRect, work: WindowRect) -> WindowRect {
    let w = rect.width().clamp(200, work.width().max(200));
    let h = rect.height().clamp(150, work.height().max(150));
    let max_left = (work.right - w).max(work.left);
    let max_top = (work.bottom - h).max(work.top);
    let left = rect.left.clamp(work.left, max_left);
    let top = rect.top.clamp(work.top, max_top);
    WindowRect::new(left, top, w, h)
}

pub struct WindowLayoutEngine {
    backend: Arc<dyn PlatformBackend>,
    logger: ActivityLogger,
}

impl WindowLayoutEngine {
    pub fn new(backend: Arc<dyn PlatformBackend>, logger: ActivityLogger) -> Self {
        Self { backend, logger }
    }

    /// Computes a dry-run preview of placements (used both by the UI layout preview canvas and before applying).
    pub fn preview_placements(
        &self,
        sessions: &BTreeMap<String, ManagedSession>,
        settings: &WindowLayoutSettings,
        only_selected: bool,
    ) -> Result<LayoutExecutionReport, AppError> {
        let monitors = self.backend.enumerate_monitors()?;
        let (monitor, fallback_notice) =
            resolve_target_monitor(&monitors, settings.target_monitor_device.as_deref())?;

        let mut ordered: Vec<&ManagedSession> = sessions
            .values()
            .filter(|s| {
                s.classification == SessionClassification::PlayableWindow
                    && s.hwnd().is_some()
                    && (!only_selected || s.selected)
            })
            .collect();
        ordered.sort_by_key(|s| (s.order_index, s.identity.pid));

        let pinned: Vec<Option<WindowRect>> = ordered.iter().map(|s| s.pinned_rect).collect();
        let rects = calculate_layout_rects(ordered.len(), settings, &monitor, &pinned);

        let mut placements = Vec::with_capacity(ordered.len());
        for (idx, (sess, rect)) in ordered.into_iter().zip(rects).enumerate() {
            placements.push(ComputedWindowPlacement {
                session_key: sess.session_key(),
                pid: sess.identity.pid,
                hwnd: sess.hwnd().unwrap_or(0),
                alias: sess.display_label(),
                slot_index: idx,
                target_rect: rect,
            });
        }

        Ok(LayoutExecutionReport {
            monitor_used: monitor,
            fallback_notice,
            placements,
            failed_windows: Vec::new(),
        })
    }

    /// Tiles playable (or selected) Roblox windows without stealing foreground focus (`activate = false`).
    pub fn apply_layout(
        &self,
        sessions: &mut BTreeMap<String, ManagedSession>,
        settings: &WindowLayoutSettings,
        only_selected: bool,
    ) -> Result<LayoutExecutionReport, AppError> {
        let mut report = self.preview_placements(sessions, settings, only_selected)?;
        if let Some(ref warn_msg) = report.fallback_notice {
            self.logger.warn("WindowLayout", warn_msg.clone());
        }

        if report.placements.is_empty() {
            return Err(AppError::NoSessionsRunning);
        }

        let top_opt = Some(settings.apply_always_on_top);

        for placement in &report.placements {
            let Some(sess) = sessions.get_mut(&placement.session_key) else {
                continue;
            };
            // Verify PID identity before touching window geometry
            if let Err(err) = self.backend.verify_process_identity(&sess.identity) {
                report
                    .failed_windows
                    .push(format!("{}: {}", placement.alias, err));
                continue;
            }

            match self.backend.set_window_geometry(
                placement.hwnd,
                placement.pid,
                placement.target_rect,
                top_opt,
                false,
            ) {
                Ok(()) => {
                    if let Some(ref mut win) = sess.primary_window {
                        win.rect = placement.target_rect;
                        win.minimized = false;
                        win.always_on_top = settings.apply_always_on_top;
                    }
                }
                Err(err) => {
                    report
                        .failed_windows
                        .push(format!("{}: {}", placement.alias, err));
                }
            }
        }

        self.logger.success(
            "WindowLayout",
            format!(
                "Applied '{}' layout to {} window(s) on '{}' ({} failed).",
                settings.mode.label(),
                report.placements.len() - report.failed_windows.len(),
                report.monitor_used.friendly_name,
                report.failed_windows.len()
            ),
        );

        Ok(report)
    }

    /// Captures the current live positions of ordered playable windows as fixed layout slots.
    pub fn capture_current_positions_as_fixed_slots(
        &self,
        sessions: &mut BTreeMap<String, ManagedSession>,
        settings: &mut WindowLayoutSettings,
    ) -> usize {
        let mut ordered: Vec<&mut ManagedSession> = sessions
            .values_mut()
            .filter(|s| s.classification == SessionClassification::PlayableWindow)
            .collect();
        ordered.sort_by_key(|s| (s.order_index, s.identity.pid));

        let mut slots = Vec::new();
        for (idx, sess) in ordered.into_iter().enumerate() {
            if let Some(ref win) = sess.primary_window {
                sess.pinned_rect = Some(win.rect);
                slots.push(FixedSlotSpec {
                    slot_index: idx,
                    label: sess.display_label(),
                    rect: win.rect,
                });
            }
        }

        let count = slots.len();
        settings.fixed_slots = slots;
        settings.mode = GridLayoutMode::FixedWindowSlots;
        self.logger.info(
            "WindowLayout",
            format!(
                "Captured {} live window position(s) into Fixed Window Positions.",
                count
            ),
        );
        count
    }

    /// Supports drag-and-drop reordering from `from_order_pos` to `to_order_pos` among playable sessions.
    pub fn reorder_playable_slot(
        sessions: &mut BTreeMap<String, ManagedSession>,
        from_pos: usize,
        to_pos: usize,
    ) -> bool {
        let mut ordered_keys: Vec<(String, usize)> = sessions
            .iter()
            .filter(|(_, s)| s.classification == SessionClassification::PlayableWindow)
            .map(|(k, s)| (k.clone(), s.order_index))
            .collect();
        ordered_keys.sort_by_key(|(_, idx)| *idx);

        if from_pos >= ordered_keys.len() || to_pos >= ordered_keys.len() || from_pos == to_pos {
            return false;
        }

        let item = ordered_keys.remove(from_pos);
        ordered_keys.insert(to_pos, item);

        for (new_idx, (key, _)) in ordered_keys.into_iter().enumerate() {
            if let Some(sess) = sessions.get_mut(&key) {
                sess.order_index = new_idx;
            }
        }
        true
    }

    pub fn focus_session(&self, session: &ManagedSession) -> Result<(), AppError> {
        self.backend.verify_process_identity(&session.identity)?;
        let hwnd = session.hwnd().ok_or(AppError::ValidationError {
            reason: format!(
                "'{}' has no visible window to focus.",
                session.display_label()
            ),
        })?;
        self.backend.focus_window(hwnd, session.identity.pid)?;
        self.logger.info(
            "WindowLayout",
            format!(
                "Focused window '{}' (PID {}).",
                session.display_label(),
                session.identity.pid
            ),
        );
        Ok(())
    }

    pub fn set_minimized_batch(
        &self,
        sessions: &mut BTreeMap<String, ManagedSession>,
        keys: &[String],
        minimize: bool,
    ) -> usize {
        let mut count = 0;
        for key in keys {
            let Some(sess) = sessions.get_mut(key) else {
                continue;
            };
            if self
                .backend
                .verify_process_identity(&sess.identity)
                .is_err()
            {
                continue;
            }
            if let Some(hwnd) = sess.hwnd() {
                if self
                    .backend
                    .set_window_minimized(hwnd, sess.identity.pid, minimize)
                    .is_ok()
                {
                    if let Some(ref mut w) = sess.primary_window {
                        w.minimized = minimize;
                    }
                    count += 1;
                }
            }
        }
        self.logger.info(
            "WindowLayout",
            format!(
                "{} {} session window(s).",
                if minimize { "Minimized" } else { "Restored" },
                count
            ),
        );
        count
    }

    pub fn set_always_on_top_session(
        &self,
        session: &mut ManagedSession,
        always_on_top: bool,
    ) -> Result<(), AppError> {
        self.backend.verify_process_identity(&session.identity)?;
        let win = session
            .primary_window
            .clone()
            .ok_or_else(|| AppError::ValidationError {
                reason: "Session has no visible window.".to_string(),
            })?;
        self.backend.set_window_geometry(
            win.hwnd,
            session.identity.pid,
            win.rect,
            Some(always_on_top),
            false,
        )?;
        if let Some(ref mut w) = session.primary_window {
            w.always_on_top = always_on_top;
        }
        self.logger.info(
            "WindowLayout",
            format!(
                "Set Always-on-Top={} for '{}' (PID {}).",
                always_on_top,
                session.display_label(),
                session.identity.pid
            ),
        );
        Ok(())
    }

    /// Restores original window geometries and topmost flags captured at discovery.
    pub fn restore_original_geometries(
        &self,
        sessions: &mut BTreeMap<String, ManagedSession>,
    ) -> usize {
        let mut restored = 0;
        for sess in sessions.values_mut() {
            sess.pinned_rect = None;
            if self
                .backend
                .verify_process_identity(&sess.identity)
                .is_err()
            {
                continue;
            }
            if let (Some(hwnd), Some(orig_rect)) = (sess.hwnd(), sess.baseline.original_window_rect)
            {
                if self
                    .backend
                    .set_window_geometry(
                        hwnd,
                        sess.identity.pid,
                        orig_rect,
                        Some(sess.baseline.original_always_on_top),
                        false,
                    )
                    .is_ok()
                {
                    if let Some(ref mut w) = sess.primary_window {
                        w.rect = orig_rect;
                        w.always_on_top = sess.baseline.original_always_on_top;
                    }
                    restored += 1;
                }
            }
        }
        self.logger.info(
            "WindowLayout",
            format!(
                "Restored original window geometry on {} session(s).",
                restored
            ),
        );
        restored
    }
}
