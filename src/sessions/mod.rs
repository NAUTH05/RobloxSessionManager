use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::SavedSessionMetadata;
use crate::domain::{
    AppError, CpuPolicy, CpuPriorityClass, MemoryPolicy, ProcessBaseline, ProcessMetricsSample,
    RobloxExecutableKind, SessionClassification, SessionIdentity, SessionLifecycleState,
    WindowRect, WindowSnapshot,
};
use crate::logging::ActivityLogger;
use crate::platform::PlatformBackend;
use crate::security::{validate_official_roblox_link, validate_user_text_field};

const RESTART_INHERIT_WINDOW_SECS: u64 = 45;
const CONCURRENT_LAUNCH_CHECK_SECS: u64 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SessionSortField {
    #[default]
    CustomOrder,
    Alias,
    Pid,
    CpuDesc,
    WorkingSetDesc,
    UptimeDesc,
}

impl SessionSortField {
    pub fn from_index(idx: i32) -> Self {
        match idx {
            0 => Self::CustomOrder,
            1 => Self::Alias,
            2 => Self::Pid,
            3 => Self::CpuDesc,
            4 => Self::WorkingSetDesc,
            5 => Self::UptimeDesc,
            _ => Self::CustomOrder,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SessionFilterKind {
    #[default]
    AllRobloxProcesses,
    PlayableWindowsOnly,
    BackgroundProcessesOnly,
    NotRespondingOnly,
}

impl SessionFilterKind {
    pub fn from_index(idx: i32) -> Self {
        match idx {
            0 => Self::AllRobloxProcesses,
            1 => Self::PlayableWindowsOnly,
            2 => Self::BackgroundProcessesOnly,
            3 => Self::NotRespondingOnly,
            _ => Self::AllRobloxProcesses,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SessionQuery {
    pub search_text: String,
    pub group_filter: Option<String>,
    pub kind_filter: SessionFilterKind,
    pub sort_by: SessionSortField,
}

#[derive(Debug, Clone)]
pub struct ManagedSession {
    pub identity: SessionIdentity,
    pub executable_kind: RobloxExecutableKind,
    pub parent_pid: u32,
    pub classification: SessionClassification,
    pub state: SessionLifecycleState,
    pub primary_window: Option<WindowSnapshot>,
    pub all_windows: Vec<WindowSnapshot>,
    pub alias: String,
    pub group: String,
    pub notes: String,
    pub order_index: usize,
    pub selected: bool,
    pub pinned_rect: Option<WindowRect>,
    pub first_seen_utc: DateTime<Utc>,
    pub restart_count: u32,
    pub baseline: ProcessBaseline,
    pub custom_memory_policy: Option<MemoryPolicy>,
    pub custom_cpu_policy: Option<CpuPolicy>,
    pub latest_metrics: Option<ProcessMetricsSample>,
    pub cpu_history: VecDeque<f32>,
    pub working_set_mb_history: VecDeque<f32>,
    pub memory_policy_auto_suspended_reason: Option<String>,
}

impl ManagedSession {
    pub fn session_key(&self) -> String {
        self.identity.session_key()
    }

    pub fn display_label(&self) -> String {
        if self.alias.trim().is_empty() {
            format!(
                "Session #{} (PID {})",
                self.order_index + 1,
                self.identity.pid
            )
        } else {
            self.alias.clone()
        }
    }

    pub fn hwnd(&self) -> Option<usize> {
        self.primary_window.as_ref().map(|w| w.hwnd)
    }

    pub fn uptime_secs(&self, current_wall_100ns: u64) -> u64 {
        if let Some(ref m) = self.latest_metrics {
            return m.uptime_secs;
        }
        current_wall_100ns.saturating_sub(self.identity.creation_time_100ns) / 10_000_000
    }
}

#[derive(Debug, Clone)]
struct RecentlyClosedSlot {
    closed_at: Instant,
    executable_kind: RobloxExecutableKind,
    alias: String,
    group: String,
    notes: String,
    order_index: usize,
    pinned_rect: Option<WindowRect>,
    restart_count: u32,
    custom_memory_policy: Option<MemoryPolicy>,
    custom_cpu_policy: Option<CpuPolicy>,
}

#[derive(Debug, Clone)]
struct PendingConcurrentLaunchProbe {
    launched_at: Instant,
    baseline_playable_count: usize,
    uri: String,
}

#[derive(Debug, Default)]
pub struct DiscoverySummary {
    pub opened_keys: Vec<String>,
    pub closed_keys: Vec<String>,
    pub restarted_keys: Vec<String>,
    pub stale_pid_reused: Vec<u32>,
    pub concurrent_launch_notice: Option<String>,
}

pub struct SessionRegistry {
    backend: Arc<dyn PlatformBackend>,
    logger: ActivityLogger,
    sessions: BTreeMap<String, ManagedSession>,
    recently_closed_playable: VecDeque<RecentlyClosedSlot>,
    next_order_index: usize,
    rename_windows_to_alias: bool,
    pending_launch_probe: Option<PendingConcurrentLaunchProbe>,
}

impl SessionRegistry {
    pub fn new(
        backend: Arc<dyn PlatformBackend>,
        logger: ActivityLogger,
        rename_windows_to_alias: bool,
    ) -> Self {
        Self {
            backend,
            logger,
            sessions: BTreeMap::new(),
            recently_closed_playable: VecDeque::new(),
            next_order_index: 0,
            rename_windows_to_alias,
            pending_launch_probe: None,
        }
    }

    pub fn set_rename_windows_to_alias(&mut self, enabled: bool) {
        self.rename_windows_to_alias = enabled;
    }

    pub fn sessions_map(&self) -> &BTreeMap<String, ManagedSession> {
        &self.sessions
    }

    pub fn sessions_map_mut(&mut self) -> &mut BTreeMap<String, ManagedSession> {
        &mut self.sessions
    }

    pub fn get_session(&self, session_key: &str) -> Option<&ManagedSession> {
        self.sessions.get(session_key)
    }

    pub fn get_session_mut(&mut self, session_key: &str) -> Option<&mut ManagedSession> {
        self.sessions.get_mut(session_key)
    }

    pub fn playable_count(&self) -> usize {
        self.sessions
            .values()
            .filter(|s| s.classification == SessionClassification::PlayableWindow)
            .count()
    }

    pub fn total_count(&self) -> usize {
        self.sessions.len()
    }

    /// Synchronizes tracked sessions with live OS processes and top-level windows.
    /// Detects opens, closes, PID reuse, window recreations, and process restarts.
    pub fn refresh_discovery(
        &mut self,
        saved_metadata: &BTreeMap<String, SavedSessionMetadata>,
        preset_default_aliases: &[String],
        preset_default_group: &str,
    ) -> Result<DiscoverySummary, AppError> {
        let mut summary = DiscoverySummary::default();
        let now_instant = Instant::now();

        // Expire old restart slots
        while let Some(front) = self.recently_closed_playable.front() {
            if now_instant.duration_since(front.closed_at)
                > Duration::from_secs(RESTART_INHERIT_WINDOW_SECS)
            {
                self.recently_closed_playable.pop_front();
            } else {
                break;
            }
        }

        let observed_procs = self.backend.enumerate_roblox_processes()?;
        let observed_pids: Vec<u32> = observed_procs.iter().map(|p| p.identity.pid).collect();
        let observed_windows = self.backend.enumerate_windows_for_pids(&observed_pids)?;

        let mut windows_by_pid: HashMap<u32, Vec<WindowSnapshot>> = HashMap::new();
        for win in observed_windows {
            windows_by_pid.entry(win.pid).or_default().push(win);
        }

        let mut live_keys: HashMap<String, ()> = HashMap::with_capacity(observed_procs.len());

        // Check for PID reuse against currently tracked sessions before updating.
        let existing_pid_to_key: HashMap<u32, (String, SessionIdentity)> = self
            .sessions
            .iter()
            .map(|(k, s)| (s.identity.pid, (k.clone(), s.identity.clone())))
            .collect();

        for proc_obs in &observed_procs {
            if let Some((old_key, old_id)) = existing_pid_to_key.get(&proc_obs.identity.pid) {
                if !old_id.matches_exact(&proc_obs.identity) {
                    summary.stale_pid_reused.push(proc_obs.identity.pid);
                    self.logger.warn(
                        "Security",
                        format!(
                            "Detected PID reuse on PID {} (previous key {}, new key {}). Purged stale session reference.",
                            proc_obs.identity.pid,
                            old_key,
                            proc_obs.identity.session_key()
                        ),
                    );
                }
            }
        }

        // 1. Remove closed or stale sessions first so restart detection can inherit closed slots cleanly!
        for proc_obs in &observed_procs {
            live_keys.insert(proc_obs.identity.session_key(), ());
        }

        let stale_keys: Vec<String> = self
            .sessions
            .keys()
            .filter(|k| !live_keys.contains_key(*k))
            .cloned()
            .collect();

        for key in stale_keys {
            if let Some(removed) = self.sessions.remove(&key) {
                summary.closed_keys.push(key.clone());
                self.logger.info(
                    "Sessions",
                    format!(
                        "Session closed: {} (PID {}, {}).",
                        removed.display_label(),
                        removed.identity.pid,
                        removed.executable_kind.display_name()
                    ),
                );
                if removed.executable_kind.is_playable_candidate() {
                    self.recently_closed_playable.push_back(RecentlyClosedSlot {
                        closed_at: now_instant,
                        executable_kind: removed.executable_kind,
                        alias: removed.alias,
                        group: removed.group,
                        notes: removed.notes,
                        order_index: removed.order_index,
                        pinned_rect: removed.pinned_rect,
                        restart_count: removed.restart_count,
                        custom_memory_policy: removed.custom_memory_policy,
                        custom_cpu_policy: removed.custom_cpu_policy,
                    });
                }
            }
        }

        // 2. Upsert live sessions and update window attachments / lifecycle states
        let sys_info = self.backend.query_system_info();

        for proc_obs in observed_procs {
            let key = proc_obs.identity.session_key();
            let mut pid_windows = windows_by_pid
                .remove(&proc_obs.identity.pid)
                .unwrap_or_default();

            // Pick best primary playable window (largest visible area or focused).
            pid_windows.sort_by(|a, b| {
                b.focused.cmp(&a.focused).then_with(|| {
                    let area_a = (a.rect.width() as i64) * (a.rect.height() as i64);
                    let area_b = (b.rect.width() as i64) * (b.rect.height() as i64);
                    area_b.cmp(&area_a)
                })
            });
            let primary_win = pid_windows.first().cloned();

            let (classification, state) = classify_session(proc_obs.kind, primary_win.as_ref());

            if let Some(existing) = self.sessions.get_mut(&key) {
                let prev_hwnd = existing.hwnd();
                existing.classification = classification;
                existing.state = state;
                if existing.baseline.original_window_title.is_none() {
                    if let Some(ref w) = primary_win {
                        existing.baseline.original_window_title = Some(w.title.clone());
                        existing.baseline.original_window_rect = Some(w.rect);
                        existing.baseline.original_always_on_top = w.always_on_top;
                    }
                }
                existing.primary_window = primary_win;
                existing.all_windows = pid_windows;

                // If window handle was recreated (e.g. fullscreen/device reset), re-apply custom window label safely.
                if self.rename_windows_to_alias
                    && existing.hwnd().is_some()
                    && existing.hwnd() != prev_hwnd
                    && !existing.alias.is_empty()
                {
                    let label = format!("{} - Roblox", existing.alias);
                    if let Some(hwnd) = existing.hwnd() {
                        let _ = self
                            .backend
                            .set_window_label(hwnd, existing.identity.pid, &label);
                    }
                }
            } else {
                // Brand-new session observed! Check if it's a restart of a recently closed playable client,
                // or matches persisted metadata, or picks up the next default preset alias.
                let restarted_slot = if proc_obs.kind.is_playable_candidate() {
                    self.take_matching_restart_slot(proc_obs.kind)
                } else {
                    None
                };

                let (initial_prio, initial_affinity) = self
                    .backend
                    .sample_process_counters(&proc_obs.identity)
                    .map(|c| (c.priority, c.process_affinity_mask))
                    .unwrap_or((CpuPriorityClass::Normal, sys_info.system_affinity_mask));

                let baseline = ProcessBaseline {
                    original_priority: initial_prio,
                    original_affinity_mask: initial_affinity,
                    system_affinity_mask: sys_info.system_affinity_mask,
                    original_window_title: primary_win.as_ref().map(|w| w.title.clone()),
                    original_window_rect: primary_win.as_ref().map(|w| w.rect),
                    original_always_on_top: primary_win
                        .as_ref()
                        .map(|w| w.always_on_top)
                        .unwrap_or(false),
                };

                let (
                    alias,
                    group,
                    notes,
                    order_index,
                    pinned_rect,
                    restart_count,
                    custom_mem,
                    custom_cpu,
                ) = if let Some(slot) = restarted_slot {
                    summary.restarted_keys.push(key.clone());
                    (
                        slot.alias,
                        slot.group,
                        slot.notes,
                        slot.order_index,
                        slot.pinned_rect,
                        slot.restart_count + 1,
                        slot.custom_memory_policy,
                        slot.custom_cpu_policy,
                    )
                } else if let Some(saved) = saved_metadata.get(&key) {
                    summary.opened_keys.push(key.clone());
                    (
                        saved.alias.clone(),
                        saved.group.clone(),
                        saved.notes.clone(),
                        saved.order_index,
                        saved.pinned_rect,
                        0,
                        saved.custom_memory_policy.clone(),
                        saved.custom_cpu_policy.clone(),
                    )
                } else {
                    summary.opened_keys.push(key.clone());
                    let idx = self.next_order_index;
                    self.next_order_index += 1;
                    let default_alias = if proc_obs.kind.is_playable_candidate() {
                        preset_default_aliases
                            .get(idx)
                            .cloned()
                            .unwrap_or_else(|| format!("Session {}", idx + 1))
                    } else {
                        String::new()
                    };
                    let default_grp = if proc_obs.kind.is_playable_candidate() {
                        preset_default_group.to_string()
                    } else {
                        "System Helpers".to_string()
                    };
                    (
                        default_alias,
                        default_grp,
                        String::new(),
                        idx,
                        None,
                        0,
                        None,
                        None,
                    )
                };

                if order_index >= self.next_order_index {
                    self.next_order_index = order_index + 1;
                }

                let session = ManagedSession {
                    identity: proc_obs.identity.clone(),
                    executable_kind: proc_obs.kind,
                    parent_pid: proc_obs.parent_pid,
                    classification,
                    state,
                    primary_window: primary_win,
                    all_windows: pid_windows,
                    alias: alias.clone(),
                    group,
                    notes,
                    order_index,
                    selected: classification == SessionClassification::PlayableWindow,
                    pinned_rect,
                    first_seen_utc: Utc::now(),
                    restart_count,
                    baseline,
                    custom_memory_policy: custom_mem,
                    custom_cpu_policy: custom_cpu,
                    latest_metrics: None,
                    cpu_history: VecDeque::with_capacity(120),
                    working_set_mb_history: VecDeque::with_capacity(120),
                    memory_policy_auto_suspended_reason: None,
                };

                if restart_count > 0 {
                    self.logger.info(
                        "Sessions",
                        format!(
                            "Detected process restart for '{}' -> new PID {} ({}). Re-attached alias & policies.",
                            session.display_label(),
                            session.identity.pid,
                            session.executable_kind.display_name()
                        ),
                    );
                } else {
                    self.logger.success(
                        "Sessions",
                        format!(
                            "Detected Roblox process: {} (PID {}, {}).",
                            session.display_label(),
                            session.identity.pid,
                            session.classification.as_str()
                        ),
                    );
                }

                if self.rename_windows_to_alias && !alias.is_empty() {
                    if let Some(hwnd) = session.hwnd() {
                        let _ = self.backend.set_window_label(
                            hwnd,
                            session.identity.pid,
                            &format!("{alias} - Roblox"),
                        );
                    }
                }

                self.sessions.insert(key, session);
            }
        }

        if self.sessions.is_empty() {
            self.backend.notify_zero_sessions();
        }

        // Evaluate pending concurrent launch probe if active
        if let Some(probe) = self.pending_launch_probe.clone() {
            let current_playable = self.playable_count();
            if current_playable > probe.baseline_playable_count {
                self.pending_launch_probe = None;
                self.logger.success(
                    "Launcher",
                    format!(
                        "Official Roblox launch succeeded ({} concurrent playable sessions active).",
                        current_playable
                    ),
                );
            } else if now_instant.duration_since(probe.launched_at)
                >= Duration::from_secs(CONCURRENT_LAUNCH_CHECK_SECS)
            {
                self.pending_launch_probe = None;
                let msg = format!(
                    "No additional playable Roblox window opened after launching '{}'. The official Roblox desktop client enforces single-instance restrictions per OS client type (e.g. one Desktop client + one Microsoft Store client). Roblox Session Manager never tampers with singleton mutexes or anti-cheat handles.",
                    probe.uri
                );
                self.logger.warn("Launcher", msg.clone());
                summary.concurrent_launch_notice = Some(msg);
            }
        }

        Ok(summary)
    }

    fn take_matching_restart_slot(
        &mut self,
        kind: RobloxExecutableKind,
    ) -> Option<RecentlyClosedSlot> {
        let pos = self
            .recently_closed_playable
            .iter()
            .position(|s| s.executable_kind == kind)?;
        self.recently_closed_playable.remove(pos)
    }

    /// Assigns a validated local alias, group, and notes to a session and optionally updates its window title.
    pub fn update_session_metadata(
        &mut self,
        session_key: &str,
        alias: &str,
        group: &str,
        notes: &str,
    ) -> Result<SavedSessionMetadata, AppError> {
        let clean_alias = validate_user_text_field("Session alias", alias, 64)?;
        let clean_group = validate_user_text_field("Session group", group, 48)?;
        let clean_notes = validate_user_text_field("Session notes", notes, 280)?;

        let session = self
            .sessions
            .get_mut(session_key)
            .ok_or(AppError::NoSessionsRunning)?;

        session.alias = clean_alias.clone();
        session.group = clean_group.clone();
        session.notes = clean_notes.clone();

        if let Some(hwnd) = session.hwnd() {
            if self.rename_windows_to_alias && !clean_alias.is_empty() {
                let _ = self.backend.set_window_label(
                    hwnd,
                    session.identity.pid,
                    &format!("{clean_alias} - Roblox"),
                );
            } else if let Some(ref orig_title) = session.baseline.original_window_title {
                let _ = self
                    .backend
                    .set_window_label(hwnd, session.identity.pid, orig_title);
            }
        }

        self.logger.info(
            "Sessions",
            format!(
                "Updated metadata for PID {} -> alias='{}', group='{}'.",
                session.identity.pid,
                if clean_alias.is_empty() {
                    "(none)"
                } else {
                    &clean_alias
                },
                if clean_group.is_empty() {
                    "(none)"
                } else {
                    &clean_group
                }
            ),
        );

        Ok(SavedSessionMetadata {
            alias: clean_alias,
            group: clean_group,
            notes: clean_notes,
            order_index: session.order_index,
            pinned_rect: session.pinned_rect,
            custom_memory_policy: session.custom_memory_policy.clone(),
            custom_cpu_policy: session.custom_cpu_policy.clone(),
        })
    }

    /// Reorders a session upward or downward in the layout ordering list (drag/drop & slot move support).
    pub fn move_session_order(&mut self, session_key: &str, move_up: bool) -> bool {
        let mut ordered: Vec<(String, usize)> = self
            .sessions
            .iter()
            .filter(|(_, s)| s.classification == SessionClassification::PlayableWindow)
            .map(|(k, s)| (k.clone(), s.order_index))
            .collect();
        ordered.sort_by_key(|(_, idx)| *idx);

        let Some(pos) = ordered.iter().position(|(k, _)| k == session_key) else {
            return false;
        };
        let target_pos = if move_up {
            if pos == 0 {
                return false;
            }
            pos - 1
        } else {
            if pos + 1 >= ordered.len() {
                return false;
            }
            pos + 1
        };

        ordered.swap(pos, target_pos);
        for (new_idx, (key, _)) in ordered.into_iter().enumerate() {
            if let Some(s) = self.sessions.get_mut(&key) {
                s.order_index = new_idx;
            }
        }
        true
    }

    pub fn set_session_selected(&mut self, session_key: &str, selected: bool) {
        if let Some(s) = self.sessions.get_mut(session_key) {
            s.selected = selected;
        }
    }

    pub fn set_all_playable_selected(&mut self, selected: bool) {
        for s in self.sessions.values_mut() {
            if s.classification == SessionClassification::PlayableWindow {
                s.selected = selected;
            }
        }
    }

    pub fn selected_keys(&self) -> Vec<String> {
        let mut items: Vec<(&String, &ManagedSession)> =
            self.sessions.iter().filter(|(_, s)| s.selected).collect();
        items.sort_by_key(|(_, s)| s.order_index);
        items.into_iter().map(|(k, _)| k.clone()).collect()
    }

    /// Queries, filters, and sorts sessions for UI presentation.
    pub fn query_sessions(&self, query: &SessionQuery) -> Vec<ManagedSession> {
        let needle = query.search_text.trim().to_ascii_lowercase();
        let group_needle = query
            .group_filter
            .as_ref()
            .map(|g| g.trim().to_ascii_lowercase())
            .filter(|g| !g.is_empty() && g != "all");

        let mut filtered: Vec<ManagedSession> = self
            .sessions
            .values()
            .filter(|s| match query.kind_filter {
                SessionFilterKind::AllRobloxProcesses => true,
                SessionFilterKind::PlayableWindowsOnly => {
                    s.classification == SessionClassification::PlayableWindow
                }
                SessionFilterKind::BackgroundProcessesOnly => {
                    s.classification != SessionClassification::PlayableWindow
                }
                SessionFilterKind::NotRespondingOnly => {
                    s.state == SessionLifecycleState::NotResponding
                }
            })
            .filter(|s| {
                if let Some(ref grp) = group_needle {
                    s.group.to_ascii_lowercase() == *grp
                } else {
                    true
                }
            })
            .filter(|s| {
                if needle.is_empty() {
                    return true;
                }
                s.alias.to_ascii_lowercase().contains(&needle)
                    || s.group.to_ascii_lowercase().contains(&needle)
                    || s.notes.to_ascii_lowercase().contains(&needle)
                    || s.identity.pid.to_string().contains(&needle)
                    || s.identity.exe_file_name().contains(&needle)
                    || s.primary_window
                        .as_ref()
                        .is_some_and(|w| w.title.to_ascii_lowercase().contains(&needle))
            })
            .cloned()
            .collect();

        filtered.sort_by(|a, b| match query.sort_by {
            SessionSortField::CustomOrder => a
                .order_index
                .cmp(&b.order_index)
                .then_with(|| a.identity.pid.cmp(&b.identity.pid)),
            SessionSortField::Alias => a
                .display_label()
                .to_ascii_lowercase()
                .cmp(&b.display_label().to_ascii_lowercase()),
            SessionSortField::Pid => a.identity.pid.cmp(&b.identity.pid),
            SessionSortField::CpuDesc => {
                let ca = a
                    .latest_metrics
                    .as_ref()
                    .map(|m| m.cpu_percent)
                    .unwrap_or(0.0);
                let cb = b
                    .latest_metrics
                    .as_ref()
                    .map(|m| m.cpu_percent)
                    .unwrap_or(0.0);
                cb.partial_cmp(&ca).unwrap_or(std::cmp::Ordering::Equal)
            }
            SessionSortField::WorkingSetDesc => {
                let ma = a
                    .latest_metrics
                    .as_ref()
                    .map(|m| m.working_set_bytes)
                    .unwrap_or(0);
                let mb = b
                    .latest_metrics
                    .as_ref()
                    .map(|m| m.working_set_bytes)
                    .unwrap_or(0);
                mb.cmp(&ma)
            }
            SessionSortField::UptimeDesc => {
                let ua = a
                    .latest_metrics
                    .as_ref()
                    .map(|m| m.uptime_secs)
                    .unwrap_or(0);
                let ub = b
                    .latest_metrics
                    .as_ref()
                    .map(|m| m.uptime_secs)
                    .unwrap_or(0);
                ub.cmp(&ua)
            }
        });

        filtered
    }

    /// Launches Roblox via its official protocol handler (`roblox://...`), tracking concurrent session limits honestly.
    pub fn launch_official_session(&mut self, game_link: &str) -> Result<String, AppError> {
        let clean = validate_official_roblox_link(game_link)?;
        let current_desktop_count = self
            .sessions
            .values()
            .filter(|s| {
                s.executable_kind == RobloxExecutableKind::DesktopPlayer
                    && s.classification == SessionClassification::PlayableWindow
            })
            .count();

        self.backend.open_official_roblox_uri(&clean)?;

        let uri_used = crate::security::to_launch_protocol_uri(&clean)?;
        if current_desktop_count >= 1 {
            self.pending_launch_probe = Some(PendingConcurrentLaunchProbe {
                launched_at: Instant::now(),
                baseline_playable_count: self.playable_count(),
                uri: uri_used.clone(),
            });
            let notice = format!(
                "Invoked official handler '{}'. Note: A Desktop Roblox session is already active; if the official client focuses or replaces the existing instance due to singleton enforcement, consider launching a second session via Microsoft Store Roblox if supported on your system.",
                uri_used
            );
            self.logger.info("Launcher", notice.clone());
            Ok(notice)
        } else {
            let notice = format!(
                "Launched official Roblox client via '{}'. Sign-in remains inside the official Roblox app.",
                uri_used
            );
            self.logger.success("Launcher", notice.clone());
            Ok(notice)
        }
    }

    /// Restores the original window title captured when the session was first observed.
    pub fn restore_original_window_title(&self, session_key: &str) -> Result<(), AppError> {
        let session = self
            .sessions
            .get(session_key)
            .ok_or(AppError::NoSessionsRunning)?;
        if let (Some(hwnd), Some(orig)) = (
            session.hwnd(),
            session.baseline.original_window_title.as_ref(),
        ) {
            self.backend
                .set_window_label(hwnd, session.identity.pid, orig)?;
        }
        Ok(())
    }

    pub fn close_session_gracefully(&mut self, session_key: &str) -> Result<(), AppError> {
        let session = self
            .sessions
            .get(session_key)
            .ok_or(AppError::NoSessionsRunning)?;
        let identity = session.identity.clone();
        let hwnd = session.hwnd();
        let label = session.display_label();
        self.backend.request_graceful_close(&identity, hwnd)?;
        self.logger.info(
            "Sessions",
            format!(
                "Sent graceful close (WM_CLOSE) to {} (PID {}).",
                label, identity.pid
            ),
        );
        Ok(())
    }

    pub fn force_terminate_session(&mut self, session_key: &str) -> Result<(), AppError> {
        let session = self
            .sessions
            .get(session_key)
            .ok_or(AppError::NoSessionsRunning)?;
        let identity = session.identity.clone();
        let label = session.display_label();
        self.backend.terminate_verified_process(&identity)?;
        self.logger.warn(
            "Sessions",
            format!(
                "Terminated verified Roblox process {} (PID {}).",
                label, identity.pid
            ),
        );
        Ok(())
    }
}

fn classify_session(
    exe_kind: RobloxExecutableKind,
    primary_win: Option<&WindowSnapshot>,
) -> (SessionClassification, SessionLifecycleState) {
    if !exe_kind.is_playable_candidate() {
        return (
            SessionClassification::SupportProcess,
            SessionLifecycleState::Background,
        );
    }

    let Some(win) = primary_win else {
        return (
            SessionClassification::BackgroundClient,
            SessionLifecycleState::Background,
        );
    };

    if !win.responsive {
        return (
            SessionClassification::PlayableWindow,
            SessionLifecycleState::NotResponding,
        );
    }

    if win.minimized {
        return (
            SessionClassification::PlayableWindow,
            SessionLifecycleState::Minimized,
        );
    }

    if win.focused {
        return (
            SessionClassification::PlayableWindow,
            SessionLifecycleState::ActiveFocused,
        );
    }

    (
        SessionClassification::PlayableWindow,
        SessionLifecycleState::RunningVisible,
    )
}
