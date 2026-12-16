use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use crate::domain::{AppError, CpuPolicy, CpuPriorityClass};
use crate::logging::ActivityLogger;
use crate::platform::PlatformBackend;
use crate::security::enforce_safe_affinity_mask;
use crate::sessions::ManagedSession;

#[derive(Debug, Clone, PartialEq, Eq)]
struct AppliedCpuState {
    priority: CpuPriorityClass,
    affinity_mask: u64,
    eco_qos: bool,
}

/// Safe, reversible CPU priority, processor affinity, and Windows EcoQoS controller.
///
/// Guarantees:
/// - Never sets `REALTIME_PRIORITY_CLASS`.
/// - Only operates on verified Roblox processes (`verify_process_identity` inside backend).
/// - Tracks last applied OS settings per session to avoid redundant syscalls on unchanged ticks.
/// - Restores original OS priority, affinity mask, and EcoQoS on demand.
/// - Automatically purges stale state when processes exit.
pub struct CpuResourceManager {
    backend: Arc<dyn PlatformBackend>,
    logger: ActivityLogger,
    applied: HashMap<String, AppliedCpuState>,
}

impl CpuResourceManager {
    pub fn new(backend: Arc<dyn PlatformBackend>, logger: ActivityLogger) -> Self {
        Self {
            backend,
            logger,
            applied: HashMap::new(),
        }
    }

    pub fn eco_qos_map(&self) -> HashMap<String, bool> {
        self.applied
            .iter()
            .map(|(k, st)| (k.clone(), st.eco_qos))
            .collect()
    }

    /// Directly sets CPU priority on a verified Roblox session (one-click manual control).
    pub fn set_manual_priority(
        &mut self,
        session: &mut ManagedSession,
        priority: CpuPriorityClass,
    ) -> Result<(), AppError> {
        self.backend
            .set_process_priority(&session.identity, priority)?;
        if let Some(ref mut m) = session.latest_metrics {
            m.priority = priority;
        }
        let key = session.session_key();
        let entry = self.applied.entry(key).or_insert(AppliedCpuState {
            priority,
            affinity_mask: session.baseline.original_affinity_mask,
            eco_qos: false,
        });
        entry.priority = priority;

        self.logger.info(
            "CPU",
            format!(
                "Set process priority of {} (PID {}) to {}.",
                session.display_label(),
                session.identity.pid,
                priority.label()
            ),
        );
        Ok(())
    }

    /// Directly sets processor affinity bitmask on a verified Roblox session.
    pub fn set_manual_affinity(
        &mut self,
        session: &mut ManagedSession,
        requested_mask: u64,
    ) -> Result<u64, AppError> {
        let safe_mask =
            enforce_safe_affinity_mask(requested_mask, session.baseline.system_affinity_mask)?;
        self.backend
            .set_process_affinity(&session.identity, safe_mask)?;
        if let Some(ref mut m) = session.latest_metrics {
            m.affinity_mask = safe_mask;
        }
        let key = session.session_key();
        let entry = self.applied.entry(key).or_insert(AppliedCpuState {
            priority: session.baseline.original_priority,
            affinity_mask: safe_mask,
            eco_qos: false,
        });
        entry.affinity_mask = safe_mask;

        self.logger.info(
            "CPU",
            format!(
                "Updated CPU affinity mask of {} (PID {}) to 0x{:X}.",
                session.display_label(),
                session.identity.pid,
                safe_mask
            ),
        );
        Ok(safe_mask)
    }

    /// Directly toggles Windows EcoQoS efficiency mode on a verified Roblox session.
    pub fn set_manual_eco_qos(
        &mut self,
        session: &mut ManagedSession,
        enabled: bool,
    ) -> Result<(), AppError> {
        self.backend
            .set_process_eco_qos(&session.identity, enabled)?;
        if let Some(ref mut m) = session.latest_metrics {
            m.eco_qos_active = enabled;
        }
        let key = session.session_key();
        let entry = self.applied.entry(key).or_insert(AppliedCpuState {
            priority: session.baseline.original_priority,
            affinity_mask: session.baseline.original_affinity_mask,
            eco_qos: enabled,
        });
        entry.eco_qos = enabled;

        self.logger.info(
            "CPU",
            format!(
                "{} Windows EcoQoS efficiency mode on {} (PID {}).",
                if enabled { "Enabled" } else { "Disabled" },
                session.display_label(),
                session.identity.pid
            ),
        );
        Ok(())
    }

    /// Reconciles foreground/background CPU policies across all live playable sessions
    /// and cleans up stale entries for closed sessions.
    pub fn reconcile_policies(
        &mut self,
        sessions: &mut BTreeMap<String, ManagedSession>,
        global_policy: &CpuPolicy,
    ) {
        let live_keys: HashSet<String> = sessions.keys().cloned().collect();
        self.applied.retain(|k, _| live_keys.contains(k));

        for (key, session) in sessions.iter_mut() {
            if !session.executable_kind.is_playable_candidate() {
                continue;
            }

            let policy = session.custom_cpu_policy.as_ref().unwrap_or(global_policy);
            if !policy.enabled {
                continue;
            }

            let is_foreground = session
                .primary_window
                .as_ref()
                .is_some_and(|w| w.focused && !w.minimized);

            let desired_priority = if policy.adaptive_foreground_background {
                if is_foreground {
                    policy.foreground_priority
                } else {
                    policy.background_priority
                }
            } else {
                policy.foreground_priority
            };

            let desired_eco_qos = policy.background_eco_qos
                && (!is_foreground || !policy.adaptive_foreground_background);

            let desired_affinity = policy
                .affinity_mask
                .and_then(|m| {
                    enforce_safe_affinity_mask(m, session.baseline.system_affinity_mask).ok()
                })
                .unwrap_or(session.baseline.original_affinity_mask);

            let desired = AppliedCpuState {
                priority: desired_priority,
                affinity_mask: desired_affinity,
                eco_qos: desired_eco_qos,
            };

            let prev = self.applied.get(key).cloned();
            if prev.as_ref() == Some(&desired) {
                continue;
            }

            let mut ok_all = true;
            if prev.as_ref().is_none_or(|p| p.priority != desired.priority)
                && self
                    .backend
                    .set_process_priority(&session.identity, desired.priority)
                    .is_err()
            {
                ok_all = false;
            }
            if prev
                .as_ref()
                .is_none_or(|p| p.affinity_mask != desired.affinity_mask)
                && self
                    .backend
                    .set_process_affinity(&session.identity, desired.affinity_mask)
                    .is_err()
            {
                ok_all = false;
            }
            if prev.as_ref().is_none_or(|p| p.eco_qos != desired.eco_qos)
                && self
                    .backend
                    .set_process_eco_qos(&session.identity, desired.eco_qos)
                    .is_err()
            {
                ok_all = false;
            }

            if ok_all {
                if let Some(ref mut m) = session.latest_metrics {
                    m.priority = desired.priority;
                    m.affinity_mask = desired.affinity_mask;
                    m.eco_qos_active = desired.eco_qos;
                }
                self.applied.insert(key.clone(), desired);
            }
        }
    }

    /// Restores the exact baseline CPU priority, affinity mask, and disables EcoQoS for a session.
    pub fn restore_session_baseline(
        &mut self,
        session: &mut ManagedSession,
    ) -> Result<(), AppError> {
        let orig_prio = session.baseline.original_priority;
        let orig_aff = session.baseline.original_affinity_mask;

        self.backend
            .set_process_priority(&session.identity, orig_prio)?;
        self.backend
            .set_process_affinity(&session.identity, orig_aff)?;
        let _ = self.backend.set_process_eco_qos(&session.identity, false);

        session.custom_cpu_policy = None;
        self.applied.remove(&session.session_key());

        if let Some(ref mut m) = session.latest_metrics {
            m.priority = orig_prio;
            m.affinity_mask = orig_aff;
            m.eco_qos_active = false;
        }

        self.logger.success(
            "CPU",
            format!(
                "Restored original CPU settings for {} (PID {}): priority={}, affinity=0x{:X}, EcoQoS=Off.",
                session.display_label(),
                session.identity.pid,
                orig_prio.label(),
                orig_aff
            ),
        );
        Ok(())
    }

    /// Summarizes the active resource policy label displayed in session tables.
    pub fn policy_summary_label(
        session: &ManagedSession,
        global_cpu: &CpuPolicy,
        global_mem: &crate::domain::MemoryPolicy,
    ) -> String {
        let cpu = session.custom_cpu_policy.as_ref().unwrap_or(global_cpu);
        let mem = session.custom_memory_policy.as_ref().unwrap_or(global_mem);

        let mut parts = Vec::new();
        if session.custom_cpu_policy.is_some() || session.custom_memory_policy.is_some() {
            parts.push("Custom".to_string());
        }
        if cpu.enabled {
            if cpu.adaptive_foreground_background {
                parts.push(format!(
                    "CPU:{}/{}",
                    cpu.foreground_priority.label(),
                    cpu.background_priority.label()
                ));
            } else {
                parts.push(format!("CPU:{}", cpu.foreground_priority.label()));
            }
            if cpu.background_eco_qos {
                parts.push("EcoQoS".to_string());
            }
        }
        if let Some(ref reason) = session.memory_policy_auto_suspended_reason {
            let _ = reason;
            parts.push("RAM:Auto-Suspended".to_string());
        } else if mem.auto_trim_enabled && !mem.manually_suspended {
            parts.push(format!("Trim>{}MB", mem.threshold_mb));
        }

        if parts.is_empty() {
            "Standard OS Default".to_string()
        } else {
            parts.join(" | ")
        }
    }
}
