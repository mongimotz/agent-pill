//! The pill: a native layered window drawn with tiny-skia and the Windows
//! Segoe UI font.

use ab_glyph::{point, Font, FontVec, PxScale, ScaleFont};
use std::sync::OnceLock;
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

pub const CLAUDE_RGB: [u8; 3] = [0xd9, 0x77, 0x57];
pub const CODEX_RGB: [u8; 3] = [0x7f, 0x8c, 0xff];
pub const OPENCODE_RGB: [u8; 3] = [0x3f, 0xb6, 0xa8];
pub const TEXT_RGB: [u8; 3] = [0xf2, 0xf2, 0xf3];
pub const DIM_RGB: [u8; 3] = [0x8e, 0x8e, 0x93];

pub fn provider_rgb(p: u8) -> [u8; 3] {
    [CLAUDE_RGB, CODEX_RGB, OPENCODE_RGB][p as usize % 3]
}

/// One piece of the pill's content.
#[derive(Clone, Debug, PartialEq)]
pub enum Seg {
    Logo(u8),
    Text(String, [u8; 3]),
    Small(String, [u8; 3]),
    Sep,
}

/// What the app tells the pill.
pub trait Host: Send + Sync + 'static {
    fn segments(&self) -> Vec<Seg>;
    /// Position and height for a pill of this width; None hides it.
    fn place(&self, width: u32, scale: f64) -> Option<(i32, i32, u32)>;
    fn owner(&self) -> isize;
    fn click(&self);
    fn right_click(&self);
}

static HOST: OnceLock<Box<dyn Host>> = OnceLock::new();

struct Fonts {
    main: FontVec,
    symbol: Option<FontVec>,
}

fn fonts() -> &'static Fonts {
    static F: OnceLock<Fonts> = OnceLock::new();
    F.get_or_init(|| {
        let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()) + "\\Fonts\\";
        let load = |n: &str| std::fs::read(format!("{dir}{n}")).ok().and_then(|b| FontVec::try_from_vec(b).ok());
        Fonts {
            main: load("seguisb.ttf").or_else(|| load("segoeui.ttf")).expect("Segoe UI font missing"),
            symbol: load("seguisym.ttf"),
        }
    })
}

// ---------------------------------------------------------------- drawing

fn paint(rgb: [u8; 3], alpha: u8) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(rgb[0], rgb[1], rgb[2], alpha);
    p.anti_alias = true;
    p
}

fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Draws a logo from its 24-unit design box.
fn draw_logo(pm: &mut Pixmap, p: u8, x: f32, cy: f32, size: f32) {
    let t = Transform::from_scale(size / 24.0, size / 24.0).post_translate(x, cy - size / 2.0);
    let col = paint(provider_rgb(p), 255);
    let stroke = Stroke { width: 2.2, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
    let poly = |pts: &[(f32, f32)], close: bool| {
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0].0, pts[0].1);
        for &(a, b) in &pts[1..] {
            pb.line_to(a, b);
        }
        if close {
            pb.close();
        }
        pb.finish()
    };
    match p {
        0 => {
            let star = [
                (12.0, 1.5), (13.9, 8.6), (20.8, 6.0), (15.9, 11.6), (20.8, 17.2), (13.9, 14.6),
                (12.0, 22.5), (10.1, 15.4), (3.2, 18.0), (8.1, 12.4), (3.2, 6.8), (10.1, 9.4),
            ];
            if let Some(path) = poly(&star, true) {
                pm.fill_path(&path, &col, FillRule::Winding, t, None);
            }
        }
        1 => {
            for pts in [&[(8.0, 7.0), (3.0, 12.0), (8.0, 17.0)][..], &[(16.0, 7.0), (21.0, 12.0), (16.0, 17.0)], &[(13.5, 4.5), (10.5, 19.5)]] {
                if let Some(path) = poly(pts, false) {
                    pm.stroke_path(&path, &col, &stroke, t, None);
                }
            }
        }
        _ => {
            if let Some(path) = rounded(3.0, 4.0, 18.0, 16.0, 3.0) {
                pm.stroke_path(&path, &col, &stroke, t, None);
            }
            for pts in [&[(7.5, 10.0), (10.5, 12.5), (7.5, 15.0)][..], &[(13.0, 15.0), (17.0, 15.0)]] {
                if let Some(path) = poly(pts, false) {
                    pm.stroke_path(&path, &col, &stroke, t, None);
                }
            }
        }
    }
}

/// Scale for a CSS-like font size: ab_glyph measures ascent to descent, CSS the em square.
fn em(font: &FontVec, px: f32) -> PxScale {
    let upem = font.units_per_em().unwrap_or(2048.0);
    PxScale::from(px * font.height_unscaled() / upem)
}

/// Width of a text run, or draws it when a pixmap is given.
fn text(pm: Option<&mut Pixmap>, s: &str, x: f32, baseline: f32, px: f32, rgb: [u8; 3]) -> f32 {
    let f = fonts();
    let mut pen = x;
    let mut pm = pm;
    for c in s.chars() {
        let use_symbol = f.main.glyph_id(c).0 == 0 && f.symbol.as_ref().is_some_and(|s| s.glyph_id(c).0 != 0);
        let font: &FontVec = if use_symbol { f.symbol.as_ref().unwrap() } else { &f.main };
        let scale = em(font, px);
        let sf = font.as_scaled(scale);
        let id = font.glyph_id(c);
        if let Some(pm) = pm.as_deref_mut() {
            let glyph = id.with_scale_and_position(scale, point(pen, baseline));
            if let Some(out) = font.outline_glyph(glyph) {
                let b = out.px_bounds();
                let (w, h) = (pm.width() as i32, pm.height() as i32);
                let data = pm.data_mut();
                out.draw(|gx, gy, cov| {
                    let (px_, py_) = (b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32);
                    if px_ < 0 || py_ < 0 || px_ >= w || py_ >= h {
                        return;
                    }
                    let i = ((py_ * w + px_) * 4) as usize;
                    let a = cov.clamp(0.0, 1.0);
                    for k in 0..3 {
                        data[i + k] = (rgb[k] as f32 * a + data[i + k] as f32 * (1.0 - a)).round() as u8;
                    }
                    data[i + 3] = (255.0 * a + data[i + 3] as f32 * (1.0 - a)).round() as u8;
                });
            }
        }
        pen += sf.h_advance(id);
    }
    pen - x
}

struct Metrics {
    s: f32,
    pad: f32,
    logo: f32,
    big: f32,
    small: f32,
}

/// Lays out the segments; draws them when a pixmap is given. Returns the width.
fn layout(mut pm: Option<&mut Pixmap>, segs: &[Seg], m: &Metrics, h: f32) -> f32 {
    let cy = h / 2.0;
    let baseline = |px: f32| {
        let main = &fonts().main;
        let sf = main.as_scaled(em(main, px));
        cy + (sf.ascent() + sf.descent()) / 2.0
    };
    let mut x = m.pad;
    let mut prev: Option<&Seg> = None;
    for seg in segs {
        x += match (prev, seg) {
            (None, _) => 0.0,
            (Some(Seg::Logo(_)), _) => 6.0 * m.s,
            (_, Seg::Sep) | (Some(Seg::Sep), _) => 10.0 * m.s,
            (Some(_), Seg::Small(..)) => 4.0 * m.s,
            _ => 8.0 * m.s,
        };
        match seg {
            Seg::Logo(p) => {
                if let Some(pm) = pm.as_deref_mut() {
                    draw_logo(pm, *p, x, cy, m.logo);
                }
                x += m.logo;
            }
            Seg::Text(t, c) => x += text(pm.as_deref_mut(), t, x, baseline(m.big), m.big, *c),
            Seg::Small(t, c) => x += text(pm.as_deref_mut(), t, x, baseline(m.small), m.small, *c),
            Seg::Sep => {
                if let Some(pm) = pm.as_deref_mut() {
                    let r = tiny_skia::Rect::from_xywh(x, cy - 6.0 * m.s, m.s.max(1.0), 12.0 * m.s);
                    if let Some(r) = r {
                        pm.fill_rect(r, &paint([0x3a, 0x3a, 0x3d], 255), Transform::identity(), None);
                    }
                }
                x += m.s.max(1.0);
            }
        }
        prev = Some(seg);
    }
    x + m.pad
}

fn metrics(scale: f64) -> Metrics {
    let s = scale as f32;
    Metrics { s, pad: 12.0 * s, logo: 14.0 * s, big: 13.0 * s, small: 11.0 * s }
}

fn render(segs: &[Seg], w: u32, h: u32, m: &Metrics) -> Option<Pixmap> {
    let mut pm = Pixmap::new(w, h)?;
    let (wf, hf) = (w as f32, h as f32);
    if let Some(bg) = rounded(0.5, 0.5, wf - 1.0, hf - 1.0, (hf - 1.0) / 2.0) {
        pm.fill_path(&bg, &paint([0, 0, 0], 255), FillRule::Winding, Transform::identity(), None);
        let stroke = Stroke { width: m.s.max(1.0), ..Stroke::default() };
        pm.stroke_path(&bg, &paint([0x2c, 0x2c, 0x2f], 255), &stroke, Transform::identity(), None);
    }
    layout(Some(&mut pm), segs, m, hf);
    Some(pm)
}

// ---------------------------------------------------------------- window

#[cfg(windows)]
mod win {
    use super::*;
    use windows::core::w;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::*;

    struct Last {
        segs: Vec<Seg>,
        width: u32,
        rect: (i32, i32, u32, u32),
        shown: bool,
        ticks: u32,
    }
    static mut LAST: Option<Last> = None;

    #[allow(static_mut_refs)]
    unsafe fn tick(hwnd: HWND) {
        let Some(host) = HOST.get() else { return };
        let scale = GetDpiForWindow(hwnd) as f64 / 96.0;
        let m = metrics(if scale > 0.0 { scale } else { 1.0 });
        let segs = host.segments();
        let last = LAST.get_or_insert(Last { segs: vec![], width: 0, rect: (0, 0, 0, 0), shown: false, ticks: 0 });
        last.ticks = last.ticks.wrapping_add(1);
        let w = if segs == last.segs && last.width > 0 { last.width } else { layout(None, &segs, &m, 30.0).ceil() as u32 };
        let place = host.place(w, m.s as f64);
        let Some((x, y, h)) = place else {
            if last.shown {
                let _ = ShowWindow(hwnd, SW_HIDE);
                last.shown = false;
            }
            return;
        };
        // the owner keeps the pill above the taskbar
        let owner = host.owner();
        if owner != 0 && GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT) != owner {
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner);
        }
        let rect = (x, y, w, h);
        if segs != last.segs || rect != last.rect || !last.shown {
            if let Some(pm) = render(&segs, w, h, &m) {
                present(hwnd, &pm, x, y);
            }
            last.segs = segs;
            last.width = w;
            last.rect = rect;
        }
        if !last.shown {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            last.shown = true;
        }
        // stay above windows that took the top since (every 1.5 s)
        if last.ticks % 10 == 0 {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Copies the pixmap (premultiplied RGBA) into a DIB and hands it to the layered window.
    unsafe fn present(hwnd: HWND, pm: &Pixmap, x: i32, y: i32) {
        let (w, h) = (pm.width() as i32, pm.height() as i32);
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
            for (d, s) in dst.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
            let old = SelectObject(dc, bmp.into());
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let _ = UpdateLayeredWindow(
                hwnd, Some(screen), Some(&POINT { x, y }), Some(&SIZE { cx: w, cy: h }), Some(dc), Some(&POINT { x: 0, y: 0 }),
                COLORREF(0), Some(&blend), ULW_ALPHA,
            );
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_TIMER => {
                tick(hwnd);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if let Some(h) = HOST.get() {
                    h.click();
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                if let Some(h) = HOST.get() {
                    h.right_click();
                }
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    /// Creates the pill window on the calling thread, which must run a message loop.
    pub fn create(host: Box<dyn Host>) -> Option<HWND> {
        let _ = HOST.set(host);
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            let class = w!("AgentIslandPill");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: module.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class, w!("Agent Island"), WS_POPUP, 0, 0, 1, 1, None, None, Some(module.into()), None,
            ).ok()?;
            // position every 150 ms (follows a sliding taskbar); content changes at most once a second
            SetTimer(Some(hwnd), 1, 150, None);
            tick(hwnd);
            Some(hwnd)
        }
    }
}

#[cfg(windows)]
pub use win::create;
