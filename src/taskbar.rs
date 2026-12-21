//! Finds the Windows taskbar, its tray area and its monitor.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[cfg(windows)]
mod imp {
    use super::Rect;
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
    use windows::Win32::UI::WindowsAndMessaging::*;

    fn rect(h: HWND) -> Option<Rect> {
        let mut r = RECT::default();
        unsafe { GetWindowRect(h, &mut r).ok()? };
        Some(Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom })
    }

    pub fn taskbar() -> Option<(isize, Rect, Option<Rect>)> {
        unsafe {
            let tb = FindWindowW(w!("Shell_TrayWnd"), None).ok()?;
            let tray = FindWindowExW(Some(tb), None, w!("TrayNotifyWnd"), None).ok().and_then(rect);
            Some((tb.0 as isize, rect(tb)?, tray))
        }
    }

    /// The monitor that holds the taskbar.
    pub fn primary_screen() -> Rect {
        unsafe {
            let tb = FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or_default();
            let mon = MonitorFromWindow(tb, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let r = mi.rcMonitor;
            Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
        }
    }

    /// True while a fullscreen window covers the monitor with the taskbar.
    pub fn fullscreen_app(screen: Rect) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.0.is_null() {
                return false;
            }
            let mut buf = [0u16; 64];
            let n = GetClassNameW(fg, &mut buf);
            let class = String::from_utf16_lossy(&buf[..n as usize]);
            if class == "WorkerW" || class == "Progman" || class == "Shell_TrayWnd" {
                return false;
            }
            match rect(fg) {
                Some(r) => r.left <= screen.left && r.top <= screen.top && r.right >= screen.right && r.bottom >= screen.bottom,
                None => false,
            }
        }
    }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(not(windows))]
pub fn taskbar() -> Option<(isize, Rect, Option<Rect>)> {
    None
}
#[cfg(not(windows))]
pub fn primary_screen() -> Rect {
    Rect::default()
}
#[cfg(not(windows))]
pub fn fullscreen_app(_: Rect) -> bool {
    false
}
