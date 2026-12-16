use std::collections::HashSet;
use std::mem::size_of;

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetClassNameW, GetForegroundWindow, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    PostMessageW, SetForegroundWindow, SetWindowPos, SetWindowTextW, ShowWindow, GWL_EXSTYLE,
    GW_OWNER, HWND_NOTOPMOST, HWND_TOPMOST, SET_WINDOW_POS_FLAGS, SWP_NOACTIVATE,
    SWP_NOSENDCHANGING, SWP_NOZORDER, SW_MINIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE, WM_CLOSE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

use crate::domain::{AppError, MonitorDescriptor, WindowRect, WindowSnapshot};
use crate::platform::windows::handle::last_win32_error;

struct EnumWindowsCtx {
    target_pids: HashSet<u32>,
    foreground_hwnd: isize,
    results: Vec<WindowSnapshot>,
}

/// Enumerates top-level windows belonging to `pids`.
pub fn enumerate_windows_for_pids(pids: &[u32]) -> Result<Vec<WindowSnapshot>, AppError> {
    if pids.is_empty() {
        return Ok(Vec::new());
    }

    // SAFETY: `GetForegroundWindow` returns current desktop foreground HWND (or null).
    let fg = unsafe { GetForegroundWindow() }.0 as isize;

    let mut ctx = EnumWindowsCtx {
        target_pids: pids.iter().copied().collect(),
        foreground_hwnd: fg,
        results: Vec::new(),
    };

    // SAFETY: `ctx` lives on the stack for the entire synchronous `EnumWindows` invocation,
    // and `enum_windows_proc` casts `LPARAM` back to `&mut EnumWindowsCtx` exclusively on this thread.
    unsafe {
        let _ = EnumWindows(
            Some(enum_windows_proc),
            LPARAM((&mut ctx as *mut EnumWindowsCtx) as isize),
        );
    }

    ctx.results.sort_by_key(|w| (w.pid, w.hwnd));
    Ok(ctx.results)
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut EnumWindowsCtx);

    let mut win_pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
    if win_pid == 0 || !ctx.target_pids.contains(&win_pid) {
        return BOOL(1);
    }

    // Skip owned helper popups and tool windows so we only track genuine top-level client windows.
    let has_owner = GetWindow(hwnd, GW_OWNER)
        .map(|h| !h.0.is_null())
        .unwrap_or(false);
    if has_owner {
        return BOOL(1);
    }

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        return BOOL(1);
    }

    let visible = IsWindowVisible(hwnd).as_bool();
    if !visible {
        return BOOL(1);
    }

    let title_len = GetWindowTextLengthW(hwnd);
    let title = if title_len > 0 {
        let mut buf = vec![0u16; (title_len as usize) + 2];
        let copied = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..copied as usize])
    } else {
        String::new()
    };

    let mut class_buf = [0u16; 256];
    let class_len = GetClassNameW(hwnd, &mut class_buf);
    let class_name = String::from_utf16_lossy(&class_buf[..class_len as usize]);

    // Filter out hidden CTF/IME/MSCTFIME windows that share PIDs on Windows 10/11.
    let class_lower = class_name.to_ascii_lowercase();
    if class_lower == "ime" || class_lower.contains("msctfime") {
        return BOOL(1);
    }

    let mut rect = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rect);
    let win_rect = WindowRect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    };

    let minimized = IsIconic(hwnd).as_bool();
    let maximized = IsZoomed(hwnd).as_bool();
    // Skip zero-sized invisible message-only windows when not minimized.
    if !minimized && (win_rect.width() < 80 || win_rect.height() < 60) {
        return BOOL(1);
    }

    let responsive = !IsHungAppWindow(hwnd).as_bool();
    let always_on_top = (ex_style & WS_EX_TOPMOST.0) != 0;
    let monitor_device = query_window_monitor_device(hwnd);

    ctx.results.push(WindowSnapshot {
        hwnd: hwnd.0 as usize,
        pid: win_pid,
        title,
        class_name,
        visible,
        minimized,
        maximized,
        focused: (hwnd.0 as isize) == ctx.foreground_hwnd,
        always_on_top,
        responsive,
        rect: win_rect,
        monitor_device,
    });

    BOOL(1)
}

fn query_window_monitor_device(hwnd: HWND) -> Option<String> {
    // SAFETY: `MonitorFromWindow` and `GetMonitorInfoW` use valid `MONITORINFOEXW` size.
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if hmon.is_invalid() {
            return None;
        }
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(
            hmon,
            (&mut info as *mut MONITORINFOEXW).cast::<MONITORINFO>(),
        )
        .as_bool()
        {
            return None;
        }
        let nul = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        Some(String::from_utf16_lossy(&info.szDevice[..nul]))
    }
}

/// Enumerates all active physical monitors with bounds, taskbar-safe work area, and per-monitor DPI.
pub fn enumerate_monitors() -> Result<Vec<MonitorDescriptor>, AppError> {
    let mut list: Vec<MonitorDescriptor> = Vec::new();

    // SAFETY: `list` lives on the stack across synchronous `EnumDisplayMonitors`.
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(enum_monitors_proc),
            LPARAM((&mut list as *mut Vec<MonitorDescriptor>) as isize),
        );
    }

    list.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| a.bounds.left.cmp(&b.bounds.left))
            .then_with(|| a.bounds.top.cmp(&b.bounds.top))
    });

    for (idx, m) in list.iter_mut().enumerate() {
        let scale = m.scale_percent();
        let primary_tag = if m.is_primary { " [Primary]" } else { "" };
        m.friendly_name = format!(
            "Display {} ({}x{} @ {}%){}",
            idx + 1,
            m.bounds.width(),
            m.bounds.height(),
            scale,
            primary_tag
        );
    }

    Ok(list)
}

unsafe extern "system" fn enum_monitors_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<MonitorDescriptor>);

    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if !GetMonitorInfoW(
        hmon,
        (&mut info as *mut MONITORINFOEXW).cast::<MONITORINFO>(),
    )
    .as_bool()
    {
        return BOOL(1);
    }

    let nul = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    let device_id = String::from_utf16_lossy(&info.szDevice[..nul]);

    let mut dpi_x: u32 = 96;
    let mut dpi_y: u32 = 96;
    let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

    let b = info.monitorInfo.rcMonitor;
    let w = info.monitorInfo.rcWork;
    let is_primary = (info.monitorInfo.dwFlags & 1) != 0;

    list.push(MonitorDescriptor {
        device_id,
        friendly_name: String::new(),
        bounds: WindowRect {
            left: b.left,
            top: b.top,
            right: b.right,
            bottom: b.bottom,
        },
        work_area: WindowRect {
            left: w.left,
            top: w.top,
            right: w.right,
            bottom: w.bottom,
        },
        dpi_x: dpi_x.max(96),
        dpi_y: dpi_y.max(96),
        is_primary,
    });

    BOOL(1)
}

fn verify_hwnd_belongs_to_pid(hwnd_val: usize, expected_pid: u32) -> Result<HWND, AppError> {
    let hwnd = HWND(hwnd_val as *mut core::ffi::c_void);
    // SAFETY: `IsWindow` and `GetWindowThreadProcessId` safely validate arbitrary HWND values.
    unsafe {
        if !IsWindow(hwnd).as_bool() {
            return Err(AppError::WindowInvalidOrRecreated { hwnd: hwnd_val });
        }
        let mut actual_pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut actual_pid));
        if actual_pid != expected_pid {
            return Err(AppError::WindowInvalidOrRecreated { hwnd: hwnd_val });
        }
    }
    Ok(hwnd)
}

pub fn set_window_geometry(
    hwnd_val: usize,
    expected_pid: u32,
    rect: WindowRect,
    always_on_top: Option<bool>,
    activate: bool,
) -> Result<(), AppError> {
    let hwnd = verify_hwnd_belongs_to_pid(hwnd_val, expected_pid)?;

    // SAFETY: `hwnd` was verified live and owned by `expected_pid`.
    unsafe {
        if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
            let cmd = if activate {
                SW_RESTORE
            } else {
                SW_SHOWNOACTIVATE
            };
            let _ = ShowWindow(hwnd, cmd);
        }

        let mut flags: SET_WINDOW_POS_FLAGS = SWP_NOSENDCHANGING;
        if !activate {
            flags |= SWP_NOACTIVATE;
        }

        let insert_after = match always_on_top {
            Some(true) => HWND_TOPMOST,
            Some(false) => HWND_NOTOPMOST,
            None => {
                flags |= SWP_NOZORDER;
                HWND::default()
            }
        };

        SetWindowPos(
            hwnd,
            insert_after,
            rect.left,
            rect.top,
            rect.width().max(200),
            rect.height().max(150),
            flags,
        )
        .map_err(|_| last_win32_error("SetWindowPos"))?;
    }
    Ok(())
}

pub fn set_window_minimized(
    hwnd_val: usize,
    expected_pid: u32,
    minimize: bool,
) -> Result<(), AppError> {
    let hwnd = verify_hwnd_belongs_to_pid(hwnd_val, expected_pid)?;
    // SAFETY: `hwnd` verified live and owned by `expected_pid`. Uses `SW_SHOWNOACTIVATE` on restore
    // so batch restores never steal foreground focus unexpectedly.
    unsafe {
        let cmd = if minimize {
            SW_MINIMIZE
        } else {
            SW_SHOWNOACTIVATE
        };
        let _ = ShowWindow(hwnd, cmd);
    }
    Ok(())
}

pub fn focus_window(hwnd_val: usize, expected_pid: u32) -> Result<(), AppError> {
    let hwnd = verify_hwnd_belongs_to_pid(hwnd_val, expected_pid)?;
    // SAFETY: Triggered strictly by explicit user "Focus Window" action.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
    Ok(())
}

pub fn set_window_label(
    hwnd_val: usize,
    expected_pid: u32,
    new_title: &str,
) -> Result<(), AppError> {
    let hwnd = verify_hwnd_belongs_to_pid(hwnd_val, expected_pid)?;
    let mut wide: Vec<u16> = new_title.encode_utf16().collect();
    wide.push(0);
    // SAFETY: `wide` is null-terminated UTF-16 and `hwnd` is verified for `expected_pid`.
    unsafe {
        SetWindowTextW(hwnd, windows::core::PCWSTR(wide.as_ptr()))
            .map_err(|_| last_win32_error("SetWindowTextW"))?;
    }
    Ok(())
}

pub fn post_graceful_close(hwnd_val: usize, expected_pid: u32) -> Result<(), AppError> {
    let hwnd = verify_hwnd_belongs_to_pid(hwnd_val, expected_pid)?;
    // SAFETY: Posts standard `WM_CLOSE` message so Roblox shuts down cleanly.
    unsafe {
        PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0))
            .map_err(|_| last_win32_error("PostMessageW(WM_CLOSE)"))?;
    }
    Ok(())
}
