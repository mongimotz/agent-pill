//! The panel that opens from the pill: cards with limits, spending, running
//! sessions, trend, models, projects and activity. Drawn with egui's painter
//! to the same measures as the former web page.

use crate::host::{bold, reg, sb};
use crate::look::*;
use crate::settings::Settings;
use crate::stats::{Snapshot, PERIODS};
use chrono::Datelike;
use egui::text::{LayoutJob, TextWrapping};
use egui::{Align2, Color32, CursorIcon, FontId, Painter, Pos2, Rect, Sense, Stroke, Ui, Vec2};

pub const WIDTH: f32 = 540.0;
const PAD: f32 = 17.0; // border + padding
const GAP: f32 = 10.0;
const HEAD_H: f32 = 41.0;
const MON_EN: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

pub enum Action {
    Period(String),
    Settings,
    SaveHistory,
    Quit,
    Close,
    Awake(Awake),
    ScreensOff,
    GoToBed,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Awake {
    Off,
    /// Minutes; None: until turned off.
    Keep(Option<i64>),
}

const AWAKE: [(Awake, &str); 7] = [
    (Awake::Off, "Off"), (Awake::Keep(Some(30)), "30m"), (Awake::Keep(Some(60)), "1h"), (Awake::Keep(Some(120)), "2h"),
    (Awake::Keep(Some(240)), "4h"), (Awake::Keep(Some(480)), "8h"), (Awake::Keep(None), "∞"),
];

#[derive(Default)]
pub struct PanelView {
    menu: bool,
    hover_bar: Option<usize>,
    scroll: f32,
    pub awake: crate::awake::State,
}

#[derive(Clone, Copy, PartialEq)]
enum Tile {
    Limit(u8),
    Spend,
    Now,
    Trend,
    Models,
    Projects,
    Activity,
    Awake,
}

impl Tile {
    fn half(self) -> bool {
        !matches!(self, Tile::Trend | Tile::Activity | Tile::Awake)
    }
}

struct Ctx<'a> {
    snap: &'a Snapshot,
    s: &'a Settings,
    now: i64,
    pi: usize,
    menu_open: bool,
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
    p.layout(t.to_string(), font, DIM, w).size().y
}

fn hover_tip(ui: &Ui, id: impl std::hash::Hash + std::fmt::Debug, r: Rect, tip: impl Into<String>, enabled: bool) {
    if enabled {
        ui.interact(r, egui::Id::NULL.with("ai").with(id), Sense::hover()).on_hover_text(tip.into());
    }
}

/// Card header: icon or logo, title, and space on the right.
fn card_head(p: &Painter, r: Rect, title: &str, draw_icon: impl FnOnce(Rect)) -> f32 {
    let cy = r.min.y + 12.0 + 9.0;
    draw_icon(icon_rect(r.min.x + 14.0, cy, 14.0));
    text(p, Pos2::new(r.min.x + 14.0 + 21.0, cy), Align2::LEFT_CENTER, title, sb(13.0), TEXT);
    cy
}

fn right_label(p: &Painter, r: Rect, cy: f32, t: &str) -> Rect {
    text(p, Pos2::new(r.max.x - 14.0, cy), Align2::RIGHT_CENTER, t, reg(12.0), DIM)
}

impl PanelView {
    fn tiles(&self, c: &Ctx) -> Vec<Tile> {
        let mut out = vec![];
        for card in c.s.cards.iter().filter(|k| k.on || (k.id == "awake" && self.awake.active())) {
            match card.id.as_str() {
                "limits" => {
                    for &i in &c.s.provider_order {
                        let p = &c.snap.providers[i as usize];
                        if p.show && p.reports_limits {
                            out.push(Tile::Limit(i));
                        }
                    }
                }
                "spending" => out.push(Tile::Spend),
                "now" => out.push(Tile::Now),
                "trend" => out.push(Tile::Trend),
                "models" => out.push(Tile::Models),
                "projects" => out.push(Tile::Projects),
                "activity" => out.push(Tile::Activity),
                "awake" => out.push(Tile::Awake),
                _ => {}
            }
        }
        out
    }

    fn height(&self, t: Tile, c: &Ctx, p: &Painter, w: f32) -> f32 {
        let body = match t {
            Tile::Limit(i) => {
                let pr = &c.snap.providers[i as usize];
                let n = pr.limits.len() as f32;
                if n > 0.0 {
                    n * 29.0 + (n - 1.0) * 9.0
                } else {
                    let msg = pr.error.clone().unwrap_or_else(|| "Limits appear after the next reply".into());
                    wrapped_height(p, &msg, reg(12.0), w - 28.0)
                }
            }
            Tile::Spend => 35.0 + 24.0 + 16.0,
            Tile::Now => {
                if !c.snap.live.is_empty() {
                    let n = c.snap.live.len() as f32;
                    n * 37.0 + (n - 1.0) * 9.0
                } else {
                    let n = c.snap.providers.iter().filter(|p| p.show).count() as f32;
                    if n > 0.0 { n * 18.0 + (n - 1.0) * 9.0 } else { 17.0 }
                }
            }
            Tile::Trend => 92.0 + 6.0 + 15.0,
            Tile::Models | Tile::Projects => {
                let per = &c.snap.periods[c.pi];
                let n = if t == Tile::Models { per.models.len() } else { per.projects.len() } as f32;
                if n > 0.0 { n * 17.0 + (n - 1.0) * 7.0 } else { 17.0 }
            }
            Tile::Activity => 124.0,
            Tile::Awake => 28.0 + 8.0 + 28.0,
        };
        12.0 + 28.0 + body + 13.0
    }

    /// Lays out and draws the panel. Returns the full content height in points.
    pub fn ui(&mut self, root: &mut Ui, snap: &Snapshot, s: &Settings, max_h: f32, actions: &mut Vec<Action>) -> f32 {
        let mut total = 0.0;
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(root, |ui| {
            total = self.draw(ui, snap, s, max_h, actions);
        });
        root.ctx().request_repaint_after(std::time::Duration::from_millis(1000));
        total
    }

    fn draw(&mut self, ui: &mut Ui, snap: &Snapshot, s: &Settings, max_h: f32, actions: &mut Vec<Action>) -> f32 {
        let c = Ctx { snap, s, now: now_ms(), pi: crate::stats::period_index(&s.period), menu_open: self.menu };
        let painter = ui.painter().clone();
        let inner_w = WIDTH - 2.0 * PAD;
        let half_w = (inner_w - GAP) / 2.0;

        // rows of tiles: halves pair up, a lone half takes the row
        let tiles = self.tiles(&c);
        let mut rows: Vec<(Vec<Tile>, f32)> = vec![];
        let mut i = 0;
        while i < tiles.len() {
            let t = tiles[i];
            if t.half() && tiles.get(i + 1).is_some_and(|n| n.half()) {
                let n = tiles[i + 1];
                let h = self.height(t, &c, &painter, half_w).max(self.height(n, &c, &painter, half_w));
                rows.push((vec![t, n], h));
                i += 2;
            } else {
                rows.push((vec![t], self.height(t, &c, &painter, inner_w)));
                i += 1;
            }
        }
        let mut content = HEAD_H + rows.iter().map(|r| r.1).sum::<f32>() + GAP * rows.len().saturating_sub(1) as f32;
        if rows.is_empty() {
            content += 60.0;
        }
        if snap.prices_missing {
            content += GAP + 40.0;
        }
        let total = content + 2.0 * PAD;
        let visible = total.min(max_h);

        // frame
        let frame = Rect::from_min_size(Pos2::ZERO, Vec2::new(WIDTH, visible)).shrink(0.5);
        painter.rect_filled(frame, 26.0, Color32::BLACK);
        painter.rect_stroke(frame, 26.0, Stroke::new(1.0, Color32::from_rgb(0x26, 0x26, 0x28)), egui::StrokeKind::Inside);

        // scrolling when the screen is too small
        let max_scroll = (total - visible).max(0.0);
        let wheel = ui.ctx().input(|i| i.smooth_scroll_delta.y);
        self.scroll = (self.scroll - wheel).clamp(0.0, max_scroll);
        let clip = Rect::from_min_size(Pos2::new(1.0, 1.0), Vec2::new(WIDTH - 2.0, visible - 2.0));
        let p = painter.with_clip_rect(clip);
        let top = PAD - self.scroll;

        // header
        let hy = top + 2.0 + 12.5;
        text(&p, Pos2::new(PAD + 4.0, hy), Align2::LEFT_CENTER, "AI Agents", bold(19.0), TEXT);
        let dots = Rect::from_center_size(Pos2::new(WIDTH - PAD - 4.0 - 14.0, hy), Vec2::new(30.0, 24.0));
        let (hover, clicked, pointer) = ui.ctx().input(|i| (i.pointer.hover_pos(), i.pointer.primary_clicked(), i.pointer.interact_pos()));
        let dots_hover = hover.is_some_and(|h| dots.contains(h));
        text(&p, dots.center(), Align2::CENTER_CENTER, "···", reg(18.0), if dots_hover || self.menu { TEXT } else { DIM });
        if dots_hover {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        // cards
        let mut y = top + HEAD_H;
        if rows.is_empty() {
            text(&p, Pos2::new(WIDTH / 2.0, y + 30.0), Align2::CENTER_CENTER, "Choose in Settings what shows here.", reg(13.0), DIM);
        }
        for (row, h) in &rows {
            let mut x = PAD;
            let w = if row.len() == 2 { half_w } else { inner_w };
            for t in row {
                let r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, *h));
                if r.max.y > 0.0 && r.min.y < visible {
                    p.rect_filled(r, 16.0, CARD);
                    self.card(ui, &p, *t, r, &c, hover, actions);
                }
                x += w + GAP;
            }
            y += h + GAP;
        }
        if snap.prices_missing {
            let r = Rect::from_min_size(Pos2::new(PAD, y), Vec2::new(inner_w, 40.0));
            p.rect_filled(r, 16.0, CARD);
            text(&p, Pos2::new(r.min.x + 14.0, r.center().y), Align2::LEFT_CENTER, "Price list not loaded: costs are missing.", reg(12.0), DIM);
        }

        // menu
        let mut menu_click_used = false;
        if self.menu {
            let items: Vec<(Option<&str>, String, bool)> = {
                let mut v = vec![(None, "Period".to_string(), false)];
                for (k, label) in PERIODS {
                    v.push((Some(k), label.to_string(), s.period == k));
                }
                v.push((Some("-"), String::new(), false));
                v.push((Some("settings"), "Settings…".into(), false));
                v.push((Some("save"), "Save history now".into(), false));
                v.push((Some("quit"), "Quit".into(), false));
                v
            };
            let mw = 180.0;
            let mh: f32 = items.iter().map(|(k, _, _)| match k { None => 24.0, Some("-") => 9.0, _ => 30.0 }).sum::<f32>() + 8.0;
            let mr = Rect::from_min_size(Pos2::new(dots.max.x - mw, dots.max.y + 2.0), Vec2::new(mw, mh));
            let lp = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::NULL.with("ai").with("menu")));
            lp.rect_filled(mr, 10.0, Color32::from_rgb(0x1d, 0x1d, 0x20));
            lp.rect_stroke(mr, 10.0, Stroke::new(1.0, Color32::from_rgb(0x2f, 0x2f, 0x33)), egui::StrokeKind::Inside);
            let mut iy = mr.min.y + 4.0;
            for (k, label, sel) in &items {
                match k {
                    None => {
                        text(&lp, Pos2::new(mr.min.x + 14.0, iy + 14.0), Align2::LEFT_CENTER, label, reg(11.5), DIM);
                        iy += 24.0;
                    }
                    Some("-") => {
                        lp.line_segment([Pos2::new(mr.min.x + 6.0, iy + 4.5), Pos2::new(mr.max.x - 6.0, iy + 4.5)], Stroke::new(1.0, Color32::from_rgb(0x2f, 0x2f, 0x33)));
                        iy += 9.0;
                    }
                    Some(key) => {
                        let ir = Rect::from_min_size(Pos2::new(mr.min.x + 4.0, iy), Vec2::new(mw - 8.0, 30.0));
                        if hover.is_some_and(|h| ir.contains(h)) {
                            lp.rect_filled(ir, 6.0, Color32::from_rgb(0x2a, 0x2a, 0x2e));
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        text(&lp, Pos2::new(ir.min.x + 10.0, ir.center().y), Align2::LEFT_CENTER, label, reg(13.0), TEXT);
                        if *sel {
                            text(&lp, Pos2::new(ir.max.x - 10.0, ir.center().y), Align2::RIGHT_CENTER, "✓", reg(13.0), BLUE);
                        }
                        if clicked && pointer.is_some_and(|q| ir.contains(q)) {
                            menu_click_used = true;
                            self.menu = false;
                            actions.push(match *key {
                                "settings" => Action::Settings,
                                "save" => Action::SaveHistory,
                                "quit" => Action::Quit,
                                k => Action::Period(k.to_string()),
                            });
                        }
                        iy += 30.0;
                    }
                }
            }
            if clicked && !menu_click_used && pointer.is_some_and(|q| !mr.contains(q) && !dots.contains(q)) {
                self.menu = false;
            }
        }
        if clicked && pointer.is_some_and(|q| dots.contains(q)) {
            self.menu = !self.menu;
        }
        if ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.menu {
                self.menu = false;
            } else {
                actions.push(Action::Close);
            }
        }
        total
    }

    fn card(&mut self, ui: &Ui, p: &Painter, t: Tile, r: Rect, c: &Ctx, hover: Option<Pos2>, actions: &mut Vec<Action>) {
        let tips = !c.menu_open;
        let period_label = PERIODS[c.pi].1;
        let per = &c.snap.periods[c.pi];
        let x0 = r.min.x + 14.0;
        let x1 = r.max.x - 14.0;
        let body = r.min.y + 12.0 + 28.0;
        match t {
            Tile::Limit(i) => {
                let pr = &c.snap.providers[i as usize];
                let color = PROVIDER[i as usize];
                let cy = card_head(p, r, NAMES[i as usize], |ir| logo(p, i, ir, None));
                let mut rx = x1;
                if c.snap.live.iter().any(|l| l.provider == i) {
                    p.circle_filled(Pos2::new(rx - 3.5, cy), 3.5, color);
                    rx -= 7.0 + 7.0;
                }
                if !pr.plan.is_empty() {
                    let g = p.layout_no_wrap(pr.plan.clone(), sb(11.0), color);
                    let br = Rect::from_min_size(Pos2::new(rx - g.size().x - 14.0, cy - g.size().y / 2.0 - 1.0), Vec2::new(g.size().x + 14.0, g.size().y + 2.0));
                    p.rect_filled(br, 99.0, color.gamma_multiply(0.18));
                    p.galley(Pos2::new(br.min.x + 7.0, br.min.y + 1.0), g, color);
                }
                if pr.limits.is_empty() {
                    let msg = pr.error.clone().unwrap_or_else(|| "Limits appear after the next reply".into());
                    let g = p.layout(msg, reg(12.0), DIM, x1 - x0);
                    p.galley(Pos2::new(x0, body), g, DIM);
                    return;
                }
                let left = c.s.limits_as == "left";
                let mut y = body;
                for (k, w) in pr.limits.iter().enumerate() {
                    let row_r = Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + 29.0));
                    let ly = y + 8.0;
                    let lr = text(p, Pos2::new(x0, ly), Align2::LEFT_CENTER, card_tag(w), reg(12.5), TEXT);
                    let remain = w.resets_at.map(|r| r - c.now);
                    if let Some(rem) = remain {
                        let ir = icon_rect(lr.max.x + 6.0, ly + 0.5, 10.0);
                        icon(p, "sync", ir, DIM);
                        text(p, Pos2::new(ir.max.x + 3.0, ly), Align2::LEFT_CENTER, until(rem), reg(12.0), DIM);
                    }
                    let pct = shown_pct(w, c.s);
                    let warn = w.used >= c.s.limit_at;
                    let label = format!("{}{:.0}%{}", if warn { "⚠ " } else { "" }, pct, if left { " left" } else { "" });
                    text(p, Pos2::new(x1, ly), Align2::RIGHT_CENTER, label, sb(12.5), if warn { WARN } else { TEXT });
                    let bar = Rect::from_min_size(Pos2::new(x0, y + 22.0), Vec2::new(x1 - x0, 7.0));
                    p.rect_filled(bar, 4.0, TRACK);
                    let fill = Rect::from_min_size(bar.min, Vec2::new(bar.width() * (pct / 100.0) as f32, 7.0));
                    if fill.width() > 0.5 {
                        p.rect_filled(fill, 4.0, if warn { WARN } else { color });
                    }
                    if let Some(rem) = remain {
                        let mut pace = (100.0 - (rem as f64 / 60000.0) / w.minutes * 100.0).clamp(0.0, 100.0);
                        if left {
                            pace = 100.0 - pace;
                        }
                        let px = bar.min.x + bar.width() * (pace / 100.0) as f32;
                        p.rect_filled(Rect::from_min_size(Pos2::new(px - 1.0, bar.min.y - 2.0), Vec2::new(2.0, 11.0)), 1.0, Color32::from_rgb(0xe8, 0xe8, 0xe8));
                    }
                    hover_tip(ui, ("lim", i, k), row_r, limit_tip(w, c.now), tips);
                    y += 29.0 + 9.0;
                }
            }
            Tile::Spend => {
                let cy = card_head(p, r, "Spending", |ir| icon(p, "spending", ir, DIM));
                right_label(p, r, cy, period_label);
                let big = text(p, Pos2::new(x0, body), Align2::LEFT_TOP, money(per.cost), bold(26.0), TEXT);
                text(p, Pos2::new(big.max.x + 6.0, big.max.y - 9.0), Align2::LEFT_BOTTOM, "API value", reg(12.0), DIM);
                let sy = body + 35.0 + 10.0;
                let sum: f64 = per.by.iter().sum();
                let w = x1 - x0;
                if sum > 0.0 {
                    let parts: Vec<usize> = c.s.provider_order.iter().map(|&k| k as usize).filter(|&k| per.by[k] > 0.0).collect();
                    let gaps = 3.0 * parts.len().saturating_sub(1) as f32;
                    let mut sx = x0;
                    for k in parts {
                        let pw = (w - gaps) * (per.by[k] / sum) as f32;
                        let sr = Rect::from_min_size(Pos2::new(sx, sy), Vec2::new(pw, 5.0));
                        p.rect_filled(sr, 3.0, PROVIDER[k]);
                        hover_tip(ui, ("stack", k), sr.expand(3.0), format!("{} {}", NAMES[k], money(per.by[k])), tips);
                        sx += pw + 3.0;
                    }
                } else {
                    p.rect_filled(Rect::from_min_size(Pos2::new(x0, sy), Vec2::new(w, 5.0)), 3.0, TRACK);
                }
                text(p, Pos2::new(x0, sy + 5.0 + 9.0), Align2::LEFT_TOP, format!("{} tokens · {:.0}% from cache", tokens(per.tokens), per.cache_pct), reg(12.5), DIM);
            }
            Tile::Now => {
                let cy = card_head(p, r, "Now", |ir| icon(p, "now", ir, DIM));
                if let Some(l) = c.snap.live.first() {
                    p.circle_filled(Pos2::new(x1 - 3.5, cy), 3.5, PROVIDER[l.provider as usize]);
                }
                let mut y = body;
                if !c.snap.live.is_empty() {
                    for l in &c.snap.live {
                        let ly = y + 9.0;
                        logo(p, l.provider, icon_rect(x0, ly, 14.0), None);
                        let t = text(p, Pos2::new(x1, ly), Align2::RIGHT_CENTER, clock(c.now - l.started), sb(13.0), PROVIDER[l.provider as usize]);
                        let name = if l.project.is_empty() { "—" } else { &l.project };
                        fit(p, Pos2::new(x0 + 21.0, ly - 9.0), name, sb(13.0), TEXT, t.min.x - x0 - 30.0);
                        let sub = format!("{} · {} written · {}", l.model, tokens(l.written), money(l.cost));
                        fit(p, Pos2::new(x0 + 21.0, y + 21.0), &sub, reg(12.0), DIM, x1 - x0 - 21.0);
                        y += 37.0 + 9.0;
                    }
                } else {
                    let shown: Vec<usize> = c.s.provider_order.iter().map(|&k| k as usize).filter(|&k| c.snap.providers[k].show).collect();
                    if shown.is_empty() {
                        text(p, Pos2::new(x0, y), Align2::LEFT_TOP, "No session running.", reg(12.5), DIM);
                    }
                    for k in shown {
                        let ly = y + 9.0;
                        logo(p, k as u8, icon_rect(x0, ly, 14.0), None);
                        text(p, Pos2::new(x0 + 21.0, ly), Align2::LEFT_CENTER, NAMES[k], sb(13.0), TEXT);
                        text(p, Pos2::new(x1, ly), Align2::RIGHT_CENTER, "Ready", reg(12.5), DIM);
                        y += 18.0 + 9.0;
                    }
                }
            }
            Tile::Trend => {
                let tr = &per.trend;
                let cy = card_head(p, r, "Trend", |ir| icon(p, "trend", ir, DIM));
                let area = Rect::from_min_max(Pos2::new(x0, body + 4.0), Pos2::new(x1, body + 92.0));
                let n = tr.bars.len().max(1);
                let gap = if n > 24 { 2.0 } else { 4.0 };
                let bw = (area.width() - gap * (n - 1) as f32) / n as f32;
                let max = tr.bars.iter().map(|h| h.iter().sum::<f64>()).fold(0.01, f64::max);
                let hovered = if tips { hover.filter(|h| area.expand2(Vec2::new(0.0, 4.0)).contains(*h)) } else { None };
                self.hover_bar = hovered.map(|h| (((h.x - area.min.x) / (bw + gap)) as usize).min(n - 1));
                for (k, h) in tr.bars.iter().enumerate() {
                    let bx = area.min.x + k as f32 * (bw + gap);
                    p.rect_filled(Rect::from_min_size(Pos2::new(bx, area.max.y - 2.0), Vec2::new(bw, 2.0)), 1.0, TRACK);
                    let mut by = area.max.y;
                    let segs: Vec<usize> = c.s.provider_order.iter().map(|&j| j as usize).filter(|&j| h[j] > 0.0).collect();
                    for (si, j) in segs.iter().enumerate() {
                        let sh = (h[*j] / max) as f32 * area.height();
                        let mut col = PROVIDER[*j];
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
                    Some((k, b)) => format!("{} · {}", tr.labels[k], money(b.iter().sum())),
                    None => format!("{period_label} · {}", money(per.cost)),
                };
                right_label(p, r, cy, &hdr);
                let ay = area.max.y + 6.0;
                if let (Some(a), Some(b), Some(z)) = (tr.labels.first(), tr.labels.get(tr.labels.len() / 2), tr.labels.last()) {
                    text(p, Pos2::new(x0, ay), Align2::LEFT_TOP, a, reg(11.0), DIM);
                    text(p, Pos2::new((x0 + x1) / 2.0, ay), Align2::CENTER_TOP, b, reg(11.0), DIM);
                    text(p, Pos2::new(x1, ay), Align2::RIGHT_TOP, z, reg(11.0), DIM);
                }
            }
            Tile::Models | Tile::Projects => {
                let (title, ic, items) = if t == Tile::Models { ("Models", "models", &per.models) } else { ("Projects", "projects", &per.projects) };
                let cy = card_head(p, r, title, |ir| icon(p, ic, ir, DIM));
                right_label(p, r, cy, period_label);
                if items.is_empty() {
                    text(p, Pos2::new(x0, body), Align2::LEFT_TOP, "Nothing in this period.", reg(12.5), DIM);
                    return;
                }
                let max = items.iter().map(|i| i.cost).fold(0.01, f64::max);
                let (vw, bw) = (56.0, 70.0);
                let name_w = x1 - x0 - vw - bw - 20.0;
                let mut y = body;
                for it in items {
                    let ly = y + 8.5;
                    fit(p, Pos2::new(x0, y), &it.name, reg(12.5), TEXT, name_w);
                    let col = it.provider.map(|k| PROVIDER[k as usize]).unwrap_or(Color32::from_rgb(0xe6, 0xe6, 0xe6));
                    let mw = (bw * (it.cost / max) as f32).max(bw * 0.06);
                    p.rect_filled(Rect::from_min_size(Pos2::new(x0 + name_w + 10.0, ly - 2.5), Vec2::new(mw, 5.0)), 3.0, col);
                    text(p, Pos2::new(x1, ly), Align2::RIGHT_CENTER, money(it.cost), reg(12.5), TEXT);
                    y += 17.0 + 7.0;
                }
            }
            Tile::Activity => {
                let a = &c.snap.activity;
                let cy = card_head(p, r, "Activity", |ir| icon(p, "activity", ir, DIM));
                if a.streak > 0 {
                    let sr = right_label(p, r, cy, "");
                    let st = text(p, Pos2::new(sr.max.x, cy), Align2::RIGHT_CENTER, format!("🔥 {}", a.streak), reg(12.0), WARN);
                    hover_tip(ui, "streak", st, "Days in a row", tips);
                }
                let max = a.days.iter().cloned().fold(0.01, f64::max);
                let pad = a.first_day.weekday().num_days_from_monday() as usize;
                for (k, cost) in a.days.iter().enumerate() {
                    let slot = pad + k;
                    let cr = Rect::from_min_size(Pos2::new(x0 + (slot / 7) as f32 * 13.0, body + (slot % 7) as f32 * 13.0), Vec2::splat(10.0));
                    let col = if *cost > 0.0 {
                        let level = 0.25 + 0.75 * (cost / max).sqrt();
                        Color32::from_white_alpha((level * 255.0) as u8)
                    } else {
                        Color32::from_rgb(0x23, 0x23, 0x26)
                    };
                    p.rect_filled(cr, 2.5, col);
                    if k + 1 == a.days.len() {
                        p.rect_stroke(cr, 2.5, Stroke::new(1.0, Color32::from_rgb(0xbb, 0xbb, 0xbb)), egui::StrokeKind::Outside);
                    }
                    let d = a.first_day + chrono::Duration::days(k as i64);
                    hover_tip(ui, ("heat", k), cr, format!("{} · {}", d.format("%b %-d, %Y"), money(*cost)), tips);
                }
                let ix = x0 + 13.0 * 13.0 + 18.0;
                let big = text(p, Pos2::new(ix, body), Align2::LEFT_TOP, money(a.total), bold(26.0), TEXT);
                text(p, Pos2::new(ix, big.max.y), Align2::LEFT_TOP, "13 weeks", reg(12.5), DIM);
                let mut ky = big.max.y + 16.0 + 10.0;
                let busiest = if a.busiest_cost > 0.0 {
                    format!("{} {} · {}", MON_EN[a.busiest_day.month0() as usize], a.busiest_day.day(), money(a.busiest_cost))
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
            Tile::Awake => {
                use crate::awake::Keep;
                let cy = card_head(p, r, "Keep awake", |ir| icon(p, "awake", ir, DIM));
                let current = match self.awake.keep {
                    Keep::Off => {
                        if crate::awake::for_agents() {
                            right_label(p, r, cy, "Awake for agents");
                        }
                        Awake::Off
                    }
                    Keep::Forever => Awake::Keep(None),
                    Keep::For { minutes, ends } => {
                        right_label(p, r, cy, &format!("{} left", until(ends - c.now)));
                        Awake::Keep(Some(minutes))
                    }
                };
                // below an open menu nothing reacts
                let button = |id: &str, br: Rect, tip: &str| -> (bool, bool) {
                    if !tips {
                        return (false, false);
                    }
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
                let track = Rect::from_min_size(Pos2::new(x0, body), Vec2::new(x1 - x0, 28.0));
                p.rect_filled(track, 8.0, TRACK);
                let w = (track.width() - 4.0) / AWAKE.len() as f32;
                for (k, (choice, label)) in AWAKE.iter().enumerate() {
                    let br = Rect::from_min_size(Pos2::new(track.min.x + 2.0 + k as f32 * w, track.min.y + 2.0), Vec2::new(w, 24.0));
                    let (hovered, clicked) = button(label, br, if *choice == Awake::Keep(None) { "Until you turn it off" } else { "" });
                    let on = *choice == current;
                    if on {
                        p.rect_filled(br, 6.0, if *choice == Awake::Off { Color32::from_rgb(0x55, 0x55, 0x5a) } else { BLUE });
                    }
                    text(p, br.center(), Align2::CENTER_CENTER, label, if on { sb(12.5) } else { reg(12.5) }, if on || hovered { TEXT } else { DIM });
                    if clicked {
                        actions.push(Action::Awake(*choice));
                    }
                }
                let bw = (x1 - x0 - 8.0) / 2.0;
                for (k, (label, ic, tip)) in [
                    ("Screens off", "screen_off", "The PC stays awake. A key or click turns the screens on again."),
                    ("Go to bed", "bed", "Screens off now. The PC sleeps 10 minutes after the last agent is done. A key or click cancels."),
                ].into_iter().enumerate() {
                    let br = Rect::from_min_size(Pos2::new(x0 + k as f32 * (bw + 8.0), body + 36.0), Vec2::new(bw, 28.0));
                    let (hovered, clicked) = button(label, br, tip);
                    p.rect_filled(br, 8.0, if hovered { Color32::from_rgb(0x38, 0x38, 0x3c) } else { TRACK });
                    let g = p.layout_no_wrap(label.to_string(), reg(12.5), TEXT);
                    let left = br.center().x - (g.size().x + 21.0) / 2.0;
                    icon(p, ic, icon_rect(left, br.center().y, 14.0), TEXT);
                    p.galley(Pos2::new(left + 21.0, br.center().y - g.size().y / 2.0), g, TEXT);
                    if clicked {
                        actions.push(if k == 0 { Action::ScreensOff } else { Action::GoToBed });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(at: Pos2) -> Vec<Action> {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::host::fonts());
        let mut s = Settings::default();
        s.cards.retain(|c| c.id == "awake");
        let mut view = PanelView::default();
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

    /// `host` gives egui the height of the content, so tips must fit in it.
    #[test]
    fn tips_stay_inside_the_panel() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::host::fonts());
        let mut s = Settings::default();
        s.cards.retain(|c| c.id == "awake" || c.id == "activity");
        s.cards.reverse();
        let mut view = PanelView::default();
        let (mut height, mut lowest, mut shapes) = (2000.0, 0.0f32, vec![]);
        for i in 0..8 {
            // on "Go to bed", the lowest button
            let at = Pos2::new(391.0, height - PAD - 13.0 - 14.0);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(WIDTH, height))),
                time: Some(i as f64),
                events: if i == 1 { vec![egui::Event::PointerMoved(at)] } else { vec![] },
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| height = view.ui(ui, &Snapshot::default(), &s, 2000.0, &mut vec![]));
            out.textures_delta.clear();
            shapes.push(out.shapes.len());
            lowest = if i < 2 { 0.0 } else { out.shapes.iter().map(|c| c.shape.visual_bounding_rect()).filter(|r| r.is_finite()).fold(lowest, |m, r| m.max(r.max.y)) };
        }
        assert!(shapes[7] > shapes[0], "no tip shown: {shapes:?}");
        assert!(lowest <= height, "{lowest} is below {height}");
    }

    #[test]
    fn awake_card_buttons_react() {
        let y = PAD + HEAD_H + 40.0 + 14.0;
        assert!(matches!(click(Pos2::new(67.0, y))[..], [Action::Awake(Awake::Off)]));
        assert!(matches!(click(Pos2::new(202.0, y))[..], [Action::Awake(Awake::Keep(Some(60)))]));
        assert!(matches!(click(Pos2::new(473.0, y))[..], [Action::Awake(Awake::Keep(None))]));
        assert!(matches!(click(Pos2::new(148.0, y + 36.0))[..], [Action::ScreensOff]));
        assert!(matches!(click(Pos2::new(391.0, y + 36.0))[..], [Action::GoToBed]));
    }
}
