//! Shared look: design tokens (spacing & concentric corner radii), colours,
//! number formats, limit helpers, logos and icons.

use crate::providers::{self, N};
use crate::settings::Settings;
use crate::usage::LimitWindow;
use egui::epaint::{CircleShape, PathShape, PathStroke};
use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2};

// ---------------------------------------------------------------- spacing & radius tokens (pt)
// Concentric rule: R_inner = R_outer - pad.
pub const PANEL_PAD: f32 = 12.0;
pub const GRID_GAP: f32 = 10.0;
pub const CARD_PAD_X: f32 = 14.0;
pub const CARD_PAD_Y: f32 = 12.0;

pub const R_PANEL: f32 = 26.0;         // outer panel & Settings island preview (14 + 12)
pub const R_CARD: f32 = 14.0;          // panel cards, preview tiles, Settings groups
pub const R_CONTROL: f32 = 8.0;        // buttons, inputs, tracks, icon tiles
pub const R_CONTROL_INNER: f32 = 6.0;  // segmented / awake thumb (8 - 2)
pub const R_CELL: f32 = 2.5;           // activity heatmap cells

// ---------------------------------------------------------------- colours

pub const TEXT: Color32 = Color32::from_rgb(0xf2, 0xf2, 0xf3);
pub const DIM: Color32 = Color32::from_rgb(0x8e, 0x8e, 0x93);
pub const CARD: Color32 = Color32::from_rgb(0x16, 0x16, 0x18);
pub const TRACK: Color32 = Color32::from_rgb(0x2a, 0x2a, 0x2d);
pub const BORDER: Color32 = Color32::from_rgb(0x28, 0x28, 0x2b);
pub const WARN: Color32 = Color32::from_rgb(0xff, 0xb0, 0x20);
pub const BLUE: Color32 = Color32::from_rgb(0x0a, 0x84, 0xff);

pub fn provider_color(p: u8) -> Color32 {
    providers::color(p)
}

pub fn provider_name(p: u8) -> &'static str {
    providers::name(p)
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

// ---------------------------------------------------------------- formats

pub fn clock(ms: i64) -> String {
    let s = (ms / 1000).max(0);
    let (h, m, r) = (s / 3600, s % 3600 / 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{r:02}") } else { format!("{m}:{r:02}") }
}

pub fn until(ms: i64) -> String {
    let min = ((ms as f64) / 60000.0).round().max(0.0) as i64;
    if min >= 1440 {
        format!("{}d {}h", min / 1440, min % 1440 / 60)
    } else if min >= 60 {
        format!("{}h {}m", min / 60, min % 60)
    } else {
        format!("{min}m")
    }
}

pub fn clock_hhmm(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_default()
}

pub fn money(v: f64) -> String {
    if v < 1000.0 {
        return format!("${v:.2}");
    }
    let s = (v.round() as i64).to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("${out}")
}

pub fn tokens(n: u64) -> String {
    let f = n as f64;
    if f >= 1e9 {
        format!("{:.1}B", f / 1e9)
    } else if f >= 1e6 {
        format!("{:.1}M", f / 1e6)
    } else if f >= 1e3 {
        format!("{}K", (f / 1e3).round())
    } else {
        n.to_string()
    }
}

// ---------------------------------------------------------------- limits

pub fn is_expired(w: &LimitWindow, now: i64) -> bool {
    w.resets_at.is_some_and(|r| r <= now)
}

pub fn effective_used(w: &LimitWindow, now: i64) -> f64 {
    if is_expired(w, now) { 0.0 } else { w.used.clamp(0.0, 100.0) }
}

/// Expected use at the reset if the pace so far goes on.
pub fn projected(w: &LimitWindow, now: i64) -> f64 {
    if is_expired(w, now) {
        return 0.0;
    }
    match w.resets_at {
        Some(r) if w.minutes > 0.0 => {
            let total = w.minutes * 60_000.0;
            let elapsed = (1.0 - (r - now) as f64 / total).clamp(0.15, 1.0);
            w.used / elapsed
        }
        _ => w.used,
    }
}

fn most_used<'a>(it: impl Iterator<Item = &'a LimitWindow>) -> Option<&'a LimitWindow> {
    it.fold(None, |best, w| match best {
        Some(b) if b.used >= w.used => Some(b),
        _ => Some(w),
    })
}

/// Primary and secondary limit windows for the pill (fixed pairing so the percentage never jumps):
/// default (`"session"` or legacy `"smart"`/`"most"`): 5-hour primary, weekly secondary; `"week"`: swapped.
/// Third-party quota groups (Antigravity's Claude group) stay out of the pill and remain visible in the panel.
pub fn pill_windows<'a>(ws: &'a [LimitWindow], focus: &str) -> Option<(&'a LimitWindow, Option<&'a LimitWindow>)> {
    let primary_pool: Vec<&LimitWindow> = ws.iter().filter(|w| w.group != Some("Claude")).collect();
    let pool: Vec<&LimitWindow> = if primary_pool.is_empty() { ws.iter().collect() } else { primary_pool };
    let session = most_used(pool.iter().copied().filter(|w| w.label == "Session"));
    let week = most_used(pool.iter().copied().filter(|w| w.label == "Week"));
    let (first, second) = if focus == "week" { (week, session) } else { (session, week) };
    match (first, second) {
        (Some(a), b) => Some((a, b)),
        (None, Some(b)) => Some((b, None)),
        (None, None) => pool.first().copied().map(|w| (w, None)),
    }
}

pub fn shown_pct(w: &LimitWindow, s: &Settings, now: i64) -> f64 {
    let used = effective_used(w, now);
    if s.limits_as == "left" { 100.0 - used } else { used }
}

/// Label for the Limits card and notifications (includes group when present).
pub fn card_tag(w: &LimitWindow) -> String {
    let base = if w.label == "Week" { "week" } else { "5h" };
    match w.group {
        Some(g) => format!("{g} {base}"),
        None => base.to_string(),
    }
}

pub fn limit_tip(w: &LimitWindow, now: i64, cached: bool, observed: i64) -> String {
    let name = match (w.group, w.label == "Week") {
        (Some(g), true) => format!("{g} weekly limit"),
        (Some(g), false) => format!("{g} 5-hour limit"),
        (None, true) => "Weekly limit".into(),
        (None, false) => "5-hour limit".into(),
    };
    if is_expired(w, now) {
        let reset_at = w.resets_at.map(clock_hhmm).filter(|s| !s.is_empty());
        return match reset_at {
            Some(t) => format!("{name}: reset at {t}, not checked since"),
            None => format!("{name}: window reset, not checked since"),
        };
    }
    let left = w.resets_at.map(|r| format!(", resets in {}", until(r - now))).unwrap_or_default();
    let suffix = if cached && observed > 0 {
        format!(" (cached {}, click refresh to check now)", clock_hhmm(observed))
    } else if observed > 0 && now - observed > 15 * 60_000 {
        format!(" (as of {})", clock_hhmm(observed))
    } else {
        String::new()
    };
    format!("{name}: {:.0}% used{left}, projected {:.0}%{suffix}", w.used, projected(w, now))
}

// ---------------------------------------------------------------- drawing

/// Maps the 24-unit design box of an icon onto `r`.
struct Box24 {
    r: Rect,
}
impl Box24 {
    fn p(&self, x: f32, y: f32) -> Pos2 {
        Pos2::new(self.r.min.x + x / 24.0 * self.r.width(), self.r.min.y + y / 24.0 * self.r.height())
    }
    fn s(&self, v: f32) -> f32 {
        v / 24.0 * self.r.width()
    }
}

fn line(p: &Painter, b: &Box24, pts: &[(f32, f32)], closed: bool, w: f32, c: Color32) {
    let pts: Vec<Pos2> = pts.iter().map(|&(x, y)| b.p(x, y)).collect();
    let stroke = PathStroke::new(b.s(w), c);
    p.add(Shape::Path(if closed { PathShape::closed_line(pts, stroke) } else { PathShape::line(pts, stroke) }));
}

fn rrect(p: &Painter, b: &Box24, x: f32, y: f32, w: f32, h: f32, r: f32, fill: Option<Color32>, stroke: Option<(f32, Color32)>) {
    let rect = Rect::from_min_max(b.p(x, y), b.p(x + w, y + h));
    if let Some(f) = fill {
        p.rect_filled(rect, b.s(r), f);
    }
    if let Some((sw, c)) = stroke {
        p.rect_stroke(rect, b.s(r), Stroke::new(b.s(sw), c), egui::StrokeKind::Middle);
    }
}

fn circle(p: &Painter, b: &Box24, x: f32, y: f32, r: f32, w: f32, c: Color32) {
    p.add(CircleShape::stroke(b.p(x, y), b.s(r), Stroke::new(b.s(w), c)));
}

/// Cached app icon textures by pixel size.
#[derive(Clone, Default)]
struct AppIconTextures(std::collections::HashMap<u32, egui::TextureHandle>);

#[cfg(windows)]
fn load_app_icon(px: u32) -> Option<egui::ColorImage> {
    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let raw = LoadImageW(Some(hinst.into()), PCWSTR(1 as *const u16), IMAGE_ICON, px as i32, px as i32, LR_DEFAULTCOLOR).ok()?;
        let hicon = HICON(raw.0);
        let mut info = ICONINFO::default();
        let ok = GetIconInfo(hicon, &mut info).is_ok();
        let _ = DestroyIcon(hicon);
        if !ok {
            return None;
        }
        let mut bmp = BITMAP::default();
        let got = GetObjectW(info.hbmColor.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut bmp as *mut _ as *mut _));
        let (w, h) = (bmp.bmWidth as usize, bmp.bmHeight as usize);
        let mut out = None;
        if got > 0 && w > 0 && h > 0 {
            let mut buf = vec![0u8; w * h * 4];
            let mut bi = BITMAPINFO {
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
            let dc = GetDC(None);
            let lines = GetDIBits(dc, info.hbmColor, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
            ReleaseDC(None, dc);
            if lines > 0 {
                for px_bgra in buf.chunks_exact_mut(4) {
                    px_bgra.swap(0, 2);
                }
                out = Some(egui::ColorImage::from_rgba_unmultiplied([w, h], &buf));
            }
        }
        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(info.hbmColor.into());
        }
        if !info.hbmMask.is_invalid() {
            let _ = DeleteObject(info.hbmMask.into());
        }
        out
    }
}

/// Draws the embedded app icon (`icons/icon.ico`, resource 1) into `r`.
pub fn app_icon(p: &Painter, r: Rect) {
    let ctx = p.ctx();
    let ppp = ctx.pixels_per_point();
    let px = (r.width() * ppp).round().max(1.0) as u32;
    let id = egui::Id::NULL.with("app-icon-textures");
    let tex = match ctx.data(|d| d.get_temp::<AppIconTextures>(id).and_then(|t| t.0.get(&px).cloned())) {
        Some(t) => t,
        None => {
            #[cfg(windows)]
            let Some(img) = load_app_icon(px) else { return };
            #[cfg(not(windows))]
            return;
            let t = ctx.load_texture(format!("app-icon-{px}"), img, egui::TextureOptions::LINEAR);
            ctx.data_mut(|d| d.get_temp_mut_or_default::<AppIconTextures>(id).0.insert(px, t.clone()));
            t
        }
    };
    let min = Pos2::new((r.min.x * ppp).round() / ppp, (r.min.y * ppp).round() / ppp);
    let rect = Rect::from_min_size(min, Vec2::splat(px as f32 / ppp));
    p.image(tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
}

#[derive(Clone, Default)]
struct LogoTextures(std::collections::HashMap<(u8, u32), egui::TextureHandle>);

/// The agent's real logo, tinted, drawn into `r` (square).
pub fn logo(p: &Painter, provider: u8, r: Rect, color: Option<Color32>) {
    let c = color.unwrap_or_else(|| provider_color(provider % N as u8));
    let ctx = p.ctx();
    let ppp = ctx.pixels_per_point();
    let px = (r.width() * ppp).round().max(1.0) as u32;
    let id = egui::Id::NULL.with("logo-textures");
    let key = (provider, px);
    let tex = match ctx.data(|d| d.get_temp::<LogoTextures>(id).and_then(|t| t.0.get(&key).cloned())) {
        Some(t) => t,
        None => {
            let Some(pm) = crate::logos::white(provider, px) else { return };
            let img = egui::ColorImage::from_rgba_premultiplied([px as usize, px as usize], pm.data());
            let t = ctx.load_texture(format!("logo-{provider}-{px}"), img, egui::TextureOptions::LINEAR);
            ctx.data_mut(|d| d.get_temp_mut_or_default::<LogoTextures>(id).0.insert(key, t.clone()));
            t
        }
    };
    let min = Pos2::new((r.min.x * ppp).round() / ppp, (r.min.y * ppp).round() / ppp);
    let rect = Rect::from_min_size(min, Vec2::splat(px as f32 / ppp));
    p.image(tex.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), c);
}

/// Coffee cup in the 24-unit design box, also drawn by the pill: (points, closed).
pub const CUP: [(&[(f32, f32)], bool); 4] = [
    (&[(3.5, 9.0), (17.0, 9.0), (17.0, 16.5), (14.0, 20.0), (6.5, 20.0), (3.5, 16.5)], true),
    (&[(17.0, 11.0), (21.0, 11.0), (21.0, 16.0), (17.0, 16.0)], false),
    (&[(7.5, 2.5), (7.5, 5.5)], false),
    (&[(13.0, 2.5), (13.0, 5.5)], false),
];

/// Microphone in the 24-unit design box, also drawn by the pill: (points, closed).
pub const MIC: [(&[(f32, f32)], bool); 4] = [
    (&[(9.0, 6.0), (9.8, 3.6), (12.0, 2.6), (14.2, 3.6), (15.0, 6.0), (15.0, 11.0), (14.2, 13.3), (12.0, 14.2), (9.8, 13.3), (9.0, 11.0)], true),
    (&[(5.0, 11.0), (5.8, 14.3), (8.3, 17.0), (12.0, 18.0), (15.7, 17.0), (18.2, 14.3), (19.0, 11.0)], false),
    (&[(12.0, 18.0), (12.0, 21.5)], false),
    (&[(8.5, 21.5), (15.5, 21.5)], false),
];

/// Small line icons.
pub fn icon(p: &Painter, kind: &str, r: Rect, c: Color32) {
    let b = Box24 { r };
    match kind {
        "spending" | "spend" => {
            circle(p, &b, 12.0, 12.0, 9.0, 2.0, c);
            line(p, &b, &[(14.8, 9.2), (13.6, 8.0), (12.0, 7.7), (10.2, 8.1), (9.3, 9.7), (10.2, 11.2), (12.0, 11.8), (14.0, 12.5), (14.9, 14.1), (13.9, 15.8), (12.0, 16.3), (10.0, 15.9), (9.0, 14.7)], false, 2.0, c);
            line(p, &b, &[(12.0, 6.0), (12.0, 7.7)], false, 2.0, c);
            line(p, &b, &[(12.0, 16.3), (12.0, 18.0)], false, 2.0, c);
        }
        "now" | "pulse" => line(p, &b, &[(3.0, 12.0), (7.0, 12.0), (10.0, 5.0), (14.0, 19.0), (17.0, 12.0), (21.0, 12.0)], false, 2.0, c),
        "trend" => {
            rrect(p, &b, 3.0, 12.0, 4.0, 9.0, 1.0, Some(c), None);
            rrect(p, &b, 10.0, 6.0, 4.0, 15.0, 1.0, Some(c), None);
            rrect(p, &b, 17.0, 9.0, 4.0, 12.0, 1.0, Some(c), None);
        }
        "models" => {
            rrect(p, &b, 6.0, 6.0, 12.0, 12.0, 2.0, None, Some((2.0, c)));
            for (a, bb) in [((9.0, 2.0), (9.0, 6.0)), ((15.0, 2.0), (15.0, 6.0)), ((9.0, 18.0), (9.0, 22.0)), ((15.0, 18.0), (15.0, 22.0)),
                ((2.0, 9.0), (6.0, 9.0)), ((2.0, 15.0), (6.0, 15.0)), ((18.0, 9.0), (22.0, 9.0)), ((18.0, 15.0), (22.0, 15.0))] {
                line(p, &b, &[a, bb], false, 2.0, c);
            }
        }
        "projects" | "folder" => line(p, &b, &[(3.0, 6.5), (4.5, 5.0), (9.0, 5.0), (11.0, 7.5), (19.5, 7.5), (21.0, 9.0), (21.0, 18.5), (19.5, 20.0), (4.5, 20.0), (3.0, 18.5)], true, 2.0, c),
        "activity" => {
            for (x, y, o) in [(3.0, 3.0, 1.0), (10.0, 3.0, 1.0), (17.0, 3.0, 1.0), (3.0, 10.0, 1.0), (10.0, 10.0, 1.0), (17.0, 10.0, 0.5), (3.0, 17.0, 1.0), (10.0, 17.0, 0.5)] {
                rrect(p, &b, x, y, 5.0, 5.0, 1.0, Some(c.gamma_multiply(o)), None);
            }
        }
        "limits" => {
            circle(p, &b, 12.0, 13.0, 8.0, 2.0, c);
            line(p, &b, &[(12.0, 13.0), (16.0, 9.0)], false, 2.0, c);
            line(p, &b, &[(12.0, 3.0), (12.0, 5.0)], false, 2.0, c);
        }
        "pill" => rrect(p, &b, 3.0, 8.0, 18.0, 8.0, 4.0, None, Some((2.0, c))),
        "check" => {
            circle(p, &b, 12.0, 12.0, 9.0, 2.0, c);
            line(p, &b, &[(8.0, 12.5), (10.5, 15.0), (16.0, 9.5)], false, 2.0, c);
        }
        "timer" => {
            circle(p, &b, 12.0, 13.0, 8.0, 2.0, c);
            line(p, &b, &[(12.0, 9.0), (12.0, 13.0), (14.5, 15.0)], false, 2.0, c);
            line(p, &b, &[(9.0, 2.0), (15.0, 2.0)], false, 2.0, c);
        }
        "warn" => {
            line(p, &b, &[(12.0, 3.0), (22.0, 21.0), (2.0, 21.0)], true, 2.0, c);
            line(p, &b, &[(12.0, 10.0), (12.0, 15.0)], false, 2.0, c);
            line(p, &b, &[(12.0, 18.0), (12.0, 18.5)], false, 2.0, c);
        }
        "sync" => {
            let arc = |a0: f32, a1: f32| -> Vec<(f32, f32)> {
                (0..=10).map(|i| {
                    let a = (a0 + (a1 - a0) * i as f32 / 10.0).to_radians();
                    (12.0 + 8.0 * a.cos(), 12.0 + 8.0 * a.sin())
                }).collect()
            };
            line(p, &b, &arc(200.0, 340.0), false, 2.0, c);
            line(p, &b, &arc(20.0, 160.0), false, 2.0, c);
            line(p, &b, &[(4.0, 4.0), (4.0, 9.0), (9.0, 9.0)], false, 2.0, c);
            line(p, &b, &[(20.0, 20.0), (20.0, 15.0), (15.0, 15.0)], false, 2.0, c);
        }
        "awake" => {
            for (pts, closed) in CUP {
                line(p, &b, pts, closed, 2.0, c);
            }
        }
        "mic" | "mic_off" => {
            for (pts, closed) in MIC {
                line(p, &b, pts, closed, 2.0, c);
            }
            if kind == "mic_off" {
                line(p, &b, &[(3.5, 3.0), (20.5, 21.0)], false, 2.0, c);
            }
        }
        "bed" => {
            line(p, &b, &[(3.0, 5.0), (3.0, 20.0)], false, 2.0, c);
            line(p, &b, &[(3.0, 16.5), (21.0, 16.5)], false, 2.0, c);
            line(p, &b, &[(21.0, 20.0), (21.0, 12.0), (19.0, 9.5), (11.0, 9.5), (11.0, 16.5)], false, 2.0, c);
            circle(p, &b, 7.0, 12.0, 1.8, 2.0, c);
        }
        "screen_off" => {
            rrect(p, &b, 2.5, 4.0, 19.0, 13.0, 2.0, None, Some((2.0, c)));
            line(p, &b, &[(8.0, 21.0), (16.0, 21.0)], false, 2.0, c);
            line(p, &b, &[(8.5, 14.0), (15.5, 7.0)], false, 2.0, c);
        }
        "idle" => {
            let pts: Vec<(f32, f32)> = (0..=20)
                .map(|i| {
                    let a = (60.0 + 300.0 * i as f32 / 20.0f32).to_radians();
                    (12.0 + 8.0 * a.cos(), 12.0 + 8.0 * a.sin())
                })
                .chain((0..=12).map(|i| {
                    let a = (40.0 - 220.0 * i as f32 / 12.0f32).to_radians();
                    (16.0 + 5.0 * a.cos(), 9.0 + 5.0 * a.sin())
                }))
                .collect();
            line(p, &b, &pts, true, 2.0, c);
        }
        "resize" => {
            // Two diagonal corner lines
            line(p, &b, &[(10.0, 20.0), (20.0, 10.0)], false, 2.0, c);
            line(p, &b, &[(15.0, 20.0), (20.0, 15.0)], false, 2.0, c);
        }
        "save" => {
            // Arrow down into tray
            line(p, &b, &[(12.0, 4.0), (12.0, 15.0)], false, 2.0, c);
            line(p, &b, &[(7.5, 11.0), (12.0, 15.5), (16.5, 11.0)], false, 2.0, c);
            line(p, &b, &[(4.5, 16.5), (4.5, 19.5), (19.5, 19.5), (19.5, 16.5)], false, 2.0, c);
        }
        "settings" => {
            // Minimal 3-slider settings icon (super crisp at 14px)
            line(p, &b, &[(4.0, 6.5), (20.0, 6.5)], false, 1.9, c);
            line(p, &b, &[(4.0, 12.0), (20.0, 12.0)], false, 1.9, c);
            line(p, &b, &[(4.0, 17.5), (20.0, 17.5)], false, 1.9, c);
            p.circle_filled(b.p(9.0, 6.5), b.s(2.4), c);
            p.circle_filled(b.p(15.5, 12.0), b.s(2.4), c);
            p.circle_filled(b.p(10.5, 17.5), b.s(2.4), c);
        }
        "power" => {
            // Open circle arc (270 deg) + top vertical stem
            let arc: Vec<(f32, f32)> = (0..=16)
                .map(|i| {
                    let a = (-50.0 + 280.0 * i as f32 / 16.0).to_radians();
                    (12.0 + 7.5 * a.cos(), 13.0 + 7.5 * a.sin())
                })
                .collect();
            line(p, &b, &arc, false, 2.0, c);
            line(p, &b, &[(12.0, 3.5), (12.0, 12.0)], false, 2.0, c);
        }
        _ => {}
    }
}

/// Square icon rect of `size` at the left of `r`, vertically centred.
pub fn icon_rect(left: f32, cy: f32, size: f32) -> Rect {
    Rect::from_center_size(Pos2::new(left + size / 2.0, cy), Vec2::splat(size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_windows_skips_claude_group_and_keeps_fixed_pairing() {
        let ws = vec![
            LimitWindow { label: "Session", group: Some("Gemini"), used: 10.0, resets_at: None, minutes: 300.0 },
            LimitWindow { label: "Week", group: Some("Gemini"), used: 20.0, resets_at: None, minutes: 10080.0 },
            LimitWindow { label: "Session", group: Some("Claude"), used: 95.0, resets_at: None, minutes: 300.0 },
            LimitWindow { label: "Week", group: Some("Claude"), used: 50.0, resets_at: None, minutes: 10080.0 },
        ];
        for focus in ["session", "smart", "most"] {
            let (p, s) = pill_windows(&ws, focus).unwrap();
            assert_eq!((p.group, p.label), (Some("Gemini"), "Session"), "focus={focus}");
            let s = s.unwrap();
            assert_eq!((s.group, s.label), (Some("Gemini"), "Week"), "focus={focus}");
        }
        let (p, s) = pill_windows(&ws, "week").unwrap();
        assert_eq!((p.group, p.label), (Some("Gemini"), "Week"));
        let s = s.unwrap();
        assert_eq!((s.group, s.label), (Some("Gemini"), "Session"));
    }

    #[test]
    fn expired_window_reports_zero_used() {
        let now = 2_000_000_000_000;
        let expired = LimitWindow { label: "Session", group: None, used: 92.0, resets_at: Some(now - 60_000), minutes: 300.0 };
        assert!(is_expired(&expired, now));
        assert_eq!(effective_used(&expired, now), 0.0);
        assert_eq!(shown_pct(&expired, &Settings::default(), now), 0.0);
    }
}
