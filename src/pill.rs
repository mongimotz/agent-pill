//! The pill: a native layered window drawn with tiny-skia and the Windows
//! Segoe UI font.

use crate::providers;
use ab_glyph::{point, Font, FontVec, PxScale, ScaleFont};
use std::sync::OnceLock;
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

pub const TEXT_RGB: [u8; 3] = [0xf2, 0xf2, 0xf3];
pub const DIM_RGB: [u8; 3] = [0x8e, 0x8e, 0x93];
pub const WARN_RGB: [u8; 3] = [0xff, 0xb0, 0x20];
pub const TRACK_RGB: [u8; 3] = [0x2a, 0x2a, 0x2d];

pub fn provider_rgb(p: u8) -> [u8; 3] {
    providers::rgb(p)
}

/// One piece of the pill's content.
#[derive(Clone, Debug, PartialEq)]
pub enum Seg {
    Logo(u8),
    Text(String, [u8; 3]),
    Small(String, [u8; 3]),
    Gauge {
        provider: u8,
        primary_pct: u8,
        primary_warn: bool,
        secondary_pct: Option<u8>,
        secondary_warn: bool,
        live: bool,
        dimmed: bool,
    },
    Sep,
    /// The PC is kept awake.
    Awake,
    /// Dictation: microphone.
    Mic,
    /// Dictation: loudness per frequency band, low to high.
    Spectrum([u8; crate::mic::BANDS]),
    Warn,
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
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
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
fn draw_logo(pm: &mut Pixmap, p: u8, x: f32, cy: f32, size: f32, alpha: u8) {
    crate::logos::fill(pm, p, x, cy - size / 2.0, size, &paint(provider_rgb(p), alpha));
}

/// Draws a circular progress ring centred at `(cx, cy)` starting at 12 o'clock clockwise.
fn draw_ring(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, sw: f32, pct: u8, rgb: [u8; 3], alpha: u8) {
    let stroke = Stroke { width: sw, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
    if let Some(track) = PathBuilder::from_circle(cx, cy, r) {
        pm.stroke_path(&track, &paint(TRACK_RGB, 255), &stroke, Transform::identity(), None);
    }
    if pct == 0 {
        return;
    }
    if pct >= 100 {
        if let Some(full) = PathBuilder::from_circle(cx, cy, r) {
            pm.stroke_path(&full, &paint(rgb, alpha), &stroke, Transform::identity(), None);
        }
        return;
    }
    let sweep = std::f32::consts::TAU * (pct as f32 / 100.0);
    let steps = ((sweep / 0.08).ceil() as usize).max(6);
    let start = -std::f32::consts::FRAC_PI_2;
    let mut pb = PathBuilder::new();
    for i in 0..=steps {
        let a = start + sweep * (i as f32 / steps as f32);
        let (px, py) = (cx + r * a.cos(), cy + r * a.sin());
        if i == 0 {
            pb.move_to(px, py);
        } else {
            pb.line_to(px, py);
        }
    }
    if let Some(arc) = pb.finish() {
        pm.stroke_path(&arc, &paint(rgb, alpha), &stroke, Transform::identity(), None);
    }
}

/// Draws a crisp warning triangle (`⚠`) in its 24-unit design box, centred at `cy`.
fn draw_warn(pm: &mut Pixmap, x: f32, cy: f32, size: f32) {
    let y0 = cy - size / 2.0;
    let pt = |u: f32, v: f32| (x + u / 24.0 * size, y0 + v / 24.0 * size);
    let sw = (2.4 / 24.0 * size).max(1.0);
    let stroke = Stroke { width: sw, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
    let p = paint(WARN_RGB, 255);
    let mut tri = PathBuilder::new();
    let (ax, ay) = pt(12.0, 3.0);
    let (bx, by) = pt(22.0, 21.0);
    let (cx, cy_) = pt(2.0, 21.0);
    tri.move_to(ax, ay);
    tri.line_to(bx, by);
    tri.line_to(cx, cy_);
    tri.close();
    if let Some(path) = tri.finish() {
        pm.stroke_path(&path, &p, &stroke, Transform::identity(), None);
    }
    let mut stem = PathBuilder::new();
    let (sx0, sy0) = pt(12.0, 9.5);
    let (sx1, sy1) = pt(12.0, 14.5);
    stem.move_to(sx0, sy0);
    stem.line_to(sx1, sy1);
    if let Some(path) = stem.finish() {
        pm.stroke_path(&path, &p, &stroke, Transform::identity(), None);
    }
    let (dx, dy) = pt(12.0, 18.0);
    if let Some(dot) = PathBuilder::from_circle(dx, dy, (1.35 / 24.0 * size).max(0.8)) {
        pm.fill_path(&dot, &p, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_lines(pm: &mut Pixmap, icon: &[(&[(f32, f32)], bool)], x: f32, cy: f32, size: f32) {
    let k = size / 24.0;
    let stroke = Stroke { width: (2.0 * k).max(1.0), line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
    for &(pts, closed) in icon {
        let mut pb = PathBuilder::new();
        for (i, (u, v)) in pts.iter().enumerate() {
            let (px, py) = (x + u * k, cy - size / 2.0 + v * k);
            if i == 0 { pb.move_to(px, py) } else { pb.line_to(px, py) }
        }
        if closed {
            pb.close();
        }
        if let Some(path) = pb.finish() {
            pm.stroke_path(&path, &paint(TEXT_RGB, 255), &stroke, Transform::identity(), None);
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
    let baseline = |px: f32, center_y: f32| {
        let main = &fonts().main;
        let sf = main.as_scaled(em(main, px));
        center_y + (sf.ascent() + sf.descent()) / 2.0
    };
    let mut x = if matches!(segs.first(), Some(Seg::Gauge { .. })) { 7.0 * m.s } else { m.pad };
    let mut prev: Option<&Seg> = None;
    for seg in segs {
        x += match (prev, seg) {
            (None, _) => 0.0,
            (Some(Seg::Logo(_)), _) => 6.0 * m.s,
            (Some(Seg::Gauge { .. }), Seg::Sep) | (Some(Seg::Sep), Seg::Gauge { .. }) => 9.0 * m.s,
            (_, Seg::Sep) | (Some(Seg::Sep), _) => 10.0 * m.s,
            (Some(_), Seg::Small(..)) => 4.0 * m.s,
            _ => 8.0 * m.s,
        };
        match seg {
            Seg::Logo(p) => {
                if let Some(pm) = pm.as_deref_mut() {
                    draw_logo(pm, *p, x, cy, m.logo, 255);
                }
                x += m.logo;
            }
            Seg::Text(t, c) => x += text(pm.as_deref_mut(), t, x, baseline(m.big, cy), m.big, *c),
            Seg::Small(t, c) => x += text(pm.as_deref_mut(), t, x, baseline(m.small, cy), m.small, *c),
            Seg::Gauge { provider, primary_pct, primary_warn, secondary_pct, secondary_warn, live, dimmed } => {
                let ring_box = 24.0 * m.s;
                let ring_r = (10.5 * m.s).min((h - 6.0 * m.s) / 2.0).max(6.0 * m.s);
                let ring_sw = (2.2 * m.s).max(1.4);
                let prov_rgb = provider_rgb(*provider);
                let ring_rgb = if *primary_warn { WARN_RGB } else { prov_rgb };
                let alpha = if *dimmed { 150 } else { 255 };
                let cx = x + ring_box / 2.0;
                if let Some(pm) = pm.as_deref_mut() {
                    draw_ring(pm, cx, cy, ring_r, ring_sw, *primary_pct, ring_rgb, alpha);
                    let logo_sz = (ring_r * 1.12).min(11.5 * m.s);
                    draw_logo(pm, *provider, cx - logo_sz / 2.0, cy, logo_sz, alpha);
                }
                x += ring_box + 5.0 * m.s;

                let has_bar = secondary_pct.is_some();
                let px = if has_bar { 12.0 * m.s } else { m.big };
                let label = format!("{primary_pct}%");
                let num_rgb = if *primary_warn {
                    WARN_RGB
                } else if *dimmed {
                    DIM_RGB
                } else if *live {
                    prov_rgb
                } else {
                    TEXT_RGB
                };
                let any_warn = *primary_warn || *secondary_warn;
                let warn_sz = 10.5 * m.s;
                let warn_w = if any_warn { warn_sz + 3.0 * m.s } else { 0.0 };
                let num_w = text(None, &label, 0.0, 0.0, px, num_rgb);
                let col_w = (warn_w + num_w).max(26.0 * m.s);
                let text_cy = if has_bar { cy - 3.6 * m.s } else { cy };
                let warn_cy = if has_bar { cy - 2.8 * m.s } else { cy };
                if let Some(pm) = pm.as_deref_mut() {
                    if any_warn {
                        draw_warn(pm, x, warn_cy, warn_sz);
                    }
                    text(Some(pm), &label, x + warn_w, baseline(px, text_cy), px, num_rgb);
                    if let Some(sec_pct) = *secondary_pct {
                        let bar_h = (3.0 * m.s).max(2.0);
                        let bar_y = (cy + 5.2 * m.s).min(h - bar_h - 4.0 * m.s);
                        let r = bar_h / 2.0;
                        if let Some(tr) = rounded(x, bar_y, col_w, bar_h, r) {
                            pm.fill_path(&tr, &paint(TRACK_RGB, 255), FillRule::Winding, Transform::identity(), None);
                        }
                        if sec_pct > 0 {
                            let fw = (col_w * sec_pct as f32 / 100.0).max(bar_h).min(col_w);
                            let bar_rgb = if *secondary_warn { WARN_RGB } else { prov_rgb };
                            let bar_alpha = if *secondary_warn { 255 } else if *dimmed { 140 } else { 230 };
                            if let Some(fl) = rounded(x, bar_y, fw, bar_h, r) {
                                pm.fill_path(&fl, &paint(bar_rgb, bar_alpha), FillRule::Winding, Transform::identity(), None);
                            }
                        }
                    }
                }
                x += col_w;
            }
            Seg::Awake => {
                if let Some(pm) = pm.as_deref_mut() {
                    draw_lines(pm, &crate::look::CUP, x, cy, m.logo);
                }
                x += m.logo;
            }
            Seg::Mic => {
                if let Some(pm) = pm.as_deref_mut() {
                    draw_lines(pm, &crate::look::MIC, x, cy, m.logo);
                }
                x += m.logo;
            }
            Seg::Spectrum(bands) => {
                let (bw, gap) = (2.5 * m.s, 2.0 * m.s);
                let max = (18.0 * m.s).min(h - 8.0 * m.s).max(bw);
                for v in bands {
                    if let Some(pm) = pm.as_deref_mut() {
                        let bh = bw + (max - bw) * *v as f32 / 255.0;
                        if let Some(bar) = rounded(x, cy - bh / 2.0, bw, bh, bw / 2.0) {
                            pm.fill_path(&bar, &paint(TEXT_RGB, 255), FillRule::Winding, Transform::identity(), None);
                        }
                    }
                    x += bw + gap;
                }
                x -= gap;
            }
            Seg::Warn => {
                if let Some(pm) = pm.as_deref_mut() {
                    draw_warn(pm, x, cy, m.logo);
                }
                x += m.logo;
            }
            Seg::Sep => {
                let sw = m.s.round().max(1.0);
                if let Some(pm) = pm.as_deref_mut() {
                    let r = tiny_skia::Rect::from_xywh(x.round(), (cy - 6.0 * m.s).round(), sw, (12.0 * m.s).round());
                    if let Some(r) = r {
                        pm.fill_rect(r, &paint([0x3a, 0x3a, 0x3d], 255), Transform::identity(), None);
                    }
                }
                x += sw;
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
    // Inset by half the rounded stroke width so HiDPI borders never clip on the straight edges.
    let sw = m.s.round().max(1.0);
    let inset = sw * 0.5;
    if let Some(bg) = rounded(inset, inset, wf - 2.0 * inset, hf - 2.0 * inset, (hf - 2.0 * inset) / 2.0) {
        pm.fill_path(&bg, &paint([0, 0, 0], 255), FillRule::Winding, Transform::identity(), None);
        let stroke = Stroke { width: sw, ..Stroke::default() };
        pm.stroke_path(&bg, &paint([0x28, 0x28, 0x2b], 255), &stroke, Transform::identity(), None);
    }
    layout(Some(&mut pm), segs, m, hf);
    Some(pm)
}

/// The pill as an image at 100 % scale (for `--screenshots`).
#[cfg(feature = "screenshots")]
pub fn image(segs: &[Seg], h: u32) -> Option<Pixmap> {
    let m = metrics(1.0);
    render(segs, layout(None, segs, &m, h as f32).ceil() as u32, h, &m)
}

// ---------------------------------------------------------------- window

#[cfg(windows)]
mod win {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use windows::core::w;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::*;

    struct PillDib {
        dc: HDC,
        bmp: HBITMAP,
        old: HGDIOBJ,
        bits: *mut u8,
        w: i32,
        h: i32,
    }

    impl PillDib {
        unsafe fn new(w: i32, h: i32) -> Option<PillDib> {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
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
            let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bmp.into());
            Some(PillDib { dc, bmp, old, bits: bits as *mut u8, w, h })
        }
    }

    impl Drop for PillDib {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.dc, self.old);
                let _ = DeleteObject(self.bmp.into());
                let _ = DeleteDC(self.dc);
            }
        }
    }

    struct Last {
        segs: Vec<Seg>,
        scale_bits: u64,
        width: u32,
        rect: (i32, i32, u32, u32),
        shown: bool,
        ticks: u32,
        dib: Option<PillDib>,
    }
    static mut LAST: Option<Last> = None;

    const TICK_MS: u32 = 150;
    const FAST_MS: u32 = 33;
    static INTERVAL: AtomicU32 = AtomicU32::new(TICK_MS);

    #[allow(static_mut_refs)]
    unsafe fn tick(hwnd: HWND) {
        let Some(host) = HOST.get() else { return };
        let scale = GetDpiForWindow(hwnd) as f64 / 96.0;
        let eff_scale = if scale > 0.0 { scale } else { 1.0 };
        let scale_bits = eff_scale.to_bits();
        let m = metrics(eff_scale);
        let segs = host.segments();
        // the spectrum needs more frames than the rest
        let interval = if segs.iter().any(|s| matches!(s, Seg::Spectrum(_))) { FAST_MS } else { TICK_MS };
        if INTERVAL.swap(interval, Relaxed) != interval {
            SetTimer(Some(hwnd), 1, interval, None);
        }
        let last = LAST.get_or_insert(Last { segs: vec![], scale_bits: 0, width: 0, rect: (0, 0, 0, 0), shown: false, ticks: 0, dib: None });
        last.ticks = last.ticks.wrapping_add(1);
        let w = if segs == last.segs && scale_bits == last.scale_bits && last.width > 0 {
            last.width
        } else {
            layout(None, &segs, &m, 30.0).ceil() as u32
        };
        let place = host.place(w, m.s as f64);
        let Some((x, y, h)) = place else {
            if last.shown {
                let _ = ShowWindow(hwnd, SW_HIDE);
                last.shown = false;
            }
            return;
        };
        let owner = host.owner();
        if owner != 0 && GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT) != owner {
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner);
        }
        let rect = (x, y, w, h);
        if segs != last.segs || scale_bits != last.scale_bits || rect != last.rect || !last.shown {
            if let Some(pm) = render(&segs, w, h, &m) {
                present(hwnd, &mut last.dib, &pm, x, y);
            }
            last.segs = segs;
            last.scale_bits = scale_bits;
            last.width = w;
            last.rect = rect;
        }
        if !last.shown {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            last.shown = true;
        }
        if last.ticks % 10 == 0 {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    unsafe fn present(hwnd: HWND, slot: &mut Option<PillDib>, pm: &Pixmap, x: i32, y: i32) {
        let (w, h) = (pm.width() as i32, pm.height() as i32);
        if slot.as_ref().is_none_or(|d| d.w != w || d.h != h) {
            *slot = PillDib::new(w, h);
        }
        let Some(dib) = slot.as_mut() else { return };
        let dst = std::slice::from_raw_parts_mut(dib.bits, (w * h * 4) as usize);
        for (d, s) in dst.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
        let screen = GetDC(None);
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let _ = UpdateLayeredWindow(
            hwnd, Some(screen), Some(&POINT { x, y }), Some(&SIZE { cx: w, cy: h }), Some(dib.dc), Some(&POINT { x: 0, y: 0 }),
            COLORREF(0), Some(&blend), ULW_ALPHA,
        );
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
            let class = w!("AgentPillPill");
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
                class, w!("Agent Pill"), WS_POPUP, 0, 0, 1, 1, None, None, Some(module.into()), None,
            ).ok()?;
            SetTimer(Some(hwnd), 1, TICK_MS, None);
            tick(hwnd);
            Some(hwnd)
        }
    }
}

#[cfg(windows)]
pub use win::create;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_gauge_segments_across_states() {
        let segs = vec![
            Seg::Gauge { provider: 3, primary_pct: 74, primary_warn: false, secondary_pct: Some(88), secondary_warn: false, live: false, dimmed: false },
            Seg::Sep,
            Seg::Gauge { provider: 0, primary_pct: 100, primary_warn: false, secondary_pct: Some(40), secondary_warn: true, live: false, dimmed: true },
            Seg::Sep,
            Seg::Gauge { provider: 1, primary_pct: 14, primary_warn: true, secondary_pct: Some(0), secondary_warn: false, live: false, dimmed: false },
            Seg::Sep,
            Seg::Gauge { provider: 2, primary_pct: 50, primary_warn: false, secondary_pct: None, secondary_warn: false, live: true, dimmed: false },
            Seg::Awake,
            Seg::Mic,
            Seg::Spectrum([0, 60, 255, 120, 30, 90, 200, 10, 0]),
            Seg::Warn,
        ];
        for scale in [1.0, 1.5, 2.0] {
            let m = metrics(scale);
            let h = (36.0 * scale).round() as u32;
            let w = layout(None, &segs, &m, 30.0).ceil() as u32;
            assert!(w > h * 3);
            let pm = render(&segs, w, h, &m).expect("render failed");
            assert_eq!((pm.width(), pm.height()), (w, h));
        }
    }
}
