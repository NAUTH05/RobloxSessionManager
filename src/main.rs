#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use roblox_session_manager::app::AppCoordinator;
use roblox_session_manager::config::ConfigStore;
use roblox_session_manager::logging::{init_tracing, ActivityLogger};
use roblox_session_manager::platform::PlatformBackend;

#[cfg(windows)]
fn create_native_backend() -> Arc<dyn PlatformBackend> {
    Arc::new(roblox_session_manager::platform::windows::WindowsPlatformBackend::new())
}

#[cfg(not(windows))]
fn create_native_backend() -> Arc<dyn PlatformBackend> {
    Arc::new(roblox_session_manager::platform::mock::MockPlatformBackend::new())
}

fn main() {
    let startup_t0 = Instant::now();
    init_tracing();

    let args: Vec<String> = std::env::args().collect();
    let data_dir = ConfigStore::default_user_data_dir();
    let store = ConfigStore::new(data_dir.join("config.json"));
    let logger = ActivityLogger::new(Some(data_dir.join("logs")));
    let backend = create_native_backend();

    // Optional deterministic self-benchmark CLI mode (`--benchmark-json [outfile]`)
    // used to measure genuine startup latency, working set, private bytes, and idle CPU on Windows.
    if let Some(pos) = args.iter().position(|a| a == "--benchmark-json") {
        let mut coord = AppCoordinator::new(backend.clone(), store, logger);
        let startup_ms = startup_t0.elapsed().as_secs_f64() * 1000.0;

        let mut cpu_samples = Vec::new();
        let mut ws_peak = 0u64;
        let mut ws_last = 0u64;
        let mut priv_last = 0u64;

        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(500));
            coord.tick_background();
            let snap = coord.build_ui_snapshot();
            let _ = snap.active_session_count_text;
            if let Ok(self_c) = backend.sample_manager_self_counters() {
                ws_last = self_c.working_set_bytes;
                priv_last = self_c.private_bytes;
                ws_peak = ws_peak.max(ws_last);
            }
            // Parse manager CPU from latest telemetry
            if let Ok(val) = snap
                .manager_usage_text
                .split('%')
                .next()
                .unwrap_or("0")
                .trim()
                .parse::<f64>()
            {
                cpu_samples.push(val);
            }
        }

        let avg_cpu = if cpu_samples.is_empty() {
            0.0
        } else {
            cpu_samples.iter().sum::<f64>() / (cpu_samples.len() as f64)
        };
        let peak_cpu = cpu_samples.into_iter().fold(0.0f64, f64::max);
        let hw = backend.query_system_info();

        let report = serde_json::json!({
            "startup_time_ms": (startup_ms * 100.0).round() / 100.0,
            "logical_processors": hw.logical_processors,
            "total_system_ram_bytes": hw.total_physical_memory_bytes,
            "running_as_standard_user": hw.running_as_standard_user,
            "detected_roblox_processes": coord.registry.total_count(),
            "detected_playable_windows": coord.registry.playable_count(),
            "active_sampling_interval_ms": coord.config.monitoring.active_interval_ms,
            "idle_discovery_interval_ms": coord.config.monitoring.idle_discovery_interval_ms,
            "avg_manager_cpu_percent": (avg_cpu * 1000.0).round() / 1000.0,
            "peak_manager_cpu_percent": (peak_cpu * 1000.0).round() / 1000.0,
            "working_set_bytes": ws_last,
            "working_set_mib": ((ws_last as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0,
            "peak_working_set_mib": ((ws_peak as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0,
            "private_bytes": priv_last,
            "private_mib": ((priv_last as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0
        });

        let formatted = serde_json::to_string_pretty(&report).unwrap_or_default();
        if let Some(out_path) = args.get(pos + 1) {
            let _ = std::fs::write(out_path, &formatted);
        } else {
            println!("{formatted}");
        }
        return;
    }

    if let Err(err) = roblox_session_manager::ui::run_desktop_app(backend, store, logger) {
        tracing::error!("Application exited with error: {}", err);
    }
}
