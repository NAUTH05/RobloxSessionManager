use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;

use crate::config::MonitoringPreferences;
use crate::domain::{
    AggregateTelemetry, ProcessMetricsSample, SessionClassification, SessionLifecycleState,
};
use crate::platform::PlatformBackend;
use crate::sessions::ManagedSession;

#[derive(Debug, Clone, Copy)]
struct PreviousCpuSample {
    cpu_100ns: u64,
    wall_100ns: u64,
}

/// Computes normalized CPU usage percentage (`0.0..=100.0`) across `logical_processors`.
pub fn calculate_normalized_cpu_percent(
    prev_cpu_100ns: u64,
    curr_cpu_100ns: u64,
    prev_wall_100ns: u64,
    curr_wall_100ns: u64,
    logical_processors: u32,
) -> f32 {
    if curr_wall_100ns <= prev_wall_100ns || curr_cpu_100ns < prev_cpu_100ns {
        return 0.0;
    }
    let delta_cpu = (curr_cpu_100ns - prev_cpu_100ns) as f64;
    let delta_wall = (curr_wall_100ns - prev_wall_100ns) as f64;
    let cores = (logical_processors.max(1)) as f64;
    let pct = (delta_cpu / (delta_wall * cores)) * 100.0;
    if !pct.is_finite() {
        0.0
    } else {
        (pct as f32).clamp(0.0, 100.0)
    }
}

/// Adaptive polling cadence selector:
/// - No Roblox processes running -> `idle_discovery_interval_ms` (and GPU counters hibernated)
/// - Manager UI minimized -> `minimized_interval_ms`
/// - Active visible monitoring -> `active_interval_ms`
pub fn compute_adaptive_poll_interval(
    prefs: &MonitoringPreferences,
    tracked_process_count: usize,
    ui_minimized: bool,
) -> Duration {
    let ms = if tracked_process_count == 0 {
        prefs.idle_discovery_interval_ms
    } else if ui_minimized {
        prefs.minimized_interval_ms
    } else {
        prefs.active_interval_ms
    };
    Duration::from_millis(ms.max(500))
}

pub struct PerformanceMonitor {
    backend: Arc<dyn PlatformBackend>,
    prev_proc_cpu: HashMap<String, PreviousCpuSample>,
    prev_self_cpu: Option<PreviousCpuSample>,
    pub aggregate_cpu_history: VecDeque<f32>,
    pub aggregate_ram_mb_history: VecDeque<f32>,
}

impl PerformanceMonitor {
    pub fn new(backend: Arc<dyn PlatformBackend>) -> Self {
        Self {
            backend,
            prev_proc_cpu: HashMap::new(),
            prev_self_cpu: None,
            aggregate_cpu_history: VecDeque::with_capacity(120),
            aggregate_ram_mb_history: VecDeque::with_capacity(120),
        }
    }

    /// Samples all live tracked Roblox sessions + manager self-metrics and produces
    /// separated aggregate telemetry. Automatically cleans up stale counter baselines.
    pub fn sample_all(
        &mut self,
        sessions: &mut std::collections::BTreeMap<String, ManagedSession>,
        prefs: &MonitoringPreferences,
        ui_minimized: bool,
        eco_qos_states: &HashMap<String, bool>,
    ) -> AggregateTelemetry {
        let hw = self.backend.query_system_info();
        let poll_dur = compute_adaptive_poll_interval(prefs, sessions.len(), ui_minimized);

        // Clean stale CPU baselines for exited sessions
        let live_keys: HashSet<String> = sessions.keys().cloned().collect();
        self.prev_proc_cpu.retain(|k, _| live_keys.contains(k));

        // Sample manager's own resource consumption
        let (manager_cpu, manager_ws, manager_priv) =
            match self.backend.sample_manager_self_counters() {
                Ok(self_raw) => {
                    let cpu = if let Some(prev) = self.prev_self_cpu {
                        calculate_normalized_cpu_percent(
                            prev.cpu_100ns,
                            self_raw.cpu_kernel_plus_user_100ns,
                            prev.wall_100ns,
                            self_raw.wall_clock_100ns,
                            hw.logical_processors,
                        )
                    } else {
                        0.0
                    };
                    self.prev_self_cpu = Some(PreviousCpuSample {
                        cpu_100ns: self_raw.cpu_kernel_plus_user_100ns,
                        wall_100ns: self_raw.wall_clock_100ns,
                    });
                    (cpu, self_raw.working_set_bytes, self_raw.private_bytes)
                }
                Err(_) => (0.0, 0, 0),
            };

        if sessions.is_empty() {
            self.backend.notify_zero_sessions();
            push_bounded(&mut self.aggregate_cpu_history, 0.0, prefs.history_points);
            push_bounded(
                &mut self.aggregate_ram_mb_history,
                0.0,
                prefs.history_points,
            );
            return AggregateTelemetry {
                active_playable_sessions: 0,
                background_helper_processes: 0,
                roblox_total_cpu_percent: 0.0,
                roblox_total_working_set_bytes: 0,
                roblox_total_private_bytes: 0,
                roblox_total_gpu_percent: None,
                manager_cpu_percent: manager_cpu,
                manager_working_set_bytes: manager_ws,
                manager_private_bytes: manager_priv,
                system_memory_load_percent: hw.memory_load_percent,
                system_total_phys_bytes: hw.total_physical_memory_bytes,
                system_avail_phys_bytes: hw.available_physical_memory_bytes,
                sampling_interval_ms: poll_dur.as_millis() as u64,
                gpu_counter_available: false,
            };
        }

        let pids: Vec<u32> = sessions.values().map(|s| s.identity.pid).collect();
        let gpu_map = if prefs.enable_gpu_counters && !ui_minimized {
            self.backend.sample_gpu_utilization_by_pid(&pids)
        } else {
            if !prefs.enable_gpu_counters {
                self.backend.notify_zero_sessions();
            }
            None
        };

        let mut playable_count = 0usize;
        let mut helper_count = 0usize;
        let mut total_cpu = 0.0f32;
        let mut total_ws = 0u64;
        let mut total_priv = 0u64;
        let mut total_gpu: Option<f32> = None;

        let now_utc = Utc::now();

        for (key, session) in sessions.iter_mut() {
            if session.classification == SessionClassification::PlayableWindow {
                playable_count += 1;
            } else {
                helper_count += 1;
            }

            let Ok(raw) = self.backend.sample_process_counters(&session.identity) else {
                continue;
            };

            let cpu_pct = if let Some(prev) = self.prev_proc_cpu.get(key) {
                calculate_normalized_cpu_percent(
                    prev.cpu_100ns,
                    raw.cpu_kernel_plus_user_100ns,
                    prev.wall_100ns,
                    raw.wall_clock_100ns,
                    hw.logical_processors,
                )
            } else {
                0.0
            };

            self.prev_proc_cpu.insert(
                key.clone(),
                PreviousCpuSample {
                    cpu_100ns: raw.cpu_kernel_plus_user_100ns,
                    wall_100ns: raw.wall_clock_100ns,
                },
            );

            let gpu_pct = gpu_map
                .as_ref()
                .and_then(|m| m.get(&session.identity.pid).copied());
            if let Some(g) = gpu_pct {
                total_gpu = Some((total_gpu.unwrap_or(0.0) + g).clamp(0.0, 100.0));
            }

            let uptime_secs = raw
                .wall_clock_100ns
                .saturating_sub(session.identity.creation_time_100ns)
                / 10_000_000;

            let (win_vis, win_min, win_foc, win_resp) = match session.primary_window.as_ref() {
                Some(w) => (w.visible, w.minimized, w.focused, w.responsive),
                None => (false, false, false, true),
            };

            if !win_resp && session.classification == SessionClassification::PlayableWindow {
                session.state = SessionLifecycleState::NotResponding;
            }

            let eco_active = eco_qos_states.get(key).copied().unwrap_or(false);

            let sample = ProcessMetricsSample {
                timestamp_utc: now_utc,
                cpu_percent: cpu_pct,
                working_set_bytes: raw.working_set_bytes,
                private_bytes: raw.private_bytes,
                gpu_percent: gpu_pct,
                uptime_secs,
                priority: raw.priority,
                affinity_mask: raw.process_affinity_mask,
                eco_qos_active: eco_active,
                window_visible: win_vis,
                window_minimized: win_min,
                window_focused: win_foc,
                responsive: win_resp,
            };

            total_cpu = (total_cpu + cpu_pct).clamp(0.0, 100.0);
            total_ws = total_ws.saturating_add(raw.working_set_bytes);
            total_priv = total_priv.saturating_add(raw.private_bytes);

            let ws_mb = raw.working_set_bytes as f32 / (1024.0 * 1024.0);
            push_bounded(&mut session.cpu_history, cpu_pct, prefs.history_points);
            push_bounded(
                &mut session.working_set_mb_history,
                ws_mb,
                prefs.history_points,
            );
            session.latest_metrics = Some(sample);
        }

        let total_ws_mb = total_ws as f32 / (1024.0 * 1024.0);
        push_bounded(
            &mut self.aggregate_cpu_history,
            total_cpu,
            prefs.history_points,
        );
        push_bounded(
            &mut self.aggregate_ram_mb_history,
            total_ws_mb,
            prefs.history_points,
        );

        AggregateTelemetry {
            active_playable_sessions: playable_count,
            background_helper_processes: helper_count,
            roblox_total_cpu_percent: total_cpu,
            roblox_total_working_set_bytes: total_ws,
            roblox_total_private_bytes: total_priv,
            roblox_total_gpu_percent: total_gpu,
            manager_cpu_percent: manager_cpu,
            manager_working_set_bytes: manager_ws,
            manager_private_bytes: manager_priv,
            system_memory_load_percent: hw.memory_load_percent,
            system_total_phys_bytes: hw.total_physical_memory_bytes,
            system_avail_phys_bytes: hw.available_physical_memory_bytes,
            sampling_interval_ms: poll_dur.as_millis() as u64,
            gpu_counter_available: gpu_map.is_some(),
        }
    }
}

fn push_bounded(buf: &mut VecDeque<f32>, val: f32, cap: usize) {
    let max_len = cap.max(10);
    while buf.len() >= max_len {
        buf.pop_front();
    }
    buf.push_back(val);
}
