//! The panel that opens from the pill: resizable, freely placed widgets for
//! limits, spending, running sessions, trend, models, projects, activity, and keep awake.

use crate::host::{bold, reg, sb};
use crate::layout::{self, Widget};
use crate::look::*;
use crate::providers::{LimitSource, PROVIDERS};
use crate::settings::Settings;
use crate::stats::{Snapshot, PERIODS};
use chrono::Datelike;
use egui::text::{LayoutJob, TextWrapping};
use egui::{Align2, Color32, CursorIcon, FontId, Painter, Pos2, Rect, Sense, Stroke, Ui, Vec2};

pub const WIDTH: f32 = 540.0;
const BAR_H: f32 = 28.0;
const HEAD_H: f32 = BAR_H + GRID_GAP;
const MON_EN: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

pub enum Action {
    Period(String),
    Settings,
    SaveHistory,
    RefreshLimits(Option<u8>),
    Quit,
    Close,
    Awake(Awake),
    ScreensOff,
    GoToBed,
    PauseDictation(bool),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Awake {
    Off,
    /// Minutes; None: until turned off.
    Keep(Option<i64>),
}

const AWAKE: [(Awake, &str); 7] = [
    (Awake::Off, "Off"),
    (Awake::Keep(Some(30)), "30m"),
    (Awake::Keep(Some(60)), "1h"),
    (Awake::Keep(Some(120)), "2h"),
    (Awake::Keep(Some(240)), "4h"),
    (Awake::Keep(Some(480)), "8h"),
    (Awake::Keep(None), "∞"),
];

#[derive(Default)]
pub struct PanelView {
    hover_bar: Option<usize>,
    scroll: f32,
    scroll_target: f32,
    pub awake: crate::awake::State,
    /// Paused or not. None: dictation is off or not downloaded.
    pub dictation: Option<bool>,
}

struct Ctx<'a> {
    snap: &'a Snapshot,
    s: &'a Settings,
    now: i64,
    pi: usize,
}

fn text(p: &Painter, pos: Pos2, align: Align2, t: impl ToString, font: FontId, c: Color32) -> Rect {
    p.text(pos, align, t, font, c)
}

/// One line, cut with "…" to `max_w`.
fn fit(p: &Painter, pos: Pos2, t: &str, font: FontId, c: Color32, max_w: f32) -> Rect {
    let mut job = LayoutJob::simple_singleline(t.to_string(), font, c);
    job.wrap = TextWrapping { max_width: max_w.max(10.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let g = p.layout_job(job);
    let r = Rect::from_min_size(pos, g.size());
    p.galley(pos, g, c);
    r
}

fn wrapped_height(p: &Painter, t: &str, font: FontId, w: f32) -> f32 {
    p.layout(t.to_string(), font, DIM, w.max(20.0)).size().y
}

fn hover_tip(ui: &Ui, id: impl std::hash::Hash + std::fmt::Debug, r: Rect, tip: impl Into<String>) {
    ui.interact(r, egui::Id::NULL.with("ai").with(id), Sense::hover()).on_hover_text(tip.into());
}

/// Card header: icon or logo, title, and space on the right.
fn card_head(p: &Painter, r: Rect, title: &str, draw_icon: impl FnOnce(Rect)) -> f32 {
    let cy = r.min.y + CARD_PAD_Y + 9.0;
    draw_icon(icon_rect(r.min.x + CARD_PAD_X, cy, 14.0));
    text(p, Pos2::new(r.min.x + CARD_PAD_X + 21.0, cy), Align2::LEFT_CENTER, title, sb(13.0), TEXT);
    cy
}

fn right_label(p: &Painter, r: Rect, cy: f32, t: &str) -> Rect {
    text(p, Pos2::new(r.max.x - CARD_PAD_X, cy), Align2::RIGHT_CENTER, t, reg(12.0), DIM)
}

impl PanelView {
    fn visible_widgets(&self, c: &Ctx) -> Vec<Widget> {
        let mut out = vec![];
        for w in &c.s.widgets {
            if !w.is_known() {
                continue;
            }
            let active = w.on || (w.id == "awake" && self.awake.active());
            if !active {
                continue;
            }
            if let Some(p) = w.provider() {
                let pr = &c.snap.providers[p as usize];
                if !pr.show || !pr.reports_limits {
                    continue;
                }
            }
            out.push(w.clone());
        }
        out
    }

    fn height(&self, w: &Widget, c: &Ctx, p: &Painter, width_pt: f32) -> f32 {
        let inner_w = width_pt - 2.0 * CARD_PAD_X;
        let body = if let Some(pi) = w.provider() {
            let pr = &c.snap.providers[pi as usize];
            let n = pr.limits.len();
            if n > 0 {
                if w.w >= 2 && n >= 2 {
                    let rows = (n + 1) / 2;
                    rows as f32 * 31.0 + (rows.saturating_sub(1)) as f32 * 10.0
                } else {
                    n as f32 * 29.0 + (n.saturating_sub(1)) as f32 * 9.0
                }
            } else {
                let msg = pr.error.clone().unwrap_or_else(|| "Limits appear after next use".into());
                wrapped_height(p, &msg, reg(12.0), inner_w)
            }
        } else {
            match w.id.as_str() {
                "spending" => {
                    if w.w >= 2 {
                        let active_provs = c.snap.periods[c.pi].by.iter().filter(|&&v| v > 0.0).count();
                        let legend_h = if active_provs > 0 { 22.0 } else { 0.0 };
                        35.0 + 18.0 + 18.0 + legend_h
                    } else {
                        35.0 + 24.0 + 16.0
                    }
                }
                "now" => {
                    let cap = if w.h >= 2 { 8 } else { 4 };
                    if !c.snap.live.is_empty() {
                        let n = c.snap.live.len().min(cap) as f32;
                        n * 37.0 + (n - 1.0) * 9.0
                    } else {
                        let shown = c.snap.providers.iter().filter(|pr| pr.show).count();
                        if shown == 0 {
                            17.0
                        } else if w.w >= 2 {
                            let rows = ((shown + 1) / 2) as f32;
                            rows * 18.0 + (rows - 1.0).max(0.0) * 9.0
                        } else {
                            let n = shown.min(cap) as f32;
                            n * 18.0 + (n - 1.0).max(0.0) * 9.0
                        }
                    }
                }
                "trend" => match (w.w, w.h) {
                    (1, _) => 64.0 + 6.0 + 15.0,
                    (_, 2) => 158.0 + 6.0 + 15.0,
                    _ => 92.0 + 6.0 + 15.0,
                },
                "models" | "projects" => {
                    let per = &c.snap.periods[c.pi];
                    let cap = if w.h >= 2 { 10 } else { 5 };
                    let n = (if w.id == "models" { per.models.len() } else { per.projects.len() }).min(cap) as f32;
                    if n > 0.0 { n * 18.0 + (n - 1.0) * 7.0 } else { 17.0 }
                }
                "activity" => match (w.w, w.h) {
                    (1, _) => 108.0,
                    (_, 2) => 164.0,
                    _ => 124.0,
                },
                "awake" => {
                    if w.w >= 2 {
                        28.0 + 8.0 + 28.0
                    } else {
                        26.0 + 6.0 + 26.0 + 8.0 + 28.0
                    }
                }
                _ => 40.0,
            }
        };
        CARD_PAD_Y + 28.0 + body + CARD_PAD_Y
    }

    /// Lays out and draws the panel. Returns the full content height in points.
    pub fn ui(&mut self, root: &mut Ui, snap: &Snapshot, s: &Settings, max_h: f32, actions: &mut Vec<Action>) -> f32 {
        let mut total = 0.0;
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(root, |ui| {
            total = self.draw(ui, snap, s, max_h, actions);
        });
        let scrolling = (self.scroll_target - self.scroll).abs() > 0.35;
        root.ctx().request_repaint_after(if scrolling {
            std::time::Duration::from_millis(16)
        } else {
            std::time::Duration::from_millis(1000)
        });
        total
    }

    fn draw(&mut self, ui: &mut Ui, snap: &Snapshot, s: &Settings, max_h: f32, actions: &mut Vec<Action>) -> f32 {
        let c = Ctx { snap, s, now: now_ms(), pi: crate::stats::period_index(&s.period) };
        let painter = ui.painter().clone();
        let inner_w = WIDTH - 2.0 * PANEL_PAD;
        let col_w = (inner_w - GRID_GAP) / 2.0;

        let widgets = self.visible_widgets(&c);
        let (rects, grid_h) = layout::pack_rects(&widgets, inner_w, GRID_GAP, |w, rw| self.height(w, &c, &painter, rw));

        let mut content = HEAD_H + grid_h;
        if widgets.is_empty() {
            content += 60.0;
        }
        if snap.prices_missing {
            content += GRID_GAP + 40.0;
        }
        let total = content + 2.0 * PANEL_PAD;
        let visible = total.min(max_h);

        // Background fill; outer rounded clipping mask and crisp border are painted via `PanelMask` below.
        let frame = Rect::from_min_size(Pos2::ZERO, Vec2::new(WIDTH, visible));
        painter.rect_filled(frame, R_PANEL, Color32::BLACK);

        // Smooth scroll with exponential ease
        let max_scroll = (total - visible).max(0.0);
        let wheel = ui.ctx().input(|i| i.smooth_scroll_delta.y);
        if wheel != 0.0 {
            self.scroll_target = (self.scroll_target - wheel).clamp(0.0, max_scroll);
        } else {
            self.scroll_target = self.scroll_target.clamp(0.0, max_scroll);
        }
        let diff = self.scroll_target - self.scroll;
        if diff.abs() <= 0.35 {
            self.scroll = self.scroll_target;
        } else {
            self.scroll += diff * 0.35;
        }

        // Pinned top utility bar aligned cleanly with the 2-column grid (exact R_CARD=14 concentric corners).
        let header_bottom = PANEL_PAD + HEAD_H;
        let (hover, clicked, pointer) = ui.ctx().input(|i| (i.pointer.hover_pos(), i.pointer.primary_clicked(), i.pointer.interact_pos()));

        // Left half: Period segmented pill (Today | 7 days | 30 days | All time)
        let period_bar = Rect::from_min_size(Pos2::new(PANEL_PAD, PANEL_PAD), Vec2::new(col_w, BAR_H));
        painter.rect_filled(period_bar, R_CARD, CARD);
        let seg_w = (period_bar.width() - 4.0) / PERIODS.len() as f32;
        for (k, (key, label)) in PERIODS.iter().enumerate() {
            let sr = Rect::from_min_size(
                Pos2::new(period_bar.min.x + 2.0 + k as f32 * seg_w, period_bar.min.y + 2.0),
                Vec2::new(seg_w, BAR_H - 4.0),
            );
            let active = s.period == *key;
            let hov = hover.is_some_and(|h| sr.contains(h));
            if active {
                painter.rect_filled(sr, R_CARD - 2.0, Color32::from_rgb(0x2a, 0x2a, 0x2e));
            } else if hov {
                painter.rect_filled(sr, R_CARD - 2.0, Color32::from_rgb(0x1f, 0x1f, 0x23));
            }
            if hov {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            text(
                &painter,
                sr.center(),
                Align2::CENTER_CENTER,
                *label,
                if active { sb(11.5) } else { reg(11.5) },
                if active || hov { TEXT } else { DIM },
            );
            if clicked && !active && pointer.is_some_and(|q| sr.contains(q)) {
                actions.push(Action::Period((*key).to_string()));
            }
        }

        // Right half: direct action buttons (Refresh limits, Save history, Dictation if set up, Settings, Quit)
        let act_bar = Rect::from_min_size(Pos2::new(PANEL_PAD + col_w + GRID_GAP, PANEL_PAD), Vec2::new(col_w, BAR_H));
        painter.rect_filled(act_bar, R_CARD, CARD);
        let any_refreshing = snap.providers.iter().any(|pr| pr.refreshing);
        let mut btn_specs = vec![
            ("sync", if any_refreshing { "Checking limits…" } else { "Refresh limits" }),
            ("save", "Save history now"),
            ("settings", "Settings"),
            ("power", "Quit Agent Pill"),
        ];
        match self.dictation {
            Some(false) => btn_specs.insert(2, ("mic", "Pause dictation: frees the GPU memory, the key does nothing")),
            Some(true) => btn_specs.insert(2, ("mic_off", "Dictation is paused. Click to resume")),
            None => {}
        }
        let act_w = (act_bar.width() - 4.0) / btn_specs.len() as f32;
        for (k, (ic, tip)) in btn_specs.iter().enumerate() {
            let br = Rect::from_min_size(
                Pos2::new(act_bar.min.x + 2.0 + k as f32 * act_w, act_bar.min.y + 2.0),
                Vec2::new(act_w, BAR_H - 4.0),
            );
            let disabled = *ic == "sync" && any_refreshing;
            let hov = !disabled && hover.is_some_and(|h| br.contains(h));
            if hov {
                painter.rect_filled(br, R_CARD - 2.0, Color32::from_rgb(0x2a, 0x2a, 0x2e));
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let ic_col = if disabled {
                BLUE
            } else if hov || *ic == "mic" {
                TEXT
            } else {
                DIM
            };
            icon(&painter, ic, Rect::from_center_size(br.center(), Vec2::splat(13.5)), ic_col);
            hover_tip(ui, ("topact", k), br, *tip);
            if clicked && pointer.is_some_and(|q| br.contains(q)) {
                match *ic {
                    "sync" if !any_refreshing => actions.push(Action::RefreshLimits(None)),
                    "save" => actions.push(Action::SaveHistory),
                    "mic" => actions.push(Action::PauseDictation(true)),
                    "mic_off" => actions.push(Action::PauseDictation(false)),
                    "settings" => actions.push(Action::Settings),
                    "power" => actions.push(Action::Quit),
                    _ => {}
                }
            }
        }

        // Clipped scrollable widget region (clip both painting and egui hit-testing below the pinned header)
        let scroll_clip = Rect::from_min_max(Pos2::new(1.0, header_bottom), Pos2::new(WIDTH - 1.0, visible - 1.0));
        let p = painter.with_clip_rect(scroll_clip);
        let grid_origin = Pos2::new(PANEL_PAD, header_bottom - self.scroll);
        let card_hover = hover.filter(|h| scroll_clip.contains(*h));
        let card_pointer = pointer.filter(|q| scroll_clip.contains(*q));
        if widgets.is_empty() {
            text(&p, Pos2::new(WIDTH / 2.0, grid_origin.y + 30.0), Align2::CENTER_CENTER, "Choose in Settings what shows here.", reg(13.0), DIM);
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(scroll_clip), |card_ui| {
            card_ui.set_clip_rect(scroll_clip);
            for (w, rel) in widgets.iter().zip(&rects) {
                let r = rel.translate(grid_origin.to_vec2());
                if r.max.y > scroll_clip.min.y && r.min.y < scroll_clip.max.y {
                    p.rect_filled(r, R_CARD, CARD);
                    self.card(card_ui, &p, w, r, &c, card_hover, clicked, card_pointer, actions);
                }
            }
        });
        if snap.prices_missing {
            let y = grid_origin.y + grid_h + if widgets.is_empty() { 0.0 } else { GRID_GAP };
            let r = Rect::from_min_size(Pos2::new(PANEL_PAD, y), Vec2::new(inner_w, 40.0));
            p.rect_filled(r, R_CARD, CARD);
            text(&p, Pos2::new(r.min.x + CARD_PAD_X, r.center().y), Align2::LEFT_CENTER, "Price list not loaded: costs are missing.", reg(12.0), DIM);
        }

        // Thin overlay scrollbar thumb when content exceeds screen height
        if max_scroll > 0.5 {
            let track_top = header_bottom + 4.0;
            let track_h = (visible - header_bottom - PANEL_PAD - 8.0).max(24.0);
            let thumb_h = (track_h * (visible / total)).clamp(24.0, track_h);
            let frac = (self.scroll / max_scroll).clamp(0.0, 1.0);
            let thumb_y = track_top + (track_h - thumb_h) * frac;
            let thumb = Rect::from_min_size(Pos2::new(WIDTH - 6.0, thumb_y), Vec2::new(3.0, thumb_h));
            painter.rect_filled(thumb, 1.5, Color32::from_rgba_unmultiplied(0xff, 0xff, 0xff, 70));
        }

        // Mask the 4 outer rounded corners and stroke the crisp border now (before tooltips).
        painter.add(egui::Shape::Callback(egui::PaintCallback {
            rect: frame,
            callback: std::sync::Arc::new(crate::gfx::PanelMask {
                w_pt: WIDTH,
                h_pt: visible,
                r_pt: R_PANEL,
                border: BORDER,
            }),
        }));

        if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
            actions.push(Action::Close);
        }
        total
    }

    #[allow(clippy::too_many_arguments)]
    fn card(
        &mut self,
        ui: &Ui,
        p: &Painter,
        w: &Widget,
        r: Rect,
        c: &Ctx,
        hover: Option<Pos2>,
        clicked: bool,
        pointer: Option<Pos2>,
        actions: &mut Vec<Action>,
    ) {
        let period_label = PERIODS[c.pi].1;
        let per = &c.snap.periods[c.pi];
        let x0 = r.min.x + CARD_PAD_X;
        let x1 = r.max.x - CARD_PAD_X;
        let body = r.min.y + CARD_PAD_Y + 28.0;

        if let Some(i) = w.provider() {
            let pr = &c.snap.providers[i as usize];
            let color = provider_color(i);
            let cy = card_head(p, r, provider_name(i), |ir| logo(p, i, ir, None));
            let mut rx = x1;
            let card_hover = hover.is_some_and(|h| r.contains(h));

            // Manual refresh button for CLI-fetched providers (visible on hover or while refreshing)
            if PROVIDERS[i as usize].limits == LimitSource::Cli && (card_hover || pr.refreshing) {
                let rr = Rect::from_center_size(Pos2::new(rx - 9.0, cy), Vec2::splat(20.0));
                let r_hover = hover.is_some_and(|h| rr.contains(h));
                if r_hover {
                    p.rect_filled(rr, R_CONTROL_INNER, Color32::from_rgb(0x28, 0x28, 0x2c));
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                icon(p, "sync", Rect::from_center_size(rr.center(), Vec2::splat(11.0)), if pr.refreshing { BLUE } else if r_hover { TEXT } else { DIM });
                hover_tip(ui, ("ref", i), rr, if pr.refreshing { "Checking limits…" } else { "Refresh limits now" });
                if !pr.refreshing && clicked && pointer.is_some_and(|q| rr.contains(q)) {
                    actions.push(Action::RefreshLimits(Some(i)));
                }
                rx -= 24.0;
            }

            if c.snap.live.iter().any(|l| l.provider == i) {
                p.circle_filled(Pos2::new(rx - 3.5, cy), 3.5, color);
                rx -= 14.0;
            }
            if !pr.plan.is_empty() {
                let g = p.layout_no_wrap(pr.plan.clone(), sb(11.0), color);
                let br = Rect::from_min_size(Pos2::new(rx - g.size().x - 14.0, cy - g.size().y / 2.0 - 1.0), Vec2::new(g.size().x + 14.0, g.size().y + 2.0));
                p.rect_filled(br, br.height() / 2.0, color.gamma_multiply(0.18));
                p.galley(Pos2::new(br.min.x + 7.0, br.min.y + 1.0), g, color);
                rx = br.min.x - 6.0;
            }
            if pr.cached && pr.observed > 0 && rx - (x0 + 115.0) > 44.0 {
                let stamp = clock_hhmm(pr.observed);
                if !stamp.is_empty() {
                    text(p, Pos2::new(rx, cy), Align2::RIGHT_CENTER, stamp, reg(11.0), DIM);
                }
            }

            if pr.limits.is_empty() {
                let msg = if pr.refreshing {
                    "Checking limits…".to_string()
                } else {
                    pr.error.clone().unwrap_or_else(|| "Limits appear after next use".into())
                };
                let g = p.layout(msg, reg(12.0), DIM, x1 - x0);
                p.galley(Pos2::new(x0, body), g, DIM);
                return;
            }
            let left = c.s.limits_as == "left";
            let wide_cols = w.w >= 2 && pr.limits.len() >= 2;
            let col_w = if wide_cols { (x1 - x0 - 16.0) / 2.0 } else { x1 - x0 };
            let stale = pr.cached || (pr.observed > 0 && c.now - pr.observed > 15 * 60_000);
            for (k, lw) in pr.limits.iter().enumerate() {
                let (bx0, by) = if wide_cols {
                    let col = k % 2;
                    let row = k / 2;
                    (x0 + col as f32 * (col_w + 16.0), body + row as f32 * (31.0 + 10.0))
                } else {
                    (x0, body + k as f32 * (29.0 + 9.0))
                };
                let bx1 = bx0 + col_w;
                let row_r = Rect::from_min_max(Pos2::new(bx0, by), Pos2::new(bx1, by + 29.0));
                let ly = by + 8.0;
                let expired = is_expired(lw, c.now);
                let lr = text(p, Pos2::new(bx0, ly), Align2::LEFT_CENTER, card_tag(lw), reg(12.5), if expired { DIM } else { TEXT });
                let remain = lw.resets_at.map(|r| r - c.now);
                if expired {
                    text(p, Pos2::new(lr.max.x + 8.0, ly), Align2::LEFT_CENTER, "Reset", reg(11.5), DIM);
                } else if let Some(rem) = remain {
                    let ir = icon_rect(lr.max.x + 6.0, ly + 0.5, 10.0);
                    icon(p, "sync", ir, DIM);
                    text(p, Pos2::new(ir.max.x + 3.0, ly), Align2::LEFT_CENTER, until(rem), reg(12.0), DIM);
                }
                let pct = shown_pct(lw, c.s, c.now);
                let warn = !expired && lw.used >= c.s.limit_at;
                let label = format!("{}{:.0}%{}", if warn { "⚠ " } else { "" }, pct, if left { " left" } else { "" });
                let label_col = if warn { WARN } else if expired || stale { DIM } else { TEXT };
                text(p, Pos2::new(bx1, ly), Align2::RIGHT_CENTER, label, sb(12.5), label_col);
                let bar = Rect::from_min_size(Pos2::new(bx0, by + 22.0), Vec2::new(col_w, 7.0));
                p.rect_filled(bar, 3.5, TRACK);
                let fill_w = bar.width() * (pct / 100.0) as f32;
                if fill_w > 0.5 {
                    let bar_col = if warn { WARN } else if expired || stale { color.gamma_multiply(0.55) } else { color };
                    p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(fill_w, 7.0)), 3.5, bar_col);
                }
                if !expired {
                    if let Some(rem) = remain {
                        let mut pace = (100.0 - (rem as f64 / 60000.0) / lw.minutes * 100.0).clamp(0.0, 100.0);
                        if left {
                            pace = 100.0 - pace;
                        }
                        let px = bar.min.x + bar.width() * (pace / 100.0) as f32;
                        p.rect_filled(Rect::from_min_size(Pos2::new(px - 1.0, bar.min.y - 2.0), Vec2::new(2.0, 11.0)), 1.0, Color32::from_rgb(0xe8, 0xe8, 0xe8));
                    }
                }
                hover_tip(ui, ("lim", i, k), row_r, limit_tip(lw, c.now, pr.cached, pr.observed));
            }
            return;
        }

        match w.id.as_str() {
            "spending" => {
                let cy = card_head(p, r, "Spending", |ir| icon(p, "spending", ir, DIM));
                right_label(p, r, cy, period_label);
                let big = text(p, Pos2::new(x0, body), Align2::LEFT_TOP, money(per.cost), bold(26.0), TEXT);
                text(p, Pos2::new(big.max.x + 6.0, big.max.y - 9.0), Align2::LEFT_BOTTOM, "API value", reg(12.0), DIM);
                let sy = body + 35.0 + 10.0;
                let sum: f64 = per.by.iter().sum();
                let bar_w = x1 - x0;
                let parts: Vec<usize> = c.s.provider_order.iter().map(|&k| k as usize).filter(|&k| per.by[k] > 0.0).collect();
                if sum > 0.0 {
                    let gaps = 3.0 * parts.len().saturating_sub(1) as f32;
                    let mut sx = x0;
                    for &k in &parts {
                        let pw = (bar_w - gaps) * (per.by[k] / sum) as f32;
                        let sr = Rect::from_min_size(Pos2::new(sx, sy), Vec2::new(pw, 5.0));
                        p.rect_filled(sr, 2.5, provider_color(k as u8));
                        hover_tip(ui, ("stack", k), sr.expand(3.0), format!("{} {}", provider_name(k as u8), money(per.by[k])));
                        sx += pw + 3.0;
                    }
                } else {
                    p.rect_filled(Rect::from_min_size(Pos2::new(x0, sy), Vec2::new(bar_w, 5.0)), 2.5, TRACK);
                }
                let sub_y = sy + 5.0 + 9.0;
                text(p, Pos2::new(x0, sub_y), Align2::LEFT_TOP, format!("{} tokens, {:.0}% from cache", tokens(per.tokens), per.cache_pct), reg(12.5), DIM);
                if w.w >= 2 && !parts.is_empty() {
                    let mut lx = x0;
                    let ly = sub_y + 22.0;
                    for &k in parts.iter().take(4) {
                        logo(p, k as u8, icon_rect(lx, ly + 6.0, 12.0), None);
                        let lbl = format!("{} {}", provider_name(k as u8), money(per.by[k]));
                        let tr = text(p, Pos2::new(lx + 16.0, ly + 6.0), Align2::LEFT_CENTER, lbl, reg(11.5), DIM);
                        lx = tr.max.x + 14.0;
                        if lx > x1 - 60.0 {
                            break;
                        }
                    }
                }
            }
            "now" => {
                let cy = card_head(p, r, "Now", |ir| icon(p, "now", ir, DIM));
                if let Some(l) = c.snap.live.first() {
                    p.circle_filled(Pos2::new(x1 - 3.5, cy), 3.5, provider_color(l.provider));
                }
                let cap = if w.h >= 2 { 8 } else { 4 };
                let mut y = body;
                if !c.snap.live.is_empty() {
                    for l in c.snap.live.iter().take(cap) {
                        let ly = y + 9.0;
                        logo(p, l.provider, icon_rect(x0, ly, 14.0), None);
                        let t = text(p, Pos2::new(x1, ly), Align2::RIGHT_CENTER, clock(c.now - l.started), sb(13.0), provider_color(l.provider));
                        let name = if l.project.is_empty() { "—" } else { &l.project };
                        fit(p, Pos2::new(x0 + 21.0, ly - 9.0), name, sb(13.0), TEXT, t.min.x - x0 - 30.0);
                        let sub = format!("{} — {} written, {}", l.model, tokens(l.written), money(l.cost));
                        fit(p, Pos2::new(x0 + 21.0, y + 21.0), &sub, reg(12.0), DIM, x1 - x0 - 21.0);
                        y += 37.0 + 9.0;
                    }
                } else {
                    let shown: Vec<usize> = c.s.provider_order.iter().map(|&k| k as usize).filter(|&k| c.snap.providers[k].show).collect();
                    if shown.is_empty() {
                        text(p, Pos2::new(x0, y), Align2::LEFT_TOP, "No session running.", reg(12.5), DIM);
                    } else if w.w >= 2 {
                        let cw = (x1 - x0 - 16.0) / 2.0;
                        for (idx, &k) in shown.iter().enumerate() {
                            let col = idx % 2;
                            let row = idx / 2;
                            let cx0 = x0 + col as f32 * (cw + 16.0);
                            let cy_row = y + row as f32 * (18.0 + 9.0) + 9.0;
                            logo(p, k as u8, icon_rect(cx0, cy_row, 14.0), None);
                            text(p, Pos2::new(cx0 + 21.0, cy_row), Align2::LEFT_CENTER, provider_name(k as u8), sb(13.0), TEXT);
                            text(p, Pos2::new(cx0 + cw, cy_row), Align2::RIGHT_CENTER, "Ready", reg(12.5), DIM);
                        }
                    } else {
                        for &k in shown.iter().take(cap) {
                            let ly = y + 9.0;
                            logo(p, k as u8, icon_rect(x0, ly, 14.0), None);
                            text(p, Pos2::new(x0 + 21.0, ly), Align2::LEFT_CENTER, provider_name(k as u8), sb(13.0), TEXT);
                            text(p, Pos2::new(x1, ly), Align2::RIGHT_CENTER, "Ready", reg(12.5), DIM);
                            y += 18.0 + 9.0;
                        }
                    }
                }
            }
            "trend" => {
                let tr = &per.trend;
                let cy = card_head(p, r, "Trend", |ir| icon(p, "trend", ir, DIM));
                let chart_h = match (w.w, w.h) {
                    (1, _) => 64.0,
                    (_, 2) => 158.0,
                    _ => 92.0,
                };
                let left_pad = if w.h >= 2 { 38.0 } else { 0.0 };
                let area = Rect::from_min_max(Pos2::new(x0 + left_pad, body + 4.0), Pos2::new(x1, body + chart_h));
                let n = tr.bars.len().max(1);
                let gap = if n > 24 || w.w == 1 { 2.0 } else { 4.0 };
                let bw = ((area.width() - gap * (n - 1) as f32) / n as f32).max(1.5);
                let max = tr.bars.iter().map(|h| h.iter().sum::<f64>()).fold(0.01, f64::max);

                if w.h >= 2 {
                    for frac in [0.5f32, 1.0] {
                        let gy = area.max.y - area.height() * frac;
                        p.line_segment([Pos2::new(area.min.x, gy), Pos2::new(area.max.x, gy)], Stroke::new(1.0, Color32::from_rgb(0x22, 0x22, 0x25)));
                        text(p, Pos2::new(x0, gy), Align2::LEFT_CENTER, money(max * frac as f64), reg(10.5), DIM);
                    }
                }

                let hovered = hover.filter(|h| area.expand2(Vec2::new(0.0, 4.0)).contains(*h));
                self.hover_bar = hovered.map(|h| (((h.x - area.min.x) / (bw + gap)) as usize).min(n - 1));
                for (k, h) in tr.bars.iter().enumerate() {
                    let bx = area.min.x + k as f32 * (bw + gap);
                    p.rect_filled(Rect::from_min_size(Pos2::new(bx, area.max.y - 2.0), Vec2::new(bw, 2.0)), 1.0, TRACK);
                    let mut by = area.max.y;
                    let segs: Vec<usize> = c.s.provider_order.iter().map(|&j| j as usize).filter(|&j| h[j] > 0.0).collect();
                    for (si, j) in segs.iter().enumerate() {
                        let sh = (h[*j] / max) as f32 * area.height();
                        let mut col = provider_color(*j as u8);
                        if self.hover_bar == Some(k) {
                            col = col.lerp_to_gamma(Color32::WHITE, 0.25);
                        }
                        let sr = Rect::from_min_max(Pos2::new(bx, by - sh), Pos2::new(bx + bw, by));
                        let radius = if si + 1 == segs.len() {
                            egui::CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }
                        } else {
                            egui::CornerRadius::ZERO
                        };
                        p.rect_filled(sr, radius, col);
                        by -= sh + 1.0;
                    }
                }
                let hdr = match self.hover_bar.and_then(|k| tr.bars.get(k).map(|b| (k, b))) {
                    Some((k, b)) => {
                        let sum: f64 = b.iter().sum();
                        if w.w >= 2 && sum > 0.0 {
                            let mut parts: Vec<(usize, f64)> = c.s.provider_order.iter().map(|&j| (j as usize, b[j as usize])).filter(|(_, v)| *v > 0.0).collect();
                            parts.sort_by(|a, b| b.1.total_cmp(&a.1));
                            let detail: Vec<String> = parts.into_iter().take(2).map(|(j, v)| format!("{} {}", provider_name(j as u8), money(v))).collect();
                            format!("{} — {} ({})", tr.labels[k], money(sum), detail.join(", "))
                        } else {
                            format!("{} — {}", tr.labels[k], money(sum))
                        }
                    }
                    None => format!("{period_label} — {}", money(per.cost)),
                };
                right_label(p, r, cy, &hdr);
                let ay = area.max.y + 6.0;
                if let (Some(a), Some(b), Some(z)) = (tr.labels.first(), tr.labels.get(tr.labels.len() / 2), tr.labels.last()) {
                    text(p, Pos2::new(area.min.x, ay), Align2::LEFT_TOP, a, reg(11.0), DIM);
                    if w.w >= 2 {
                        text(p, Pos2::new(area.center().x, ay), Align2::CENTER_TOP, b, reg(11.0), DIM);
                    }
                    text(p, Pos2::new(area.max.x, ay), Align2::RIGHT_TOP, z, reg(11.0), DIM);
                }
            }
            "models" | "projects" => {
                let is_models = w.id == "models";
                let (title, ic, items) = if is_models { ("Models", "models", &per.models) } else { ("Projects", "projects", &per.projects) };
                let cy = card_head(p, r, title, |ir| icon(p, ic, ir, DIM));
                right_label(p, r, cy, period_label);
                if items.is_empty() {
                    text(p, Pos2::new(x0, body), Align2::LEFT_TOP, "Nothing in this period.", reg(12.5), DIM);
                    return;
                }
                let cap = if w.h >= 2 { 10 } else { 5 };
                let max = items.iter().take(cap).map(|i| i.cost).fold(0.01, f64::max);
                let total_cost = per.cost.max(0.01);
                let vw = if w.w >= 2 { 92.0 } else { 52.0 };
                let bw = if w.w >= 2 { 150.0 } else if is_models { 46.0 } else { 64.0 };
                let icon_off = if is_models { 16.0 } else { 0.0 };
                let name_w = (x1 - x0 - vw - bw - 16.0 - icon_off).max(40.0);
                let mut y = body;
                for it in items.iter().take(cap) {
                    let ly = y + 8.5;
                    if let Some(prov) = it.provider {
                        logo(p, prov, icon_rect(x0, ly, 11.0), None);
                    }
                    fit(p, Pos2::new(x0 + icon_off, y), &it.name, reg(12.5), TEXT, name_w);
                    let col = it.provider.map(provider_color).unwrap_or(Color32::from_rgb(0xe6, 0xe6, 0xe6));
                    let mw = (bw * (it.cost / max) as f32).max(bw * 0.06);
                    p.rect_filled(Rect::from_min_size(Pos2::new(x0 + icon_off + name_w + 8.0, ly - 2.5), Vec2::new(mw, 5.0)), 2.5, col);
                    let val = if w.w >= 2 {
                        format!("{} ({:.0}%)", money(it.cost), (it.cost / total_cost * 100.0).clamp(0.0, 100.0))
                    } else {
                        money(it.cost)
                    };
                    text(p, Pos2::new(x1, ly), Align2::RIGHT_CENTER, val, reg(12.5), TEXT);
                    y += 18.0 + 7.0;
                }
            }
            "activity" => {
                let a = &c.snap.activity;
                let cy = card_head(p, r, "Activity", |ir| icon(p, "activity", ir, DIM));
                if a.streak > 0 {
                    let sr = right_label(p, r, cy, "");
                    let st = text(p, Pos2::new(sr.max.x, cy), Align2::RIGHT_CENTER, format!("🔥 {}", a.streak), reg(12.0), WARN);
                    hover_tip(ui, "streak", st, "Days in a row");
                }
                let max = a.days.iter().cloned().fold(0.01, f64::max);
                if w.w == 1 {
                    // Compact 1x1: last 9 weeks + total
                    let keep = 63usize.min(a.days.len());
                    let start = a.days.len() - keep;
                    let first_sub = a.first_day + chrono::Duration::days(start as i64);
                    let pad = first_sub.weekday().num_days_from_monday() as usize;
                    for (k, cost) in a.days[start..].iter().enumerate() {
                        let slot = pad + k;
                        let cr = Rect::from_min_size(Pos2::new(x0 + (slot / 7) as f32 * 11.5, body + (slot % 7) as f32 * 11.5), Vec2::splat(9.0));
                        let col = if *cost > 0.0 {
                            let level = 0.25 + 0.75 * (cost / max).sqrt();
                            Color32::from_white_alpha((level * 255.0) as u8)
                        } else {
                            Color32::from_rgb(0x23, 0x23, 0x26)
                        };
                        p.rect_filled(cr, R_CELL, col);
                        let d = first_sub + chrono::Duration::days(k as i64);
                        hover_tip(ui, ("heat", start + k), cr, format!("{} — {}", d.format("%b %-d, %Y"), money(*cost)));
                    }
                    let ix = x0 + 10.0 * 11.5 + 10.0;
                    let big = text(p, Pos2::new(ix, body), Align2::LEFT_TOP, money(a.total), bold(19.0), TEXT);
                    text(p, Pos2::new(ix, big.max.y + 2.0), Align2::LEFT_TOP, "13 weeks", reg(11.5), DIM);
                    text(p, Pos2::new(ix, big.max.y + 24.0), Align2::LEFT_TOP, format!("{} active d", a.active_days), reg(11.5), DIM);
                } else {
                    let step = if w.h >= 2 { 15.5 } else { 13.0 };
                    let cell = if w.h >= 2 { 12.0 } else { 10.0 };
                    let pad = a.first_day.weekday().num_days_from_monday() as usize;
                    for (k, cost) in a.days.iter().enumerate() {
                        let slot = pad + k;
                        let cr = Rect::from_min_size(Pos2::new(x0 + (slot / 7) as f32 * step, body + (slot % 7) as f32 * step), Vec2::splat(cell));
                        let col = if *cost > 0.0 {
                            let level = 0.25 + 0.75 * (cost / max).sqrt();
                            Color32::from_white_alpha((level * 255.0) as u8)
                        } else {
                            Color32::from_rgb(0x23, 0x23, 0x26)
                        };
                        p.rect_filled(cr, R_CELL, col);
                        if k + 1 == a.days.len() {
                            p.rect_stroke(cr, R_CELL, Stroke::new(1.0, Color32::from_rgb(0xbb, 0xbb, 0xbb)), egui::StrokeKind::Outside);
                        }
                        let d = a.first_day + chrono::Duration::days(k as i64);
                        hover_tip(ui, ("heat", k), cr, format!("{} — {}", d.format("%b %-d, %Y"), money(*cost)));
                    }
                    let ix = x0 + 13.0 * step + 18.0;
                    let big = text(p, Pos2::new(ix, body), Align2::LEFT_TOP, money(a.total), bold(26.0), TEXT);
                    text(p, Pos2::new(ix, big.max.y), Align2::LEFT_TOP, "13 weeks", reg(12.5), DIM);
                    let mut ky = big.max.y + 16.0 + 10.0;
                    let busiest = if a.busiest_cost > 0.0 {
                        format!("{} {}, {}", MON_EN[a.busiest_day.month0() as usize], a.busiest_day.day(), money(a.busiest_cost))
                    } else {
                        "—".into()
                    };
                    let since = a.since.map(|d| format!("Total since {} {}, {}", MON_EN[d.month0() as usize], d.day(), d.year())).unwrap_or_else(|| "Total".into());
                    for (k, v) in [("Active days".to_string(), a.active_days.to_string()), ("Busiest day".into(), busiest), (since, money(a.all_total))] {
                        ky += 4.0;
                        text(p, Pos2::new(ix, ky), Align2::LEFT_TOP, k, reg(12.5), DIM);
                        text(p, Pos2::new(x1, ky), Align2::RIGHT_TOP, v, reg(12.5), TEXT);
                        ky += 17.0;
                    }
                }
            }
            "awake" => {
                use crate::awake::Keep;
                let cy = card_head(p, r, "Keep awake", |ir| icon(p, "awake", ir, DIM));
                let current = match self.awake.keep {
                    Keep::Off => {
                        if crate::awake::for_agents() {
                            right_label(p, r, cy, if w.w >= 2 { "Awake for agents" } else { "Agents" });
                        }
                        Awake::Off
                    }
                    Keep::Forever => Awake::Keep(None),
                    Keep::For { minutes, ends } => {
                        right_label(p, r, cy, &format!("{} left", until(ends - c.now)));
                        Awake::Keep(Some(minutes))
                    }
                };
                let button = |id: &str, br: Rect, tip: &str| -> (bool, bool) {
                    let resp = ui.interact(br, egui::Id::NULL.with("ai").with(("awake", id)), Sense::click());
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let out = (resp.hovered(), resp.clicked());
                    if !tip.is_empty() {
                        resp.on_hover_text(tip);
                    }
                    out
                };

                let action_y = if w.w >= 2 {
                    let track = Rect::from_min_size(Pos2::new(x0, body), Vec2::new(x1 - x0, 28.0));
                    p.rect_filled(track, R_CONTROL, TRACK);
                    let bw = (track.width() - 4.0) / AWAKE.len() as f32;
                    for (k, (choice, label)) in AWAKE.iter().enumerate() {
                        let br = Rect::from_min_size(Pos2::new(track.min.x + 2.0 + k as f32 * bw, track.min.y + 2.0), Vec2::new(bw, 24.0));
                        let (hovered, clicked) = button(label, br, if *choice == Awake::Keep(None) { "Until you turn it off" } else { "" });
                        let on = *choice == current;
                        if on {
                            p.rect_filled(br, R_CONTROL_INNER, if *choice == Awake::Off { Color32::from_rgb(0x55, 0x55, 0x5a) } else { BLUE });
                        }
                        text(p, br.center(), Align2::CENTER_CENTER, label, if on { sb(12.5) } else { reg(12.5) }, if on || hovered { TEXT } else { DIM });
                        if clicked {
                            actions.push(Action::Awake(*choice));
                        }
                    }
                    body + 36.0
                } else {
                    // Compact 1x1: two rows of duration pills
                    let rows = [&AWAKE[0..4], &AWAKE[4..7]];
                    for (ri, slice) in rows.iter().enumerate() {
                        let ry = body + ri as f32 * 32.0;
                        let track = Rect::from_min_size(Pos2::new(x0, ry), Vec2::new(x1 - x0, 26.0));
                        p.rect_filled(track, R_CONTROL, TRACK);
                        let bw = (track.width() - 4.0) / slice.len() as f32;
                        for (k, (choice, label)) in slice.iter().enumerate() {
                            let br = Rect::from_min_size(Pos2::new(track.min.x + 2.0 + k as f32 * bw, track.min.y + 2.0), Vec2::new(bw, 22.0));
                            let (hovered, clicked) = button(label, br, if *choice == Awake::Keep(None) { "Until you turn it off" } else { "" });
                            let on = *choice == current;
                            if on {
                                p.rect_filled(br, R_CONTROL_INNER, if *choice == Awake::Off { Color32::from_rgb(0x55, 0x55, 0x5a) } else { BLUE });
                            }
                            text(p, br.center(), Align2::CENTER_CENTER, label, if on { sb(12.0) } else { reg(12.0) }, if on || hovered { TEXT } else { DIM });
                            if clicked {
                                actions.push(Action::Awake(*choice));
                            }
                        }
                    }
                    body + 66.0
                };

                let bw = (x1 - x0 - 8.0) / 2.0;
                let labels = if w.w >= 2 { ["Screens off", "Go to bed"] } else { ["Screens", "Bed"] };
                for (k, (label, ic, tip)) in [
                    (labels[0], "screen_off", "The PC stays awake. A key or click turns the screens on again."),
                    (labels[1], "bed", "Screens off now. The PC sleeps 10 minutes after the last agent is done. A key or click cancels."),
                ]
                .into_iter()
                .enumerate()
                {
                    let br = Rect::from_min_size(Pos2::new(x0 + k as f32 * (bw + 8.0), action_y), Vec2::new(bw, 28.0));
                    let (hovered, clicked) = button(label, br, tip);
                    p.rect_filled(br, R_CONTROL, if hovered { Color32::from_rgb(0x38, 0x38, 0x3c) } else { TRACK });
                    let g = p.layout_no_wrap(label.to_string(), reg(12.5), TEXT);
                    let left = br.center().x - (g.size().x + 21.0) / 2.0;
                    icon(p, ic, icon_rect(left, br.center().y, 14.0), TEXT);
                    p.galley(Pos2::new(left + 21.0, br.center().y - g.size().y / 2.0), g, TEXT);
                    if clicked {
                        actions.push(if k == 0 { Action::ScreensOff } else { Action::GoToBed });
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(at: Pos2) -> Vec<Action> {
        click_with(at, None)
    }

    fn click_with(at: Pos2, dictation: Option<bool>) -> Vec<Action> {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::host::fonts());
        let mut s = Settings::default();
        s.widgets.retain(|w| w.id == "awake");
        let mut view = PanelView { dictation, ..Default::default() };
        let mut actions = vec![];
        let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        for (i, events) in [vec![], vec![egui::Event::PointerMoved(at)], vec![press(true)], vec![press(false)]].into_iter().enumerate() {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(WIDTH, 400.0))), time: Some(i as f64 * 0.05), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                view.ui(ui, &Snapshot::default(), &s, 400.0, &mut actions);
            });
            out.textures_delta.clear();
        }
        actions
    }

    #[test]
    fn dictation_button_shows_only_when_set_up() {
        let left = WIDTH / 2.0 + GRID_GAP / 2.0;
        let width = WIDTH - PANEL_PAD - left;
        // the middle one of n buttons
        let at = |k: f32, n: f32| Pos2::new(left + width * (k + 0.5) / n, PANEL_PAD + BAR_H / 2.0);
        assert!(matches!(click_with(at(2.0, 5.0), Some(false))[..], [Action::PauseDictation(true)]));
        assert!(matches!(click_with(at(2.0, 5.0), Some(true))[..], [Action::PauseDictation(false)]));
        assert!(matches!(click_with(at(3.0, 5.0), Some(true))[..], [Action::Settings]));
        assert!(matches!(click(at(2.0, 4.0))[..], [Action::Settings]));
        assert!(matches!(click(at(1.0, 4.0))[..], [Action::SaveHistory]));
    }

    #[test]
    fn awake_card_buttons_react() {
        let y = PANEL_PAD + HEAD_H + CARD_PAD_Y + 28.0 + 14.0;
        assert!(matches!(click(Pos2::new(67.0, y))[..], [Action::Awake(Awake::Off)]));
        assert!(matches!(click(Pos2::new(202.0, y))[..], [Action::Awake(Awake::Keep(Some(60)))]));
        assert!(matches!(click(Pos2::new(473.0, y))[..], [Action::Awake(Awake::Keep(None))]));
        assert!(matches!(click(Pos2::new(148.0, y + 36.0))[..], [Action::ScreensOff]));
        assert!(matches!(click(Pos2::new(391.0, y + 36.0))[..], [Action::GoToBed]));
    }
}
