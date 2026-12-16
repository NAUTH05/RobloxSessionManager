use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;

use crate::domain::{AppError, MemoryPolicy, TrimOutcome};
use crate::logging::ActivityLogger;
use crate::platform::PlatformBackend;
use crate::sessions::ManagedSession;

const MAX_TRIM_HISTORY: usize = 120;
const MIN_EFFECTIVE_RECLAIM_BYTES: i64 = 16 * 1024 * 1024; // 16 MiB
const MAX_LOW_YIELD_STREAK: u32 = 3;
const HYSTERESIS_HIGH_STEP_MB: u64 = 256;

#[derive(Debug, Clone)]
struct SessionTrimTracker {
    last_trim_at: Option<Instant>,
    /// Hysteresis latch: starts `true`, becomes `false` after an auto-trim until working set
    /// dips below `rearm_below_mb` (or climbs past `threshold_mb + 256 MiB` after 2x cooldown).
    hysteresis_armed: bool,
    consecutive_low_yield_auto_trims: u32,
    auto_suspended_reason: Option<String>,
}

impl Default for SessionTrimTracker {
    fn default() -> Self {
        Self {
            last_trim_at: None,
            hysteresis_armed: true,
            consecutive_low_yield_auto_trims: 0,
            auto_suspended_reason: None,
        }
    }
}

/// Safe, hysteresis-controlled working-set memory manager.
///
/// Never continuously trims on every tick, never claims working-set trimming is a hard RAM cap,
/// and automatically suspends automatic trimming if a process becomes unresponsive or pages
/// immediately fault back in (`consecutive_low_yield_auto_trims >= 3`).
pub struct MemoryOptimizer {
    backend: Arc<dyn PlatformBackend>,
    logger: ActivityLogger,
    trackers: HashMap<String, SessionTrimTracker>,
    history: VecDeque<TrimOutcome>,
}

impl MemoryOptimizer {
    pub fn new(backend: Arc<dyn PlatformBackend>, logger: ActivityLogger) -> Self {
        Self {
            backend,
            logger,
            trackers: HashMap::new(),
            history: VecDeque::with_capacity(MAX_TRIM_HISTORY),
        }
    }

    pub fn history(&self) -> &VecDeque<TrimOutcome> {
        &self.history
    }

    /// Resolves the effective memory policy for a session (per-session override or global policy).
    pub fn effective_policy<'a>(
        session: &'a ManagedSession,
        global: &'a MemoryPolicy,
    ) -> &'a MemoryPolicy {
        session.custom_memory_policy.as_ref().unwrap_or(global)
    }

    /// Manually trims a single verified session immediately, respecting a minimal 5-second anti-spam guard.
    pub fn trim_session_manual(
        &mut self,
        session: &mut ManagedSession,
    ) -> Result<TrimOutcome, AppError> {
        self.trim_session_manual_at(session, Instant::now())
    }

    pub fn trim_session_manual_at(
        &mut self,
        session: &mut ManagedSession,
        now: Instant,
    ) -> Result<TrimOutcome, AppError> {
        let key = session.session_key();
        if let Some(tracker) = self.trackers.get(&key) {
            if let Some(last) = tracker.last_trim_at {
                if now.saturating_duration_since(last) < Duration::from_secs(5) {
                    return Err(AppError::ValidationError {
                        reason: "Working set was trimmed less than 5 seconds ago; skipping redundant trim to avoid page thrashing.".to_string(),
                    });
                }
            }
        }

        if session
            .primary_window
            .as_ref()
            .is_some_and(|w| !w.responsive)
        {
            return Err(AppError::ValidationError {
                reason: format!(
                    "Skipped working-set trim because '{}' (PID {}) is currently Not Responding.",
                    session.display_label(),
                    session.identity.pid
                ),
            });
        }

        let (before_ws, after_ws, priv_bytes) = self.backend.trim_working_set(&session.identity)?;

        if let Some(ref mut latest) = session.latest_metrics {
            latest.working_set_bytes = after_ws;
            latest.private_bytes = priv_bytes;
        }

        let outcome = TrimOutcome {
            session_key: key.clone(),
            pid: session.identity.pid,
            alias: session.display_label(),
            timestamp_utc: Utc::now(),
            before_working_set_bytes: before_ws,
            after_working_set_bytes: after_ws,
            private_bytes_snapshot: priv_bytes,
            automatic: false,
        };

        let tracker = self.trackers.entry(key).or_default();
        tracker.last_trim_at = Some(now);
        self.record_outcome(outcome.clone());

        let reclaimed_mb = outcome.reclaimed_working_set_bytes() as f64 / (1024.0 * 1024.0);
        self.logger.success(
            "Memory",
            format!(
                "Manual working-set trim on {} (PID {}): {:.1} MiB -> {:.1} MiB ({:+.1} MiB working set reclaimed; private committed {:.1} MiB unchanged).",
                outcome.alias,
                outcome.pid,
                before_ws as f64 / (1024.0 * 1024.0),
                after_ws as f64 / (1024.0 * 1024.0),
                reclaimed_mb,
                priv_bytes as f64 / (1024.0 * 1024.0),
            ),
        );

        Ok(outcome)
    }

    /// Re-enables an automatically suspended session memory policy after user review.
    pub fn resume_suspended_policy(&mut self, session: &mut ManagedSession) {
        let key = session.session_key();
        if let Some(t) = self.trackers.get_mut(&key) {
            t.auto_suspended_reason = None;
            t.consecutive_low_yield_auto_trims = 0;
            t.hysteresis_armed = true;
        }
        session.memory_policy_auto_suspended_reason = None;
        if let Some(ref mut custom) = session.custom_memory_policy {
            custom.manually_suspended = false;
        }
        self.logger.info(
            "Memory",
            format!(
                "Resumed automatic working-set policy for {} (PID {}).",
                session.display_label(),
                session.identity.pid
            ),
        );
    }

    /// Evaluates automatic working-set trimming across all tracked playable sessions
    /// using threshold hysteresis, minimum cooldown intervals, foreground suspension, and instability watchdogs.
    pub fn evaluate_automatic_policies(
        &mut self,
        sessions: &mut BTreeMap<String, ManagedSession>,
        global_policy: &MemoryPolicy,
    ) -> Vec<TrimOutcome> {
        self.evaluate_automatic_policies_at(sessions, global_policy, Instant::now())
    }

    pub fn evaluate_automatic_policies_at(
        &mut self,
        sessions: &mut BTreeMap<String, ManagedSession>,
        global_policy: &MemoryPolicy,
        now: Instant,
    ) -> Vec<TrimOutcome> {
        // Purge trackers for exited sessions
        let live_keys: HashSet<String> = sessions.keys().cloned().collect();
        self.trackers.retain(|k, _| live_keys.contains(k));

        let sanitized_global = global_policy.clone().sanitized();
        let mut outcomes = Vec::new();

        for (key, session) in sessions.iter_mut() {
            if !session.executable_kind.is_playable_candidate() {
                continue;
            }

            let policy = session
                .custom_memory_policy
                .clone()
                .map(|p| p.sanitized())
                .unwrap_or_else(|| sanitized_global.clone());

            if !policy.auto_trim_enabled || policy.manually_suspended {
                continue;
            }

            let tracker = self.trackers.entry(key.clone()).or_default();
            if tracker.auto_suspended_reason.is_some() {
                session.memory_policy_auto_suspended_reason = tracker.auto_suspended_reason.clone();
                continue;
            }

            let Some(ref metrics) = session.latest_metrics else {
                continue;
            };

            // Watchdog 1: If session window became Not Responding after a recent automatic trim, suspend auto-trim!
            if !metrics.responsive {
                if tracker.last_trim_at.is_some() {
                    let reason = "Suspended automatic memory trimming because the Roblox window entered a Not Responding state. Review threshold settings before resuming."
                        .to_string();
                    tracker.auto_suspended_reason = Some(reason.clone());
                    session.memory_policy_auto_suspended_reason = Some(reason.clone());
                    self.logger.warn(
                        "Memory",
                        format!(
                            "Auto-suspended memory policy for {} (PID {}): window unresponsive.",
                            session.display_label(),
                            session.identity.pid
                        ),
                    );
                }
                continue;
            }

            if policy.suspend_when_foreground && metrics.window_focused {
                continue;
            }

            let current_ws_mb = metrics.working_set_bytes / (1024 * 1024);

            // Re-arm hysteresis when working set drops below lower watermark `rearm_below_mb`.
            if current_ws_mb <= policy.rearm_below_mb {
                tracker.hysteresis_armed = true;
            }

            let cooldown = Duration::from_secs(policy.cooldown_secs.max(30));
            let cooldown_elapsed = tracker
                .last_trim_at
                .is_none_or(|last| now.saturating_duration_since(last) >= cooldown);

            if !cooldown_elapsed {
                continue;
            }

            // If hysteresis wasn't re-armed via dipping below `rearm_below_mb`, only allow re-arming if memory
            // surged well above `threshold_mb + HYSTERESIS_HIGH_STEP_MB` AND at least 2x cooldown passed.
            if !tracker.hysteresis_armed {
                let double_cooldown_elapsed = tracker
                    .last_trim_at
                    .is_none_or(|last| now.saturating_duration_since(last) >= cooldown * 2);
                if double_cooldown_elapsed
                    && current_ws_mb >= policy.threshold_mb + HYSTERESIS_HIGH_STEP_MB
                {
                    tracker.hysteresis_armed = true;
                } else {
                    continue;
                }
            }

            if current_ws_mb < policy.threshold_mb {
                continue;
            }

            // Execute verified working-set trim
            match self.backend.trim_working_set(&session.identity) {
                Ok((before_ws, after_ws, priv_bytes)) => {
                    tracker.last_trim_at = Some(now);
                    tracker.hysteresis_armed = false;

                    if let Some(ref mut latest) = session.latest_metrics {
                        latest.working_set_bytes = after_ws;
                        latest.private_bytes = priv_bytes;
                    }

                    let outcome = TrimOutcome {
                        session_key: key.clone(),
                        pid: session.identity.pid,
                        alias: session.display_label(),
                        timestamp_utc: Utc::now(),
                        before_working_set_bytes: before_ws,
                        after_working_set_bytes: after_ws,
                        private_bytes_snapshot: priv_bytes,
                        automatic: true,
                    };

                    let reclaimed = outcome.reclaimed_working_set_bytes();
                    if reclaimed < MIN_EFFECTIVE_RECLAIM_BYTES {
                        tracker.consecutive_low_yield_auto_trims += 1;
                    } else {
                        tracker.consecutive_low_yield_auto_trims = 0;
                    }

                    // Watchdog 2: Suspend policy if repeated auto-trims yield negligible memory (< 16 MiB),
                    // preventing wasteful paging churn against hot active working sets.
                    if tracker.consecutive_low_yield_auto_trims >= MAX_LOW_YIELD_STREAK {
                        let reason = format!(
                            "Auto-suspended after {} consecutive trims each reclaimed < 16 MiB (working set pages are actively hot; raising threshold prevents page thrashing).",
                            MAX_LOW_YIELD_STREAK
                        );
                        tracker.auto_suspended_reason = Some(reason.clone());
                        session.memory_policy_auto_suspended_reason = Some(reason);
                        self.logger.warn(
                            "Memory",
                            format!(
                                "Auto-suspended memory policy on {} (PID {}) to prevent excessive paging.",
                                session.display_label(),
                                session.identity.pid
                            ),
                        );
                    } else {
                        self.logger.info(
                            "Memory",
                            format!(
                                "Auto-trimmed {} (PID {}, threshold {} MiB): {:.1} MiB -> {:.1} MiB ({:+.1} MiB working set).",
                                outcome.alias,
                                outcome.pid,
                                policy.threshold_mb,
                                before_ws as f64 / (1024.0 * 1024.0),
                                after_ws as f64 / (1024.0 * 1024.0),
                                reclaimed as f64 / (1024.0 * 1024.0),
                            ),
                        );
                    }

                    self.record_outcome(outcome.clone());
                    outcomes.push(outcome);
                }
                Err(err) => {
                    self.logger.warn(
                        "Memory",
                        format!(
                            "Auto-trim failed on {} (PID {}): {}",
                            session.display_label(),
                            session.identity.pid,
                            err
                        ),
                    );
                }
            }
        }

        outcomes
    }

    fn record_outcome(&mut self, outcome: TrimOutcome) {
        while self.history.len() >= MAX_TRIM_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(outcome);
    }
}
