//! The settings window, built after the former web page.

use crate::host::{bold, reg, sb};
use crate::look::*;
use crate::settings::{Card, Settings};
use crate::stats::{Snapshot, PERIODS};
use egui::{Align, Align2, Color32, CursorIcon, Layout, Margin, Pos2, Rect, Sense, Stroke, Ui, UiBuilder, Vec2};

pub enum Action {
    Save(Settings),
    TestNote,
    OpenFolder(String),
    SaveHistory,
}

pub struct SettingsView {
    pub s: Settings,
    dir: String,
    drag: Option<(String, Option<u8>)>,
    autostart: bool,
    autostart_err: Option<String>,
}

const GROUP: Color32 = Color32::from_rgb(0x25, 0x25, 0x27);
const CTRL: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x3d);
const CTRL_LINE: Color32 = Color32::from_rgb(0x4a, 0x4a, 0x4e);
const HR: Color32 = Color32::from_rgb(0x33, 0x33, 0x36);

const CARD_NAMES: [(&str, &str); 8] = [
    ("limits", "Limits"), ("spending", "Spending"), ("now", "Now"), ("trend", "Trend"),
    ("models", "Models"), ("projects", "Projects"), ("activity", "Activity"), ("awake", "Keep awake"),
];

fn card_name(id: &str) -> &'static str {
    CARD_NAMES.iter().find(|(k, _)| *k == id).map(|(_, n)| *n).unwrap_or("")
}

fn half(id: &str) -> bool {
    !matches!(id, "trend" | "activity" | "awake")
}

pub fn style(ctx: &egui::Context) {
    ctx.all_styles_mut(|st| {
        st.text_styles.insert(egui::TextStyle::Body, reg(12.5));
        st.text_styles.insert(egui::TextStyle::Button, reg(12.5));
        st.spacing.item_spacing = Vec2::new(8.0, 0.0);
        st.spacing.button_padding = Vec2::new(12.0, 5.0);
        st.spacing.interact_size = Vec2::new(40.0, 26.0);
        let v = &mut st.visuals;
        v.panel_fill = Color32::from_rgb(0x1c, 0x1c, 0x1e);
        v.window_fill = Color32::from_rgb(0x2c, 0x2c, 0x2e);
        v.window_stroke = Stroke::new(1.0, CTRL_LINE);
        v.selection.bg_fill = BLUE;
        v.override_text_color = Some(TEXT);
        v.extreme_bg_color = CTRL;
        for (w, fill) in [(&mut v.widgets.inactive, CTRL), (&mut v.widgets.hovered, Color32::from_rgb(0x44, 0x44, 0x48)), (&mut v.widgets.active, Color32::from_rgb(0x50, 0x50, 0x54)), (&mut v.widgets.open, CTRL)] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, CTRL_LINE);
            w.corner_radius = egui::CornerRadius::same(7);
            w.fg_stroke = Stroke::new(1.0, TEXT);
            w.expansion = 0.0;
        }
    });
}

/// Toggle switch, 40×24.
fn switch(ui: &mut Ui, on: &mut bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(40.0, 24.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
    }
    let p = ui.painter();
    p.rect_filled(r, 12.0, if *on { BLUE } else { Color32::from_rgb(0x48, 0x48, 0x4c) });
    let kx = if *on { r.min.x + 18.0 } else { r.min.x + 2.0 };
    p.circle_filled(Pos2::new(kx + 10.0, r.center().y), 10.0, Color32::WHITE);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked()
}

/// Segmented buttons.
fn seg(ui: &mut Ui, value: &mut String, opts: &[(&str, &str)]) -> bool {
    let widths: Vec<f32> = opts.iter().map(|(_, t)| ui.painter().layout_no_wrap(t.to_string(), reg(12.5), TEXT).size().x + 24.0).collect();
    let total = widths.iter().sum::<f32>() + 4.0;
    let (r, _) = ui.allocate_exact_size(Vec2::new(total, 27.0), Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(r, 7.0, CTRL);
    let mut x = r.min.x + 2.0;
    let mut changed = false;
    for ((v, t), w) in opts.iter().zip(widths) {
        let br = Rect::from_min_size(Pos2::new(x, r.min.y + 2.0), Vec2::new(w, 23.0));
        let resp = ui.interact(br, egui::Id::NULL.with("ai").with(("seg", *v)), Sense::click());
        if *value == *v {
            p.rect_filled(br, 5.0, Color32::from_rgb(0x63, 0x63, 0x66));
        }
        p.text(br.center(), Align2::CENTER_CENTER, *t, reg(12.5), TEXT);
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked() && *value != *v {
            *value = v.to_string();
            changed = true;
        }
        x += w;
    }
    changed
}

fn select<T: PartialEq + Clone>(ui: &mut Ui, id: &str, value: &mut T, opts: &[(T, String)]) -> bool {
    let current = opts.iter().find(|(v, _)| v == value).map(|(_, t)| t.clone()).unwrap_or_default();
    let mut changed = false;
    egui::ComboBox::from_id_salt(id).selected_text(current).show_ui(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        for (v, t) in opts {
            if ui.selectable_label(v == value, t).clicked() && v != value {
                *value = v.clone();
                changed = true;
            }
        }
    });
    changed
}

fn button(ui: &mut Ui, label: &str) -> bool {
    let b = ui.add(egui::Button::new(label));
    if b.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    b.clicked()
}

enum Ico {
    Kind(&'static str),
    Logo(u8),
}

/// Icon tile, title, wrapped subtitle and a control on the right.
fn row(ui: &mut Ui, ico: Ico, title: &str, sub: &str, indent: bool, ctrl_w: f32, control: impl FnOnce(&mut Ui)) {
    let full = ui.available_width();
    let left = if indent { 38.0 } else { 0.0 };
    let text_w = (full - left - 42.0 - ctrl_w - 12.0).max(80.0);
    let title_g = ui.painter().layout(title.to_string(), reg(13.5), TEXT, text_w);
    let sub_g = (!sub.is_empty()).then(|| ui.painter().layout(sub.to_string(), reg(12.0), DIM, text_w));
    let text_h = title_g.size().y + sub_g.as_ref().map_or(0.0, |g| g.size().y + 1.0);
    let h = (text_h + 14.0).max(44.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(full, h), Sense::hover());
    let p = ui.painter().clone();
    let ir = Rect::from_min_size(Pos2::new(r.min.x + left, r.center().y - 15.0), Vec2::splat(30.0));
    match ico {
        Ico::Kind(k) => {
            p.rect_filled(ir, 8.0, Color32::from_rgb(0x1f, 0x2a, 0x3d));
            icon(&p, k, Rect::from_center_size(ir.center(), Vec2::splat(16.0)), Color32::from_rgb(0x5a, 0xa2, 0xff));
        }
        Ico::Logo(i) => {
            p.rect_filled(ir, 8.0, Color32::from_rgb(0x2c, 0x2c, 0x2f));
            logo(&p, i, Rect::from_center_size(ir.center(), Vec2::splat(16.0)), None);
        }
    }
    let ty = r.center().y - text_h / 2.0;
    let tx = ir.max.x + 12.0;
    let th = title_g.size().y;
    p.galley(Pos2::new(tx, ty), title_g, TEXT);
    if let Some(g) = sub_g {
        p.galley(Pos2::new(tx, ty + th + 1.0), g, DIM);
    }
    let cr = Rect::from_min_max(Pos2::new(r.max.x - ctrl_w, r.min.y), r.max);
    ui.scope_builder(UiBuilder::new().max_rect(cr).layout(Layout::right_to_left(Align::Center)), control);
}

fn hr(ui: &mut Ui) {
    ui.add_space(8.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, HR);
    ui.add_space(8.0);
}

fn h2(ui: &mut Ui, t: &str) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(t).font(sb(12.5)).color(Color32::from_rgb(0xd8, 0xd8, 0xdc)));
    ui.add_space(10.0);
}

fn hint(ui: &mut Ui, t: &str, center: bool) {
    ui.add_space(8.0);
    let w = ui.available_width();
    let mut job = egui::text::LayoutJob::simple(t.to_string(), reg(12.0), DIM, w);
    if center {
        job.halign = Align::Center;
    }
    let g = ui.painter().layout_job(job);
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, g.size().y), Sense::hover());
    let x = if center { r.center().x } else { r.min.x };
    ui.painter().galley(Pos2::new(x, r.min.y), g, DIM);
    ui.add_space(2.0);
}

fn ago(ms: i64) -> String {
    let m = ((now_ms() - ms) as f64 / 60000.0).round() as i64;
    if m < 1 { "just now".into() } else if m < 60 { format!("{m} min ago") } else { format!("{} h ago", (m as f64 / 60.0).round()) }
}

impl SettingsView {
    pub fn new(s: Settings) -> SettingsView {
        SettingsView { dir: s.history_dir.clone(), s, drag: None, autostart: crate::autostart::enabled(), autostart_err: None }
    }

    pub fn ui(&mut self, root: &mut Ui, snap: &Snapshot, actions: &mut Vec<Action>) {
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::from_rgb(0x1c, 0x1c, 0x1e))).show(root, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let w = ui.available_width().min(760.0);
                let pad = ((ui.available_width() - w) / 2.0).max(0.0);
                let (_, r) = ui.allocate_space(Vec2::new(ui.available_width(), 0.0));
                let col = Rect::from_min_size(Pos2::new(r.min.x + pad + 18.0, r.min.y + 18.0), Vec2::new(w - 36.0, f32::INFINITY));
                ui.scope_builder(UiBuilder::new().max_rect(col).layout(Layout::top_down(Align::Min)), |ui| {
                    ui.set_width(col.width());
                    let changed = self.content(ui, snap, actions);
                    if changed {
                        actions.push(Action::Save(self.s.clone()));
                    }
                    ui.add_space(32.0);
                });
            });
        });
        root.ctx().request_repaint_after(std::time::Duration::from_secs(2));
    }

    fn content(&mut self, ui: &mut Ui, snap: &Snapshot, actions: &mut Vec<Action>) -> bool {
        let mut ch = false;
        // header
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::hover());
        let p = ui.painter().clone();
        let ai = Rect::from_min_size(r.min, Vec2::splat(46.0));
        app_icon(&p, ai);
        p.text(Pos2::new(ai.max.x + 14.0, r.min.y + 13.0), Align2::LEFT_CENTER, "AI Agents", bold(17.0), TEXT);
        p.text(Pos2::new(ai.max.x + 14.0, r.min.y + 33.0), Align2::LEFT_CENTER, "Usage, limits and costs of Claude Code, Antigravity, Codex and OpenCode.", reg(12.5), DIM);
        ui.add_space(18.0);

        egui::Frame::new().fill(GROUP).corner_radius(14).inner_margin(Margin { left: 16, right: 16, top: 14, bottom: 14 }).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new("Reads the usage that Claude Code, Antigravity CLI, Codex and OpenCode record on this PC, and the plan limits through Claude Code and the Antigravity CLI. Prompts, replies and files are never stored, and your usage does not leave the PC.").font(reg(12.5)).color(Color32::from_rgb(0xb8, 0xb8, 0xbd)));
            ui.add_space(6.0);
            for i in self.s.provider_order {
                let i = i as usize;
                let pr = &snap.providers[i];
                let found = if !snap.ready { "…".to_string() } else if pr.found { "Found on this PC".into() } else { "Not found on this PC".into() };
                let extra = if snap.ready && pr.enabled && !pr.show { " · hidden: no limits and not used this week" } else { "" };
                let mut on = self.s.providers[i];
                row(ui, Ico::Logo(i as u8), NAMES[i], &format!("{found}{extra}"), false, 50.0, |ui| {
                    if switch(ui, &mut on) {
                        ch = true;
                    }
                });
                self.s.providers[i] = on;
            }
            hr(ui);
            h2(ui, "Cards");
            ch |= self.island(ui, snap);
            hr(ui);

            let mut v = self.s.limits_as.clone();
            row(ui, Ico::Kind("limits"), "Show limits as", "", false, 200.0, |ui| {
                ch |= seg(ui, &mut v, &[("left", "Left"), ("used", "Used")]);
            });
            self.s.limits_as = v;
            let mut v = if self.s.limit_focus == "week" { "week".to_string() } else { "session".to_string() };
            let mut focus_ch = false;
            row(ui, Ico::Kind("pill"), "Primary limit", "Ring and number in the pill; the bar underneath shows the other window.", false, 200.0, |ui| {
                focus_ch = seg(ui, &mut v, &[("session", "5h"), ("week", "Week")]);
            });
            if focus_ch {
                self.s.limit_focus = v;
                ch = true;
            }
            let mut v = self.s.period.clone();
            row(ui, Ico::Kind("timer"), "Period", "Spending, trend, models and projects", false, 170.0, |ui| {
                ch |= select(ui, "period", &mut v, &PERIODS.map(|(k, t)| (k.to_string(), t.to_string())));
            });
            self.s.period = v;
            hr(ui);

            h2(ui, "Pill");
            let mut v = self.s.pill_pos.clone();
            row(ui, Ico::Kind("pill"), "Position", "", false, 170.0, |ui| {
                ch |= select(ui, "pos", &mut v, &[("taskbar".to_string(), "Taskbar".into()), ("top-left".into(), "Top left".into()), ("top-center".into(), "Top center".into()), ("top-right".into(), "Top right".into())]);
            });
            self.s.pill_pos = v;
            if self.s.pill_pos == "taskbar" {
                let mut on = self.s.pill_when_hidden;
                row(ui, Ico::Kind("idle"), "Also when the taskbar is hidden", "Floats just above the bottom screen edge then", true, 50.0, |ui| ch |= switch(ui, &mut on));
                self.s.pill_when_hidden = on;
            }
            hr(ui);

            h2(ui, "While an agent works");
            let mut on = self.s.pill_live;
            row(ui, Ico::Kind("pulse"), "Show in the pill", "", false, 50.0, |ui| ch |= switch(ui, &mut on));
            self.s.pill_live = on;
            if self.s.pill_live {
                let mut v = self.s.pill_readout.clone();
                row(ui, Ico::Kind("pill"), "Readout", "", true, 200.0, |ui| {
                    ch |= select(ui, "readout", &mut v, &[("time".to_string(), "Time".into()), ("tokens".into(), "Tokens written".into()), ("limit".into(), "Limit".into()), ("cost".into(), "Cost".into())]);
                });
                self.s.pill_readout = v;
            }
            let mut on = self.s.awake_agents;
            row(ui, Ico::Kind("awake"), "Keep the PC awake", "The screens can still turn off. Ends 10 minutes after the last agent is done.", false, 50.0, |ui| ch |= switch(ui, &mut on));
            self.s.awake_agents = on;
            let mut v = self.s.pill_idle.clone();
            row(ui, Ico::Kind("idle"), "When no agent works", "", false, 200.0, |ui| {
                ch |= select(ui, "idle", &mut v, &[("limits".to_string(), "Limits".into()), ("spend".into(), "Spending today".into()), ("logo".into(), "Logo only".into())]);
            });
            self.s.pill_idle = v;
            hr(ui);

            h2(ui, "Alerts");
            let mut on = self.s.finish_alert;
            row(ui, Ico::Kind("check"), "When a task is done", "", false, 50.0, |ui| ch |= switch(ui, &mut on));
            self.s.finish_alert = on;
            if self.s.finish_alert {
                let mut v = self.s.finish_min_s;
                row(ui, Ico::Kind("timer"), "For tasks longer than", "", true, 170.0, |ui| {
                    ch |= select(ui, "fmin", &mut v, &[(0i64, "Any length".to_string()), (30, "30 s".into()), (60, "1 min".into()), (120, "2 min".into()), (300, "5 min".into())]);
                });
                self.s.finish_min_s = v;
            }
            row(ui, Ico::Kind("check"), "Test notification", "Shows whether Windows displays the notifications", true, 120.0, |ui| {
                if button(ui, "Send") {
                    actions.push(Action::TestNote);
                }
            });
            let mut on = self.s.limit_alert;
            row(ui, Ico::Kind("warn"), "Near a plan limit", "", false, 50.0, |ui| ch |= switch(ui, &mut on));
            self.s.limit_alert = on;
            if self.s.limit_alert {
                let mut v = self.s.limit_at;
                row(ui, Ico::Kind("limits"), "Warn at", "", true, 170.0, |ui| {
                    ch |= select(ui, "lat", &mut v, &[50.0, 75.0, 80.0, 90.0, 95.0].map(|x| (x, format!("{x:.0}% used"))));
                });
                self.s.limit_at = v;
            }
            let mut v = self.s.budget;
            row(ui, Ico::Kind("spending"), "Daily API value budget", "", false, 170.0, |ui| {
                let mut opts = vec![(0.0, "Off".to_string())];
                opts.extend([5.0, 10.0, 25.0, 50.0, 100.0, 250.0].map(|x: f64| (x, format!("${x:.0}"))));
                ch |= select(ui, "budget", &mut v, &opts);
            });
            self.s.budget = v;
            hint(ui, "The API value is what the same work would cost at API list prices. Plans charge a fixed price instead.", false);
            hr(ui);

            let mut on = self.autostart;
            let sub = match &self.autostart_err {
                Some(e) => format!("⚠ Could not change it: {e}"),
                None => "Starts Agent Pill when you sign in".to_string(),
            };
            row(ui, Ico::Kind("pill"), "Start with Windows", &sub, false, 50.0, |ui| {
                if switch(ui, &mut on) {
                    match crate::autostart::set(on) {
                        Ok(()) => { self.autostart = on; self.autostart_err = None; }
                        Err(e) => self.autostart_err = Some(e),
                    }
                }
            });
            hr(ui);

            let mut on = self.s.price_updates;
            let mut sub = "Downloads the public model prices from OpenRouter once a day, so new models get an API value. Nothing about your usage is sent.".to_string();
            if !snap.prices_updated.is_empty() {
                sub += &format!(" Price list of {}.", snap.prices_updated);
            }
            row(ui, Ico::Kind("sync"), "Keep prices up to date", &sub, false, 50.0, |ui| ch |= switch(ui, &mut on));
            self.s.price_updates = on;
            hr(ui);

            h2(ui, "Save history");
            ui.add_space(-8.0);
            hint(ui, "Every 10 minutes and on quit, the daily totals go to one file per device. So \"All time\" stays complete after Claude Code deletes old logs. If the folder is in iCloud Drive or OneDrive, the files of your other devices count in the totals. Each device writes only its own file.", false);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                ui.painter().rect_filled(ir, 8.0, Color32::from_rgb(0x1f, 0x2a, 0x3d));
                icon(ui.painter(), "folder", Rect::from_center_size(ir.center(), Vec2::splat(16.0)), Color32::from_rgb(0x5a, 0xa2, 0xff));
                ui.add_space(4.0);
                let bw = 200.0;
                let te = ui.add_sized(Vec2::new((ui.available_width() - bw).max(100.0), 27.0), egui::TextEdit::singleline(&mut self.dir).font(reg(12.5)).margin(Margin::symmetric(8, 5)));
                if te.lost_focus() && self.dir.trim() != self.s.history_dir {
                    self.s.history_dir = self.dir.trim().to_string();
                    ch = true;
                }
                if !te.has_focus() && self.dir.trim() == self.s.history_dir.trim() {
                    self.dir = self.s.history_dir.clone();
                }
                if button(ui, "Open") {
                    actions.push(Action::OpenFolder(self.dir.trim().to_string()));
                }
                if button(ui, "Save now") {
                    actions.push(Action::SaveHistory);
                }
            });
            let h = &snap.history;
            let status = if let Some(e) = &h.error {
                format!("⚠ {e}")
            } else if snap.ready {
                let mut t = format!("Saved{} as history-{}.json", h.saved_at.as_ref().map(|s| format!(" at {s}")).unwrap_or_default(), h.device);
                if !h.devices.is_empty() {
                    t += &format!(" · other devices in the folder: {}", h.devices.join(", "));
                }
                t
            } else {
                String::new()
            };
            hint(ui, &status, false);
            hr(ui);

            h2(ui, "Plan limits");
            for (name, via, enabled, observed, err) in [
                ("Claude", "Claude Code", self.s.providers[crate::usage::CLAUDE as usize], snap.claude_observed, &snap.claude_error),
                ("Antigravity", "Antigravity CLI", self.s.providers[crate::usage::ANTIGRAVITY as usize], snap.agy_observed, &snap.agy_error),
            ] {
                let (mark, t, col) = if !enabled {
                    ("", "Off".to_string(), DIM)
                } else if !snap.ready {
                    ("", "…".to_string(), TEXT)
                } else if let Some(e) = err {
                    ("⚠", e.clone(), WARN)
                } else if observed > 0 {
                    ("✓", format!("Read through {via}, {}", ago(observed)), BLUE)
                } else {
                    ("", "Reading…".into(), TEXT)
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(format!("{name}:")).font(sb(13.0)).color(TEXT));
                    if !mark.is_empty() {
                        ui.label(egui::RichText::new(mark).font(reg(13.0)).color(col));
                    }
                    ui.label(egui::RichText::new(t).font(reg(13.0)).color(if enabled { TEXT } else { DIM }));
                });
                ui.add_space(4.0);
            }
            hint(ui, "Claude Code and the Antigravity CLI check the limits of your accounts with their own sign-ins, including usage on other devices. No prompt is sent.", false);
        });
        ch
    }

    /// Card editor shaped like the island. Returns true when the cards changed.
    fn island(&mut self, ui: &mut Ui, snap: &Snapshot) -> bool {
        let mut changed = false;
        // tiles in island order: Limits gives one tile per shown agent
        struct T {
            id: String,
            half: bool,
            provider: Option<u8>,
        }
        let mut list: Vec<T> = vec![];
        for c in self.s.cards.iter().filter(|c| c.on) {
            if c.id == "limits" {
                let shown: Vec<u8> = self
                    .s
                    .provider_order
                    .into_iter()
                    .filter(|&i| snap.providers[i as usize].show && snap.providers[i as usize].reports_limits)
                    .collect();
                if shown.is_empty() {
                    list.push(T { id: c.id.clone(), half: true, provider: None });
                }
                for i in shown {
                    list.push(T { id: c.id.clone(), half: true, provider: Some(i) });
                }
            } else {
                list.push(T { id: c.id.clone(), half: half(&c.id), provider: None });
            }
        }
        // layout
        let mut rects: Vec<(usize, Rect, bool)> = vec![];
        let outer_w = ui.available_width().min(540.0);
        let x0 = ui.cursor().min.x + (ui.available_width() - outer_w) / 2.0;
        let top = ui.cursor().min.y;
        let inner_x = x0 + 12.0;
        let inner_w = outer_w - 24.0;
        let mut y = top + 12.0 + 31.0;
        let mut i = 0;
        while i < list.len() {
            let pair = list[i].half && list.get(i + 1).is_some_and(|n| n.half);
            if pair {
                let w = (inner_w - 8.0) / 2.0;
                rects.push((i, Rect::from_min_size(Pos2::new(inner_x, y), Vec2::new(w, 64.0)), false));
                rects.push((i + 1, Rect::from_min_size(Pos2::new(inner_x + w + 8.0, y), Vec2::new(w, 64.0)), false));
                y += 64.0 + 8.0;
                i += 2;
            } else {
                let h = if list[i].half { 64.0 } else { 84.0 };
                rects.push((i, Rect::from_min_size(Pos2::new(inner_x, y), Vec2::new(inner_w, h)), true));
                y += h + 8.0;
                i += 1;
            }
        }
        if list.is_empty() {
            y += 30.0;
        }
        let bottom = y - 8.0 + 12.0;
        let (_, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), bottom - top), Sense::hover());
        let p = ui.painter().clone();
        let island = Rect::from_min_max(Pos2::new(x0, top), Pos2::new(x0 + outer_w, bottom));
        p.rect_filled(island, 22.0, Color32::BLACK);
        p.rect_stroke(island, 22.0, Stroke::new(1.0, Color32::from_rgb(0x2a, 0x2a, 0x2c)), egui::StrokeKind::Inside);
        p.text(Pos2::new(x0 + 16.0, top + 12.0 + 11.0), Align2::LEFT_CENTER, "AI Agents", bold(15.0), TEXT);
        if list.is_empty() {
            p.text(Pos2::new(island.center().x, top + 12.0 + 31.0 + 12.0), Align2::CENTER_CENTER, "No card selected.", reg(12.0), DIM);
        }

        let pointer = ui.ctx().input(|i| i.pointer.hover_pos());
        let released = ui.ctx().input(|i| i.pointer.any_released());
        let mut target: Option<(String, Option<u8>, bool)> = None;
        for (k, r, wide) in &rects {
            let t = &list[*k];
            let resp = ui.interact(*r, egui::Id::NULL.with("ai").with(("tile", *k)), Sense::click_and_drag());
            let xr = Rect::from_center_size(Pos2::new(r.max.x - 14.0 - 10.0, r.center().y), Vec2::splat(20.0));
            let on_x = pointer.is_some_and(|q| xr.contains(q));
            if resp.drag_started() && !on_x {
                self.drag = Some((t.id.clone(), t.provider));
            }
            let dragging_me = self.drag.as_ref().is_some_and(|(di, dp)| di == &t.id && *dp == t.provider);
            let alpha = if dragging_me { 0.25 } else { 1.0 };
            draw_tile(&p, *r, t.id.as_str(), t.provider, alpha, on_x);
            if resp.hovered() && self.drag.is_none() {
                ui.ctx().set_cursor_icon(if on_x { CursorIcon::PointingHand } else { CursorIcon::Grab });
            }
            if resp.clicked() && on_x {
                for c in self.s.cards.iter_mut() {
                    if c.id == t.id {
                        c.on = false;
                    }
                }
                changed = true;
            }
            // drop target
            if let (Some((di, dp)), Some(q)) = (&self.drag, pointer) {
                if r.contains(q) && (di != &t.id || *dp != t.provider) {
                    let after = if *wide { q.y > r.center().y } else { q.x > r.center().x };
                    let bar = match (wide, after) {
                        (true, false) => Rect::from_min_size(r.min, Vec2::new(r.width(), 3.0)),
                        (true, true) => Rect::from_min_size(Pos2::new(r.min.x, r.max.y - 3.0), Vec2::new(r.width(), 3.0)),
                        (false, false) => Rect::from_min_size(r.min, Vec2::new(3.0, r.height())),
                        (false, true) => Rect::from_min_size(Pos2::new(r.max.x - 3.0, r.min.y), Vec2::new(3.0, r.height())),
                    };
                    p.rect_filled(bar, 1.5, BLUE);
                    target = Some((t.id.clone(), t.provider, after));
                }
            }
        }
        if let Some((di, dp)) = self.drag.clone() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            if let (Some(q), Some((_, r, _))) = (pointer, rects.iter().find(|(k, _, _)| list[*k].id == di && list[*k].provider == dp)) {
                let lp = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::NULL.with("ai").with("ghost")));
                let g = Rect::from_min_size(Pos2::new(q.x - 30.0, q.y - 20.0), r.size());
                lp.rect_filled(g.translate(Vec2::new(0.0, 6.0)).expand(4.0), 18.0, Color32::from_black_alpha(90));
                draw_tile(&lp, g, &di, dp, 0.9, false);
            }
            if released {
                if let Some((tid, tp, after)) = target {
                    if di == "limits" && tid == "limits" {
                        if let (Some(src), Some(dst)) = (dp, tp) {
                            let mut order: Vec<u8> = self.s.provider_order.into_iter().filter(|&p| p != src).collect();
                            let at = order.iter().position(|&p| p == dst).map(|x| x + after as usize).unwrap_or(order.len());
                            order.insert(at, src);
                            self.s.provider_order.copy_from_slice(&order);
                            changed = true;
                        }
                    } else if di != tid {
                        let mut cards: Vec<Card> = self.s.cards.iter().filter(|c| c.id != di).cloned().collect();
                        if let Some(moved) = self.s.cards.iter().find(|c| c.id == di).cloned() {
                            let at = cards.iter().position(|c| c.id == tid).map(|x| x + after as usize).unwrap_or(cards.len());
                            cards.insert(at, moved);
                            self.s.cards = cards;
                            changed = true;
                        }
                    }
                }
                self.drag = None;
            }
        }

        // hidden cards as chips
        let off: Vec<String> = self.s.cards.iter().filter(|c| !c.on).map(|c| c.id.clone()).collect();
        if !off.is_empty() {
            ui.add_space(10.0);
            let widths: Vec<f32> = off.iter().map(|id| p.layout_no_wrap(card_name(id).to_string(), reg(12.0), TEXT).size().x + 46.0).collect();
            let avail = ui.available_width();
            let mut lines: Vec<Vec<usize>> = vec![vec![]];
            let mut lw = 0.0;
            for (k, w) in widths.iter().enumerate() {
                if lw + w > avail && !lines.last().unwrap().is_empty() {
                    lines.push(vec![]);
                    lw = 0.0;
                }
                lines.last_mut().unwrap().push(k);
                lw += w + 6.0;
            }
            for line in lines {
                let total: f32 = line.iter().map(|k| widths[*k]).sum::<f32>() + 6.0 * (line.len() - 1) as f32;
                let (r, _) = ui.allocate_exact_size(Vec2::new(avail, 26.0), Sense::hover());
                let mut x = r.center().x - total / 2.0;
                for k in line {
                    let cr = Rect::from_min_size(Pos2::new(x, r.min.y), Vec2::new(widths[k], 26.0));
                    let resp = ui.interact(cr, egui::Id::NULL.with("ai").with(("chip", k)), Sense::click());
                    p.rect_filled(cr, 13.0, if resp.hovered() { Color32::from_rgb(0x38, 0x38, 0x3c) } else { Color32::from_rgb(0x2f, 0x2f, 0x32) });
                    p.rect_stroke(cr, 13.0, Stroke::new(1.0, Color32::from_rgb(0x55, 0x55, 0x5a)), egui::StrokeKind::Inside);
                    p.text(Pos2::new(cr.min.x + 10.0, cr.center().y), Align2::LEFT_CENTER, "+", reg(12.0), Color32::from_rgb(0xcf, 0xcf, 0xd3));
                    icon(&p, &off[k], Rect::from_center_size(Pos2::new(cr.min.x + 27.0, cr.center().y), Vec2::splat(13.0)), DIM);
                    p.text(Pos2::new(cr.min.x + 37.0, cr.center().y), Align2::LEFT_CENTER, card_name(&off[k]), reg(12.0), Color32::from_rgb(0xcf, 0xcf, 0xd3));
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        for c in self.s.cards.iter_mut() {
                            if c.id == off[k] {
                                c.on = true;
                            }
                        }
                        changed = true;
                    }
                    x += widths[k] + 6.0;
                }
                ui.add_space(6.0);
            }
        }
        hint(ui, "This is how the panel looks. Drag cards to move them, ✕ hides one, + brings it back. Half cards stand side by side in pairs; one alone takes the full width.", true);
        changed
    }
}

fn draw_tile(p: &egui::Painter, r: Rect, id: &str, provider: Option<u8>, alpha: f32, x_hover: bool) {
    p.rect_filled(r, 14.0, CARD.gamma_multiply(alpha));
    let cy = r.center().y;
    let ir = Rect::from_center_size(Pos2::new(r.min.x + 14.0 + 7.5, cy), Vec2::splat(15.0));
    let label = match provider {
        Some(i) => {
            logo(p, i, ir, Some(PROVIDER[i as usize].gamma_multiply(alpha)));
            NAMES[i as usize]
        }
        None => {
            icon(p, id, ir, DIM.gamma_multiply(alpha));
            card_name(id)
        }
    };
    p.text(Pos2::new(ir.max.x + 9.0, cy), Align2::LEFT_CENTER, label, sb(13.0), TEXT.gamma_multiply(alpha));
    let xr = Rect::from_center_size(Pos2::new(r.max.x - 14.0 - 10.0, cy), Vec2::splat(20.0));
    if x_hover {
        p.circle_filled(xr.center(), 10.0, Color32::from_rgb(0x2c, 0x2c, 0x30));
    }
    p.text(xr.center(), Align2::CENTER_CENTER, "✕", reg(13.0), if x_hover { TEXT } else { DIM.gamma_multiply(alpha) });
}
