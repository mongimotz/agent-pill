//! Win32 windows that show egui: input goes in as egui events, egui's output
//! is drawn by `gfx` and copied to the window. The panel is a layered window
//! (rounded, transparent corners); the settings are a normal window.

use crate::gfx::{Canvas, Raster};
use egui::{CursorIcon, Event, Key, Modifiers, PointerButton, Pos2, Rect, Vec2};
use std::sync::Arc;
use std::time::Instant;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_MOUSELEAVE: u32 = 0x02A3;

pub const BG_SETTINGS: [u8; 4] = [0x1c, 0x1c, 0x1e, 0xff];

pub struct Win {
    pub hwnd: HWND,
    pub ctx: egui::Context,
    raster: Raster,
    events: Vec<Event>,
    mods: Modifiers,
    pub ppp: f32,
    pub layered: bool,
    /// size in pixels
    pub w: u32,
    pub h: u32,
    /// height of a layered window in points, from the last frame
    shown: Option<f32>,
    canvas: Canvas,
    cursor: CursorIcon,
    start: Instant,
    tracking: bool,
    pub focused: bool,
    /// a frame is wanted at or after this instant
    pub due: Option<Instant>,
}

/// Fonts like the old web pages: Segoe UI, semibold and bold as named families.
pub fn fonts() -> egui::FontDefinitions {
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()) + "\\Fonts\\";
    let mut defs = egui::FontDefinitions::default();
    let fallback: Vec<String> = defs.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    let mut add = |name: &str, file: &str| -> bool {
        match std::fs::read(format!("{dir}{file}")) {
            Ok(b) => {
                defs.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(b)));
                true
            }
            Err(_) => false,
        }
    };
    let have = [add("segoe", "segoeui.ttf"), add("segoe-sb", "seguisb.ttf"), add("segoe-b", "segoeuib.ttf"), add("symbol", "seguisym.ttf")];
    let fam = |first: &str, ok: bool| -> Vec<String> {
        let mut v = vec![];
        if ok {
            v.push(first.to_string());
        } else if have[0] {
            v.push("segoe".into());
        }
        if have[3] {
            v.push("symbol".into());
        }
        v.extend(fallback.iter().cloned());
        v
    };
    defs.families.insert(egui::FontFamily::Proportional, fam("segoe", have[0]));
    defs.families.insert(egui::FontFamily::Name("sb".into()), fam("segoe-sb", have[1]));
    defs.families.insert(egui::FontFamily::Name("b".into()), fam("segoe-b", have[2]));
    defs
}

pub fn sb(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("sb".into()))
}
pub fn bold(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("b".into()))
}
pub fn reg(size: f32) -> egui::FontId {
    egui::FontId::proportional(size)
}

fn class_name(layered: bool) -> PCWSTR {
    if layered { w!("AgentPillPanel") } else { w!("AgentPillSettings") }
}

pub fn register(proc: WNDPROC) {
    unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        let icon = LoadIconW(Some(module.into()), PCWSTR(1 as _)).unwrap_or_default();
        for layered in [true, false] {
            let wc = WNDCLASSW {
                lpfnWndProc: proc,
                hInstance: module.into(),
                lpszClassName: class_name(layered),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hIcon: icon,
                ..Default::default()
            };
            RegisterClassW(&wc);
        }
    }
}

impl Win {
    /// `w`, `h` in points for the settings window; the panel is sized on each frame.
    pub fn new(layered: bool, title: &str, w: f32, h: f32, owner: Option<HWND>) -> Option<Win> {
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
            let (ex, style) = if layered {
                (WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST, WS_POPUP)
            } else {
                (WINDOW_EX_STYLE(0), WS_OVERLAPPEDWINDOW)
            };
            let hwnd = CreateWindowExW(
                ex, class_name(layered), PCWSTR(title.as_ptr()), style,
                CW_USEDEFAULT, CW_USEDEFAULT, 100, 100, owner, None, Some(module.into()), None,
            ).ok()?;
            let dpi = GetDpiForWindow(hwnd);
            let ppp = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
            let ctx = egui::Context::default();
            ctx.set_fonts(fonts());
            ctx.all_styles_mut(|s| {
                s.animation_time = 0.0;
                s.visuals = egui::Visuals::dark();
            });
            let (pw, ph) = ((w * ppp) as u32, (h * ppp) as u32);
            if !layered {
                let dark: i32 = 1;
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
                // centred on the monitor of the cursor
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
                let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                let _ = GetMonitorInfoW(mon, &mut mi);
                let wa = mi.rcWork;
                let mut r = RECT { left: 0, top: 0, right: pw as i32, bottom: ph as i32 };
                let _ = windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi(&mut r, style, false, ex, dpi);
                let (ow, oh) = ((r.right - r.left).min(wa.right - wa.left), (r.bottom - r.top).min(wa.bottom - wa.top));
                let x = wa.left + (wa.right - wa.left - ow) / 2;
                let y = wa.top + (wa.bottom - wa.top - oh) / 2;
                let _ = SetWindowPos(hwnd, None, x, y, ow, oh, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            let mut win = Win {
                hwnd,
                ctx,
                raster: Raster::default(),
                events: vec![],
                mods: Modifiers::default(),
                ppp,
                layered,
                w: pw.max(1),
                h: ph.max(1),
                shown: None,
                canvas: Canvas::new(1, 1, [0; 4]),
                cursor: CursorIcon::Default,
                start: Instant::now(),
                tracking: false,
                focused: false,
                due: Some(Instant::now()),
            };
            if !layered {
                win.client_size();
            }
            Some(win)
        }
    }

    fn client_size(&mut self) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
        }
        self.w = (r.right - r.left).max(1) as u32;
        self.h = (r.bottom - r.top).max(1) as u32;
    }

    pub fn size_points(&self) -> Vec2 {
        Vec2::new(self.w as f32 / self.ppp, self.h as f32 / self.ppp)
    }

    pub fn want_frame(&mut self) {
        self.due = Some(Instant::now());
    }

    fn pos(&self, lp: LPARAM) -> Pos2 {
        let x = (lp.0 & 0xffff) as i16 as f32;
        let y = ((lp.0 >> 16) & 0xffff) as i16 as f32;
        Pos2::new(x / self.ppp, y / self.ppp)
    }

    fn modifiers() -> Modifiers {
        unsafe {
            let down = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
            let ctrl = down(VK_CONTROL);
            Modifiers { alt: down(VK_MENU), ctrl, shift: down(VK_SHIFT), mac_cmd: false, command: ctrl }
        }
    }

    /// Feeds a window message to egui. Returns true when it was used.
    pub fn input(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
        self.mods = Win::modifiers();
        let mods = self.mods;
        let ev = match msg {
            WM_MOUSEMOVE => {
                if !self.tracking {
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
                    unsafe {
                        let _ = TrackMouseEvent(&mut t);
                    }
                    self.tracking = true;
                }
                Event::PointerMoved(self.pos(lp))
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                Event::PointerGone
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP => {
                let pressed = msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN;
                unsafe {
                    if pressed {
                        SetCapture(self.hwnd);
                    } else {
                        let _ = ReleaseCapture();
                    }
                }
                let button = if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONUP { PointerButton::Primary } else { PointerButton::Secondary };
                Event::PointerButton { pos: self.pos(lp), button, pressed, modifiers: mods }
            }
            WM_MOUSEWHEEL => {
                let d = ((wp.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, d * 50.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: mods,
                }
            }
            WM_CHAR => {
                let c = char::from_u32(wp.0 as u32).unwrap_or('\0');
                if c < ' ' || c == '\u{7f}' || mods.ctrl {
                    return true;
                }
                Event::Text(c.to_string())
            }
            WM_KEYDOWN | WM_KEYUP => {
                let pressed = msg == WM_KEYDOWN;
                let vk = wp.0 as u16;
                if pressed && mods.ctrl {
                    match vk {
                        0x43 => self.events.push(Event::Copy),
                        0x58 => self.events.push(Event::Cut),
                        0x56 => {
                            if let Some(t) = clipboard_text() {
                                self.events.push(Event::Paste(t));
                            }
                        }
                        _ => {}
                    }
                }
                let key = match VIRTUAL_KEY(vk) {
                    VK_BACK => Key::Backspace,
                    VK_DELETE => Key::Delete,
                    VK_RETURN => Key::Enter,
                    VK_ESCAPE => Key::Escape,
                    VK_TAB => Key::Tab,
                    VK_LEFT => Key::ArrowLeft,
                    VK_RIGHT => Key::ArrowRight,
                    VK_UP => Key::ArrowUp,
                    VK_DOWN => Key::ArrowDown,
                    VK_HOME => Key::Home,
                    VK_END => Key::End,
                    v if v.0 == 0x41 => Key::A,
                    v if v.0 == 0x5A => Key::Z,
                    _ => {
                        if vk == VK_CONTROL.0 || vk == VK_SHIFT.0 || vk == VK_MENU.0 {
                            self.events.push(Event::ModifiersChanged(mods));
                            self.want_frame();
                        }
                        return false;
                    }
                };
                Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: mods }
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                self.focused = msg == WM_SETFOCUS;
                Event::WindowFocused(self.focused)
            }
            WM_SIZE if !self.layered => {
                self.client_size();
                self.want_frame();
                return true;
            }
            WM_SETCURSOR => {
                // only inside the client area; the frame keeps its own cursors
                if (lp.0 & 0xffff) as u32 != HTCLIENT {
                    return false;
                }
                let id = match self.cursor {
                    CursorIcon::PointingHand | CursorIcon::Grab | CursorIcon::Grabbing => IDC_HAND,
                    CursorIcon::Text => IDC_IBEAM,
                    CursorIcon::Move | CursorIcon::AllScroll => IDC_SIZEALL,
                    _ => IDC_ARROW,
                };
                unsafe {
                    SetCursor(LoadCursorW(None, id).ok());
                }
                return true;
            }
            _ => return false,
        };
        self.events.push(ev);
        self.want_frame();
        true
    }

    /// Runs one egui pass with `ui` and draws the result. `ui` returns the
    /// height its content needs (points); a layered window is cut to it and
    /// placed where `place` says (screen pixels, given the height in pixels).
    pub fn frame(&mut self, mut ui: impl FnMut(&mut egui::Ui) -> f32, place: impl FnOnce(u32) -> (i32, i32)) {
        let mut size = self.size_points();
        // egui keeps tooltips inside this area, so it must end where the window is cut
        if let Some(h) = self.shown {
            size.y = size.y.min(h);
        }
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            time: Some(self.start.elapsed().as_secs_f64()),
            events: std::mem::take(&mut self.events),
            focused: self.focused || self.layered,
            ..Default::default()
        };
        if let Some(v) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            v.native_pixels_per_point = Some(self.ppp);
            v.focused = Some(self.focused);
        }
        let mut content = size.y;
        let out = self.ctx.run_ui(input, |root| content = ui(root));
        self.raster.update(&out.textures_delta);
        self.cursor = out.platform_output.cursor_icon;
        for c in &out.platform_output.commands {
            if let egui::OutputCommand::CopyText(t) = c {
                set_clipboard_text(t);
            }
        }
        let prims = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        let fill = if self.layered { [0; 4] } else { BG_SETTINGS };
        if self.canvas.w != self.w as usize || self.canvas.h != self.h as usize {
            self.canvas = Canvas::new(self.w as usize, self.h as usize, fill);
        } else {
            self.canvas.px.fill(fill);
        }
        self.raster.paint(&prims, out.pixels_per_point, &mut self.canvas);
        let shown_h = if self.layered { ((content * self.ppp).ceil() as u32).clamp(1, self.h) } else { self.h };
        let at = if self.layered { Some(place(shown_h)) } else { None };
        self.present(at, shown_h);
        let delay = out.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay).unwrap_or(std::time::Duration::MAX);
        self.due = if delay < std::time::Duration::from_secs(3600) {
            Some(Instant::now() + delay.max(std::time::Duration::from_millis(16)))
        } else {
            None
        };
        if self.layered && self.shown != Some(content) {
            self.shown = Some(content);
            self.want_frame();
        }
    }

    fn present(&self, at: Option<(i32, i32)>, shown_h: u32) {
        let (w, h) = (self.canvas.w as i32, (shown_h as i32).min(self.canvas.h as i32));
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            if let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
                for (d, s) in dst.chunks_exact_mut(4).zip(self.canvas.px.iter()) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = s[3];
                }
                let old = SelectObject(dc, bmp.into());
                if self.layered {
                    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
                    let pos = at.map(|(x, y)| POINT { x, y });
                    let _ = UpdateLayeredWindow(
                        self.hwnd, Some(screen), pos.as_ref().map(|p| p as *const _), Some(&SIZE { cx: w, cy: h }), Some(dc),
                        Some(&POINT { x: 0, y: 0 }), COLORREF(0), Some(&blend), ULW_ALPHA,
                    );
                } else {
                    let wdc = GetDC(Some(self.hwnd));
                    let _ = BitBlt(wdc, 0, 0, w, h, Some(dc), 0, 0, SRCCOPY);
                    ReleaseDC(Some(self.hwnd), wdc);
                }
                SelectObject(dc, old);
                let _ = DeleteObject(bmp.into());
            }
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
        }
    }

    /// Repaints a normal window from the last frame (WM_PAINT).
    pub fn paint_again(&self) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(self.hwnd, &mut ps);
            let _ = EndPaint(self.hwnd, &ps);
        }
        if !self.layered {
            self.present(None, self.h);
        }
    }

    pub fn destroy(&self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn clipboard_text() -> Option<String> {
    unsafe {
        OpenClipboard(None).ok()?;
        let mut out = None;
        if let Ok(h) = GetClipboardData(13 /* CF_UNICODETEXT */) {
            let p = GlobalLock(windows::Win32::Foundation::HGLOBAL(h.0)) as *const u16;
            if !p.is_null() {
                let mut n = 0;
                while *p.add(n) != 0 {
                    n += 1;
                }
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)));
                let _ = GlobalUnlock(windows::Win32::Foundation::HGLOBAL(h.0));
            }
        }
        let _ = CloseClipboard();
        out
    }
}

fn set_clipboard_text(t: &str) {
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        let wide: Vec<u16> = t.encode_utf16().chain([0]).collect();
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(h);
                let _ = SetClipboardData(13, Some(windows::Win32::Foundation::HANDLE(h.0)));
            }
        }
        let _ = CloseClipboard();
    }
}
