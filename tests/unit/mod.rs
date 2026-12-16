use std::collections::VecDeque;

use roblox_session_manager::app::{
    build_svg_sparkline, compute_affinity_preset_mask, format_bytes_mib, format_duration_hms,
};
use roblox_session_manager::config::GridLayoutMode;
use roblox_session_manager::domain::{
    CpuPriorityClass, MemoryPolicy, MonitorDescriptor, WindowRect,
};
use roblox_session_manager::window_manager::{
    calculate_layout_rects, compute_auto_grid_dimensions, resolve_target_monitor,
};

#[test]
fn unit_memory_policy_sanitization_clamps_bounds_and_hysteresis() {
    let raw = MemoryPolicy {
        auto_trim_enabled: true,
        threshold_mb: 100,   // below 256 minimum
        rearm_below_mb: 500, // invalidly >= threshold
        cooldown_secs: 5,    // below 30s safety minimum
        suspend_when_foreground: true,
        manually_suspended: false,
    };
    let clean = raw.sanitized();
    assert_eq!(clean.threshold_mb, 256);
    assert!(clean.rearm_below_mb < clean.threshold_mb);
    assert_eq!(clean.cooldown_secs, 30);
}

#[test]
fn unit_priority_class_excludes_realtime_on_any_index() {
    for idx in -10..20 {
        let p = CpuPriorityClass::from_index(idx);
        assert!(matches!(
            p,
            CpuPriorityClass::Idle
                | CpuPriorityClass::BelowNormal
                | CpuPriorityClass::Normal
                | CpuPriorityClass::AboveNormal
                | CpuPriorityClass::High
        ));
    }
}

#[test]
fn unit_auto_grid_and_overflow_custom_layout_dimensions() {
    let landscape = WindowRect::new(0, 0, 1920, 1040);
    let portrait = WindowRect::new(0, 0, 1080, 1880);

    assert_eq!(compute_auto_grid_dimensions(1, landscape), (1, 1));
    assert_eq!(compute_auto_grid_dimensions(2, landscape), (1, 2));
    assert_eq!(compute_auto_grid_dimensions(2, portrait), (2, 1));
    assert_eq!(compute_auto_grid_dimensions(4, landscape), (2, 2));
    assert_eq!(compute_auto_grid_dimensions(6, landscape), (2, 3));

    let mon_200dpi = MonitorDescriptor {
        device_id: "DISPLAY_4K".to_string(),
        friendly_name: "4K @ 200%".to_string(),
        bounds: WindowRect::new(0, 0, 3840, 2160),
        work_area: WindowRect::new(0, 0, 3840, 2064),
        dpi_x: 192,
        dpi_y: 192,
        is_primary: true,
    };

    // 5 windows in a 2x2 custom grid should place all 5 windows cleanly inside work_area
    let cfg = roblox_session_manager::config::WindowLayoutSettings {
        mode: GridLayoutMode::CustomRowsCols,
        custom_rows: 2,
        custom_cols: 2,
        ..Default::default()
    };
    let rects = calculate_layout_rects(5, &cfg, &mon_200dpi, &[None; 5]);
    assert_eq!(rects.len(), 5);
    for r in rects {
        assert!(r.left >= mon_200dpi.work_area.left);
        assert!(r.right <= mon_200dpi.work_area.right);
        assert!(r.bottom <= mon_200dpi.work_area.bottom);
    }

    // Empty monitor list falls back defensively without panic
    let (virtual_mon, warn) = resolve_target_monitor(&[], Some("MISSING")).unwrap();
    assert!(warn.is_some());
    assert!(virtual_mon.work_area.width() > 0);
}

#[test]
fn unit_sparkline_affinity_and_formatting_helpers() {
    let mut pts = VecDeque::new();
    assert_eq!(build_svg_sparkline(&pts, Some(100.0)), "M 0 96 L 300 96");
    pts.push_back(50.0);
    assert!(build_svg_sparkline(&pts, Some(100.0)).starts_with("M 0 "));
    pts.push_back(75.0);
    pts.push_back(25.0);
    let svg = build_svg_sparkline(&pts, Some(100.0));
    assert!(svg.contains(" L "));

    assert_eq!(compute_affinity_preset_mask(0x0FFF, 0), 0x0FFF);
    assert_eq!(compute_affinity_preset_mask(0x0FFF, 1), 0x0555);
    assert_eq!(compute_affinity_preset_mask(0x0FFF, 2).count_ones(), 6);

    assert_eq!(format_bytes_mib(1024 * 1024 * 512), "512.0 MiB");
    assert_eq!(format_duration_hms(3665), "1h 01m");
}
