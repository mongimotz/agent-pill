//! Win32 windows that show egui: input goes in as egui events, egui's shapes
//! are painted directly into a persistent BGRA DIB section by `gfx` and copied
//! to the window with zero per-frame allocations or channel swizzling.

use crate::gfx::{CanvasMut, Raster};
use egui::{CursorIcon, Event, Key, Modifiers, PointerButton, Pos2, Rect, Vec2};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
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
const WM_MOUSEHWHEEL: u32 = 0x020E;

/// Premultiplied BGRA background for the Settings window (#1c1c1e).
pub const BG_SETTINGS: [u8; 4] = [0x1e, 0x1c, 0x1c, 0xff];

/// Persistent Win32 32-bit BGRA DIB backbuffer owned by a window.
struct Dib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut [u8; 4],
    w: usize,
    h: usize,
}

impl Dib {
    fn new(w: usize, h: usize) -> Option<Dib> {
        let (w, h) = (w.max(1), h.max(1));
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bmp.into());
            Some(Dib { dc, bmp, old, bits: bits as *mut [u8; 4], w, h })
        }
    }

    fn pixels_mut(&mut self) -> &mut [[u8; 4]] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.w * self.h) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Persistent warm egui context + texture rasteriser (avoids reloading fonts and atlas on every panel open).
pub struct WarmUi {
    pub ctx: egui::Context,
    pub raster: Raster,
}

impl WarmUi {
    pub fn new() -> WarmUi {
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts());
        ctx.all_styles_mut(|s| {
            s.animation_time = 0.0;
            s.visuals = egui::Visuals::dark();
        });
        WarmUi { ctx, raster: Raster::default() }
    }
}

pub struct Win {
    pub hwnd: HWND,
    pub ctx: egui::Context,
    raster: Raster,
    dib: Option<Dib>,
    events: Vec<Event>,
    mods: Modifiers,
    pub ppp: f32,
    pub layered: bool,
    /// size in pixels
    pub w: u32,
    pub h: u32,
    /// height of a layered window in points, from the last frame
    shown: Option<f32>,
    cursor: CursorIcon,
    start: Instant,
    last_present: Instant,
    tracking: bool,
    capture_count: u8,
    held_primary: bool,
    held_secondary: bool,
    last_pos: Pos2,
    pub focused: bool,
    /// a frame is wanted at or after this instant
    pub due: Option<Instant>,
}

/// Fonts loaded once per process: Segoe UI, semibold, bold, and symbol fallback.
pub fn fonts() -> egui::FontDefinitions {
    static CACHE: OnceLock<egui::FontDefinitions> = OnceLock::new();
    CACHE
        .get_or_init(|| {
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
            let have = [
                add("segoe", "segoeui.ttf"),
                add("segoe-sb", "seguisb.ttf"),
                add("segoe-b", "segoeuib.ttf"),
                add("symbol", "seguisym.ttf"),
            ];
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
        })
        .clone()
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
    /// Creates a new Win32 window, optionally reusing a warm `egui::Context` and `Raster`.
    pub fn new(layered: bool, title: &str, w: f32, h: f32, owner: Option<HWND>, warm: Option<WarmUi>) -> Option<Win> {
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
            let reused = warm.is_some();
            let warm = warm.unwrap_or_else(WarmUi::new);
            let (pw, ph) = ((w * ppp) as u32, (h * ppp) as u32);
            if !layered {
                let dark: i32 = 1;
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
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
            let now = Instant::now();
            let mut win = Win {
                hwnd,
                ctx: warm.ctx,
                raster: warm.raster,
                dib: None,
                events: if reused { vec![Event::PointerGone] } else { vec![] },
                mods: Modifiers::default(),
                ppp,
                layered,
                w: pw.max(1),
                h: ph.max(1),
                shown: None,
                cursor: CursorIcon::Default,
                start: now,
                last_present: now - Duration::from_secs(1),
                tracking: false,
                capture_count: 0,
                held_primary: false,
                held_secondary: false,
                last_pos: Pos2::ZERO,
                focused: false,
                due: Some(now),
            };
            if !layered {
                win.client_size();
            }
            Some(win)
        }
    }

    pub fn client_size(&mut self) {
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

    pub fn want_frame_paced(&mut self) {
        let next = self.last_present + Duration::from_millis(8);
        let now = Instant::now();
        let target = if next > now { next } else { now };
        self.due = Some(match self.due {
            Some(existing) if existing < target => existing,
            _ => target,
        });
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

    /// Feeds a window message to egui. Returns `(used, immediate)` where `immediate`
    /// requests a synchronous draw (clicks/keys) vs frame-paced coalescing (mouse moves).
    pub fn input(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> (bool, bool) {
        self.mods = Win::modifiers();
        let mods = self.mods;
        match msg {
            WM_MOUSEMOVE => {
                if !self.tracking {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: self.hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut t);
                    }
                    self.tracking = true;
                }
                let pos = self.pos(lp);
                self.last_pos = pos;
                // Coalesce consecutive pointer moves so high-polling mice don't queue stale moves.
                if let Some(Event::PointerMoved(last)) = self.events.last_mut() {
                    *last = pos;
                } else {
                    self.events.push(Event::PointerMoved(pos));
                }
                let more_input = unsafe { (GetQueueStatus(QS_INPUT) >> 16) != 0 };
                if more_input {
                    self.want_frame_paced();
                    return (true, false);
                }
                self.want_frame_paced();
                let ready_now = self.due.is_some_and(|d| d <= Instant::now());
                return (true, ready_now);
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                self.events.push(Event::PointerGone);
                self.want_frame();
                return (true, true);
            }
            WM_CAPTURECHANGED => {
                if self.capture_count > 0 || self.held_primary || self.held_secondary {
                    self.capture_count = 0;
                    if self.held_primary {
                        self.held_primary = false;
                        self.events.push(Event::PointerButton {
                            pos: self.last_pos,
                            button: PointerButton::Primary,
                            pressed: false,
                            modifiers: mods,
                        });
                    }
                    if self.held_secondary {
                        self.held_secondary = false;
                        self.events.push(Event::PointerButton {
                            pos: self.last_pos,
                            button: PointerButton::Secondary,
                            pressed: false,
                            modifiers: mods,
                        });
                    }
                    self.events.push(Event::PointerGone);
                    self.want_frame();
                }
                return (true, true);
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP => {
                let pressed = msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN;
                let button = if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONUP { PointerButton::Primary } else { PointerButton::Secondary };
                let pos = self.pos(lp);
                self.last_pos = pos;
                if button == PointerButton::Primary {
                    self.held_primary = pressed;
                } else {
                    self.held_secondary = pressed;
                }
                unsafe {
                    if pressed {
                        if self.capture_count == 0 {
                            SetCapture(self.hwnd);
                        }
                        self.capture_count = self.capture_count.saturating_add(1);
                    } else {
                        self.capture_count = self.capture_count.saturating_sub(1);
                        if self.capture_count == 0 {
                            let _ = ReleaseCapture();
                        }
                    }
                }
                self.events.push(Event::PointerButton { pos, button, pressed, modifiers: mods });
                self.want_frame();
                return (true, true);
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let d = ((wp.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
                let delta = if msg == WM_MOUSEWHEEL { Vec2::new(0.0, d * 50.0) } else { Vec2::new(-d * 50.0, 0.0) };
                self.events.push(Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: mods,
                });
                self.want_frame();
                return (true, true);
            }
            WM_CHAR => {
                let c = char::from_u32(wp.0 as u32).unwrap_or('\0');
                if c < ' ' || c == '\u{7f}' || mods.ctrl {
                    return (true, false);
                }
                self.events.push(Event::Text(c.to_string()));
                self.want_frame();
                return (true, true);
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
                        return (false, false);
                    }
                };
                self.events.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: mods });
                self.want_frame();
                return (true, true);
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                self.focused = msg == WM_SETFOCUS;
                self.events.push(Event::WindowFocused(self.focused));
                self.want_frame();
                return (true, true);
            }
            WM_SIZE if !self.layered => {
                self.client_size();
                self.want_frame();
                return (true, true);
            }
            WM_SETCURSOR => {
                if (lp.0 & 0xffff) as u32 != HTCLIENT {
                    return (false, false);
                }
                let id = match self.cursor {
                    CursorIcon::PointingHand | CursorIcon::Grab | CursorIcon::Grabbing => IDC_HAND,
                    CursorIcon::Text => IDC_IBEAM,
                    CursorIcon::ResizeNwSe => IDC_SIZENWSE,
                    CursorIcon::ResizeHorizontal => IDC_SIZEWE,
                    CursorIcon::ResizeVertical => IDC_SIZENS,
                    CursorIcon::Move | CursorIcon::AllScroll => IDC_SIZEALL,
                    _ => IDC_ARROW,
                };
                unsafe {
                    SetCursor(LoadCursorW(None, id).ok());
                }
                return (true, false);
            }
            _ => (false, false),
        }
    }

    /// Runs one egui pass with `ui` and draws directly into the persistent DIB backbuffer.
    pub fn frame(
        &mut self,
        mut ui: impl FnMut(&mut egui::Ui) -> f32,
        place: impl FnOnce(u32) -> (i32, i32),
    ) {
        let mut size = self.size_points();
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
        let mut out = self.ctx.run_ui(input, |root| content = ui(root));
        self.raster.update(&mut out.textures_delta);
        self.cursor = out.platform_output.cursor_icon;
        for c in &out.platform_output.commands {
            if let egui::OutputCommand::CopyText(t) = c {
                set_clipboard_text(t);
            }
        }
        let shown_h = if self.layered {
            ((content * self.ppp).ceil() as u32).clamp(1, self.h)
        } else {
            self.h
        };
        // Keep the layered panel DIB at full room height so content height changes never reallocate it.
        let alloc_w = self.w as usize;
        let alloc_h = self.h as usize;
        if self.dib.as_ref().is_none_or(|d| d.w != alloc_w || d.h != alloc_h) {
            self.dib = Dib::new(alloc_w, alloc_h);
        }
        if let Some(dib) = self.dib.as_mut() {
            let fill = if self.layered { [0; 4] } else { BG_SETTINGS };
            let dib_w = dib.w;
            let active_h = (shown_h as usize).min(dib.h);
            let active_px = &mut dib.pixels_mut()[..dib_w * active_h];
            active_px.fill(fill);
            let mut canvas = CanvasMut { w: dib_w, h: active_h, px: active_px };
            self.raster.paint_shapes(&self.ctx, out.shapes, out.pixels_per_point, &mut canvas);
        }
        let at = if self.layered { Some(place(shown_h)) } else { None };
        self.present(at, shown_h);
        self.last_present = Instant::now();
        let delay = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .unwrap_or(Duration::MAX);
        self.due = if delay < Duration::from_secs(3600) {
            Some(Instant::now() + delay.max(Duration::from_millis(8)))
        } else {
            None
        };
        if self.layered {
            let grew = self.shown.is_some_and(|prev| content > prev + 0.5);
            self.shown = Some(content);
            if grew {
                // Re-run right away so egui's screen_rect expands to the new height without waiting 1 s.
                self.want_frame();
            }
        }
    }

    fn present(&self, at: Option<(i32, i32)>, shown_h: u32) {
        let Some(dib) = &self.dib else { return };
        let (w, h) = (dib.w as i32, (shown_h as i32).min(dib.h as i32));
        unsafe {
            if self.layered {
                let screen = GetDC(None);
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let pos = at.map(|(x, y)| POINT { x, y });
                let _ = UpdateLayeredWindow(
                    self.hwnd,
                    Some(screen),
                    pos.as_ref().map(|p| p as *const _),
                    Some(&SIZE { cx: w, cy: h }),
                    Some(dib.dc),
                    Some(&POINT { x: 0, y: 0 }),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                ReleaseDC(None, screen);
            } else {
                let wdc = GetDC(Some(self.hwnd));
                let _ = BitBlt(wdc, 0, 0, w, h, Some(dib.dc), 0, 0, SRCCOPY);
                ReleaseDC(Some(self.hwnd), wdc);
            }
        }
    }

    /// Repaints a normal window from the persistent DIB backbuffer (WM_PAINT).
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

    /// Destroys the Win32 window and returns its warm `egui::Context` + `Raster` for reuse.
    pub fn destroy_into_warm(self) -> WarmUi {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        WarmUi { ctx: self.ctx, raster: self.raster }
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
