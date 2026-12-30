//! The settings window: provider management, resizable free-placement widget
//! editor with live reflow and Ctrl+Z undo, pill preferences, alerts, and limits.

use crate::dictate;
use crate::host::{bold, reg, sb};
use crate::layout::{self, Widget};
use crate::look::*;
use crate::providers::{self, LimitSource, PROVIDERS};
use crate::settings::Settings;
use crate::speech;
use crate::stats::{Snapshot, PERIODS};
use egui::{Align, Align2, Color32, CursorIcon, Layout, Margin, Pos2, Rect, Sense, Stroke, Ui, UiBuilder, Vec2};
use std::collections::HashMap;

pub enum Action {
    Save(Settings),
    TestNote,
    OpenFolder(String),
    SaveHistory,
    RefreshLimits(Option<u8>),
    DictationDownload,
    DictationCancel,
    DictationRemove,
    Close,
}

#[derive(Clone)]
struct DragState {
    id: String,
    grab_offset: Vec2,
    size_px: Vec2,
    before: Vec<Widget>,
}

#[derive(Clone)]
struct ResizeState {
    id: String,
    orig_col: u8,
    before: Vec<Widget>,
}

pub struct SettingsView {
    pub s: Settings,
    pub dictation: dictate::View,
    dir: String,
    drag: Option<DragState>,
    resize: Option<ResizeState>,
    provider_drag: Option<u8>,
    undo_stack: Vec<Vec<Widget>>,
    anim_rects: HashMap<String, Rect>,
    show_unfound: bool,
    autostart: bool,
    autostart_err: Option<String>,
}

const GROUP: Color32 = Color32::from_rgb(0x25, 0x25, 0x27);
const CTRL: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x3d);
const CTRL_LINE: Color32 = Color32::from_rgb(0x4a, 0x4a, 0x4e);
const HR: Color32 = Color32::from_rgb(0x33, 0x33, 0x36);
const EDITOR_ROW_H: f32 = 64.0;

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
        for (w, fill) in [
            (&mut v.widgets.inactive, CTRL),
            (&mut v.widgets.hovered, Color32::from_rgb(0x44, 0x44, 0x48)),
            (&mut v.widgets.active, Color32::from_rgb(0x50, 0x50, 0x54)),
            (&mut v.widgets.open, CTRL),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, CTRL_LINE);
            w.corner_radius = egui::CornerRadius::same(R_CONTROL as u8);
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
    p.rect_filled(r, R_CONTROL, CTRL);
    let mut x = r.min.x + 2.0;
    let mut changed = false;
    for ((v, t), w) in opts.iter().zip(widths) {
        let br = Rect::from_min_size(Pos2::new(x, r.min.y + 2.0), Vec2::new(w, 23.0));
        let resp = ui.interact(br, egui::Id::NULL.with("ai").with(("seg", *v)), Sense::click());
        if *value == *v {
            p.rect_filled(br, R_CONTROL_INNER, Color32::from_rgb(0x63, 0x63, 0x66));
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

fn row(ui: &mut Ui, ico: Ico, title: &str, sub: &str, indent: bool, ctrl_w: f32, control: impl FnOnce(&mut Ui)) -> Rect {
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
            p.rect_filled(ir, R_CONTROL, Color32::from_rgb(0x1f, 0x2a, 0x3d));
            icon(&p, k, Rect::from_center_size(ir.center(), Vec2::splat(16.0)), Color32::from_rgb(0x5a, 0xa2, 0xff));
        }
        Ico::Logo(i) => {
            p.rect_filled(ir, R_CONTROL, Color32::from_rgb(0x2c, 0x2c, 0x2f));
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
    r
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

fn bytes(n: u64) -> String {
    if n >= 1_000_000_000 { format!("{:.1} GB", n as f64 / 1e9) } else { format!("{:.0} MB", n as f64 / 1e6) }
}

fn ago(ms: i64) -> String {
    let m = ((now_ms() - ms) as f64 / 60000.0).round() as i64;
    if m < 1 { "just now".into() } else if m < 60 { format!("{m} min ago") } else { format!("{} h ago", (m as f64 / 60.0).round()) }
}

fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::from_min_max(
        Pos2::new(a.min.x + (b.min.x - a.min.x) * t, a.min.y + (b.min.y - a.min.y) * t),
        Pos2::new(a.max.x + (b.max.x - a.max.x) * t, a.max.y + (b.max.y - a.max.y) * t),
    )
}

impl SettingsView {
    pub fn new(s: Settings) -> SettingsView {
        SettingsView {
            dir: s.history_dir.clone(),
            s,
            dictation: Default::default(),
            drag: None,
            resize: None,
            provider_drag: None,
            undo_stack: Vec::new(),
            anim_rects: HashMap::new(),
            show_unfound: false,
            autostart: crate::autostart::enabled(),
            autostart_err: None,
        }
    }

    fn push_undo(&mut self, snapshot: Vec<Widget>) {
        if self.undo_stack.last() != Some(&snapshot) {
            self.undo_stack.push(snapshot);
            if self.undo_stack.len() > 25 {
                self.undo_stack.remove(0);
            }
        }
    }

    pub fn ui(&mut self, root: &mut Ui, snap: &Snapshot, actions: &mut Vec<Action>) {
        let mut animating = false;
        let mut saved_now = false;

        // Keyboard shortcuts: Ctrl+Z undoes widget layout edits; Esc cancels drag/popup or closes Settings.
        let (esc, undo) = root.ctx().input(|i| {
            let esc = i.key_pressed(egui::Key::Escape);
            let undo = i.modifiers.command && i.key_pressed(egui::Key::Z);
            (esc, undo)
        });
        let text_editing = root.ctx().egui_wants_keyboard_input();
        if undo && !text_editing && self.drag.is_none() && self.resize.is_none() {
            if let Some(prev) = self.undo_stack.pop() {
                self.s.widgets = prev;
                saved_now = true;
            }
        }
        if esc {
            if let Some(d) = self.drag.take() {
                self.s.widgets = d.before;
            } else if let Some(rs) = self.resize.take() {
                self.s.widgets = rs.before;
            } else if self.provider_drag.is_some() {
                self.provider_drag = None;
            } else if !egui::Popup::is_any_open(root.ctx()) && !text_editing {
                actions.push(Action::Close);
            }
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(0x1c, 0x1c, 0x1e)))
            .show(root, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    let w = ui.available_width().min(760.0);
                    let pad = ((ui.available_width() - w) / 2.0).max(0.0);
                    let (_, r) = ui.allocate_space(Vec2::new(ui.available_width(), 0.0));
                    let col = Rect::from_min_size(Pos2::new(r.min.x + pad + 18.0, r.min.y + 18.0), Vec2::new(w - 36.0, f32::INFINITY));
                    ui.scope_builder(UiBuilder::new().max_rect(col).layout(Layout::top_down(Align::Min)), |ui| {
                        ui.set_width(col.width());
                        let (changed, anim) = self.content(ui, snap, actions);
                        animating = anim;
                        if changed || saved_now {
                            actions.push(Action::Save(self.s.clone()));
                        }
                        ui.add_space(32.0);
                    });
                });
            });

        root.ctx().request_repaint_after(if animating || self.drag.is_some() || self.resize.is_some() {
            std::time::Duration::from_millis(16)
        } else if self.dictation.download.running {
            std::time::Duration::from_millis(300)
        } else {
            std::time::Duration::from_secs(2)
        });
    }

    fn content(&mut self, ui: &mut Ui, snap: &Snapshot, actions: &mut Vec<Action>) -> (bool, bool) {
        let mut ch = false;
        let mut anim = false;

        // header
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::hover());
        let p = ui.painter().clone();
        let ai = Rect::from_min_size(r.min, Vec2::splat(46.0));
        app_icon(&p, ai);
        p.text(Pos2::new(ai.max.x + 14.0, r.min.y + 13.0), Align2::LEFT_CENTER, "AI Agents", bold(17.0), TEXT);
        p.text(Pos2::new(ai.max.x + 14.0, r.min.y + 33.0), Align2::LEFT_CENTER, "Usage, limits and costs across your coding harnesses.", reg(12.5), DIM);
        ui.add_space(18.0);

        egui::Frame::new()
            .fill(GROUP)
            .corner_radius(R_CARD as u8)
            .inner_margin(Margin { left: 16, right: 16, top: 14, bottom: 14 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    egui::RichText::new("Reads local usage logs on this PC and checks plan limits only after you use a harness (or press Refresh). Prompts, replies and files are never stored.")
                        .font(reg(12.5))
                        .color(Color32::from_rgb(0xb8, 0xb8, 0xbd)),
                );
                ui.add_space(8.0);

                // Providers: show found/active harnesses first, collapse missing ones
                let (active_provs, unfound_provs): (Vec<u8>, Vec<u8>) = self
                    .s
                    .provider_order
                    .into_iter()
                    .partition(|&i| !snap.ready || snap.providers[i as usize].found || snap.providers[i as usize].show);

                let (pointer, released, any_down) = ui.ctx().input(|i| (i.pointer.hover_pos(), i.pointer.any_released(), i.pointer.any_down()));
                let mut drop_target: Option<(u8, bool)> = None;

                for i in active_provs {
                    ch |= self.provider_row(ui, snap, i, pointer, &mut drop_target);
                }

                if !unfound_provs.is_empty() {
                    ui.add_space(4.0);
                    let arrow = if self.show_unfound { "▾" } else { "▸" };
                    let noun = if unfound_provs.len() == 1 { "harness" } else { "harnesses" };
                    let summary = format!("{arrow} {} more {noun} not found on this PC", unfound_provs.len());
                    let (tr, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
                    ui.painter().text(
                        Pos2::new(tr.min.x + 4.0, tr.center().y),
                        Align2::LEFT_CENTER,
                        summary,
                        reg(12.0),
                        if resp.hovered() { TEXT } else { DIM },
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        self.show_unfound = !self.show_unfound;
                    }
                    if self.show_unfound {
                        for i in unfound_provs {
                            ch |= self.provider_row(ui, snap, i, pointer, &mut drop_target);
                        }
                    }
                }

                if let Some(src) = self.provider_drag {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                    if released || !any_down {
                        if released {
                            if let Some((dst, after)) = drop_target {
                                if src != dst {
                                    let mut order: Vec<u8> = self.s.provider_order.into_iter().filter(|&p| p != src).collect();
                                    let at = order.iter().position(|&p| p == dst).map(|x| x + after as usize).unwrap_or(order.len());
                                    order.insert(at, src);
                                    self.s.provider_order.copy_from_slice(&order);
                                    ch = true;
                                }
                            }
                        }
                        self.provider_drag = None;
                    }
                }

                hr(ui);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Widgets").font(sb(12.5)).color(Color32::from_rgb(0xd8, 0xd8, 0xdc)));
                    if !self.undo_stack.is_empty() {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, "Undo") {
                                if let Some(prev) = self.undo_stack.pop() {
                                    self.s.widgets = prev;
                                    ch = true;
                                }
                            }
                        });
                    }
                });
                ui.add_space(10.0);
                let (w_ch, w_anim) = self.widget_editor(ui, snap);
                ch |= w_ch;
                anim |= w_anim;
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
                    ch |= select(
                        ui,
                        "pos",
                        &mut v,
                        &[
                            ("taskbar".to_string(), "Taskbar".into()),
                            ("top-left".into(), "Top left".into()),
                            ("top-center".into(), "Top center".into()),
                            ("top-right".into(), "Top right".into()),
                        ],
                    );
                });
                self.s.pill_pos = v;
                if self.s.pill_pos == "taskbar" {
                    let mut on = self.s.pill_when_hidden;
                    row(ui, Ico::Kind("idle"), "Also when the taskbar is hidden", "Floats just above the bottom screen edge then", true, 50.0, |ui| ch |= switch(ui, &mut on));
                    self.s.pill_when_hidden = on;
                    if self.s.dictate && !self.s.pill_when_hidden {
                        let mut on = self.s.pill_when_dictating;
                        row(ui, Ico::Kind("mic"), "Only while dictating", "With a hidden taskbar, the pill appears when you hold the key and goes away again", true, 50.0, |ui| ch |= switch(ui, &mut on));
                        self.s.pill_when_dictating = on;
                    }
                }
                hr(ui);

                h2(ui, "While an agent works");
                let mut on = self.s.pill_live;
                row(ui, Ico::Kind("pulse"), "Show in the pill", "", false, 50.0, |ui| ch |= switch(ui, &mut on));
                self.s.pill_live = on;
                if self.s.pill_live {
                    let mut v = self.s.pill_readout.clone();
                    row(ui, Ico::Kind("pill"), "Readout", "", true, 200.0, |ui| {
                        ch |= select(
                            ui,
                            "readout",
                            &mut v,
                            &[
                                ("time".to_string(), "Time".into()),
                                ("tokens".into(), "Tokens written".into()),
                                ("limit".into(), "Limit".into()),
                                ("cost".into(), "Cost".into()),
                            ],
                        );
                    });
                    self.s.pill_readout = v;
                }
                let mut on = self.s.awake_agents;
                row(ui, Ico::Kind("awake"), "Keep the PC awake", "The screens can still turn off. Ends 10 minutes after the last agent is done.", false, 50.0, |ui| ch |= switch(ui, &mut on));
                self.s.awake_agents = on;
                let mut v = self.s.pill_idle.clone();
                row(ui, Ico::Kind("idle"), "When no agent works", "", false, 200.0, |ui| {
                    ch |= select(
                        ui,
                        "idle",
                        &mut v,
                        &[
                            ("limits".to_string(), "Limits".into()),
                            ("spend".into(), "Spending today".into()),
                            ("logo".into(), "Logo only".into()),
                        ],
                    );
                });
                self.s.pill_idle = v;
                hr(ui);

                ch |= self.dictation_rows(ui, actions);
                hr(ui);

                h2(ui, "Alerts");
                let mut on = self.s.finish_alert;
                row(ui, Ico::Kind("check"), "When a task is done", "", false, 50.0, |ui| ch |= switch(ui, &mut on));
                self.s.finish_alert = on;
                if self.s.finish_alert {
                    let mut v = self.s.finish_min_s;
                    row(ui, Ico::Kind("timer"), "For tasks longer than", "", true, 170.0, |ui| {
                        ch |= select(
                            ui,
                            "fmin",
                            &mut v,
                            &[(0i64, "Any length".to_string()), (30, "30 s".into()), (60, "1 min".into()), (120, "2 min".into()), (300, "5 min".into())],
                        );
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
                            Ok(()) => {
                                self.autostart = on;
                                self.autostart_err = None;
                            }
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
                hint(ui, "Every 10 minutes and on quit, the daily totals go to one file per device. If the folder is in iCloud Drive or OneDrive, the files of your other devices count in the totals. Each device writes only its own file.", false);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let (ir, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                    ui.painter().rect_filled(ir, R_CONTROL, Color32::from_rgb(0x1f, 0x2a, 0x3d));
                    icon(ui.painter(), "folder", Rect::from_center_size(ir.center(), Vec2::splat(16.0)), Color32::from_rgb(0x5a, 0xa2, 0xff));
                    ui.add_space(4.0);
                    let bw = 200.0;
                    let te = ui.add_sized(
                        Vec2::new((ui.available_width() - bw).max(100.0), 27.0),
                        egui::TextEdit::singleline(&mut self.dir).font(reg(12.5)).margin(Margin::symmetric(8, 5)),
                    );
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
                        t += &format!(" — other devices: {}", h.devices.join(", "));
                    }
                    t
                } else {
                    String::new()
                };
                hint(ui, &status, false);
                hr(ui);

                h2(ui, "Plan limits");
                for spec in PROVIDERS.iter().filter(|p| p.reports_limits()) {
                    let i = spec.idx as usize;
                    let pr = &snap.providers[i];
                    let enabled = self.s.providers[i];
                    let (mark, t, col) = if !enabled {
                        ("", "Off".to_string(), DIM)
                    } else if !snap.ready {
                        ("", "…".to_string(), TEXT)
                    } else if pr.refreshing {
                        ("", "Checking…".to_string(), BLUE)
                    } else if let Some(e) = &pr.error {
                        ("⚠", e.clone(), WARN)
                    } else if pr.observed > 0 && pr.cached {
                        ("✓", format!("Cached from {}, waiting for next use", ago(pr.observed)), DIM)
                    } else if pr.observed > 0 {
                        ("✓", format!("Updated {}", ago(pr.observed)), BLUE)
                    } else if spec.limits == LimitSource::Logs {
                        ("", "Reads from session logs".into(), DIM)
                    } else {
                        ("", "Waits until you start this harness".into(), DIM)
                    };
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(format!("{}:", spec.name)).font(sb(13.0)).color(TEXT));
                        if !mark.is_empty() {
                            ui.label(egui::RichText::new(mark).font(reg(13.0)).color(col));
                        }
                        ui.label(egui::RichText::new(t).font(reg(13.0)).color(if enabled { TEXT } else { DIM }));
                        if enabled && spec.limits == LimitSource::Cli && !pr.refreshing {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if button(ui, "Refresh") {
                                    actions.push(Action::RefreshLimits(Some(spec.idx)));
                                }
                            });
                        }
                    });
                    ui.add_space(4.0);
                }
                hint(ui, "Last known limits are cached locally so startup stays fast. Harnesses are only queried after you start using them, or when you press Refresh.", false);
            });
        (ch, anim)
    }

    fn dictation_rows(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) -> bool {
        let mut ch = false;
        let v = self.dictation.clone();
        h2(ui, "Dictation");
        let mut on = self.s.dictate;
        row(
            ui,
            Ico::Kind("mic"),
            "Dictate anywhere",
            "Hold a key, talk, then release it. The text goes to your cursor, or to the clipboard if no text field is active. Nothing you say leaves this PC or is saved.",
            false,
            50.0,
            |ui| ch |= switch(ui, &mut on),
        );
        if self.s.dictate != on {
            self.s.dictate = on;
            self.s.dictate_paused = false;
        }
        if self.s.dictate {
            let mut k = self.s.dictate_key.clone();
            row(ui, Ico::Kind("pill"), "Key", "", true, 200.0, |ui| {
                ch |= select(ui, "dkey", &mut k, &dictate::KEYS.map(|k| (k.id.to_string(), k.name.to_string())));
            });
            self.s.dictate_key = k;
            let mut l = self.s.dictate_lang.clone();
            row(ui, Ico::Kind("now"), "Language", "A fixed language is more reliable for short sentences", true, 200.0, |ui| {
                ch |= select(ui, "dlang", &mut l, &dictate::LANGUAGES.map(|(k, t)| (k.to_string(), t.to_string())));
            });
            self.s.dictate_lang = l;
            if v.nvidia {
                let mut e = self.s.dictate_engine.clone();
                row(ui, Ico::Kind("models"), "Run on", "The GPU is many times faster, but its engine is a large download", true, 200.0, |ui| {
                    ch |= seg(ui, &mut e, &speech::ENGINES.map(|e| (e.id, e.name)));
                });
                self.s.dictate_engine = e;
            }
            let mut m = self.s.dictate_model.clone();
            row(ui, Ico::Kind("activity"), "Model", speech::model(&m).note, true, 200.0, |ui| {
                ch |= select(ui, "dmodel", &mut m, &speech::MODELS.map(|m| (m.id.to_string(), format!("{} ({})", m.name, bytes(m.size)))));
            });
            self.s.dictate_model = m;
        }

        let d = &v.download;
        let on_disk = if v.disk > 0 { format!("{} on this PC.", bytes(v.disk)) } else { String::new() };
        let (title, sub, act) = if d.running {
            let pct = d.done as f64 / d.total.max(1) as f64 * 100.0;
            let sub = if d.unpacking { "Unpacking the engine…".to_string() } else { format!("{} of {} ({pct:.0}%)", bytes(d.done), bytes(d.total)) };
            ("Downloading", sub, Some(("Cancel", Action::DictationCancel)))
        } else if self.s.dictate && v.missing > 0 {
            let sub = match &d.error {
                Some(e) => format!("⚠ {e}"),
                None => format!("Needs {} once: the whisper.cpp engine from GitHub and the model from Hugging Face. {on_disk}", bytes(v.missing)),
            };
            ("Not ready yet", sub, Some(("Download", Action::DictationDownload)))
        } else if v.disk > 0 {
            let (title, extra) = match (self.s.dictate, self.s.dictate_paused) {
                (true, true) => ("Paused", " Resume with the microphone button in the panel."),
                (true, false) => ("✓ Ready", ""),
                (false, _) => ("Dictation files", ""),
            };
            (title, format!("Engine and models: {on_disk}{extra}"), Some(("Remove all", Action::DictationRemove)))
        } else {
            return ch;
        };
        row(ui, Ico::Kind("folder"), title, &sub, true, 120.0, |ui| {
            if let Some((label, action)) = act {
                if button(ui, label) {
                    actions.push(action);
                }
            }
        });
        ch
    }

    fn provider_row(
        &mut self,
        ui: &mut Ui,
        snap: &Snapshot,
        idx: u8,
        pointer: Option<Pos2>,
        drop_target: &mut Option<(u8, bool)>,
    ) -> bool {
        let mut ch = false;
        let i = idx as usize;
        let spec = &PROVIDERS[i];
        let pr = &snap.providers[i];
        let cap = match (spec.reads_usage, spec.limits) {
            (true, LimitSource::Cli | LimitSource::Logs) => "usage & limits",
            (true, LimitSource::None) => "usage",
            (false, _) => "detected only",
        };
        let found = if !snap.ready {
            "…".to_string()
        } else if pr.found {
            format!("Found on this PC ({cap})")
        } else {
            format!("Not found on this PC ({cap})")
        };
        let extra = if snap.ready && pr.found && pr.enabled && !pr.show {
            " — hidden until used this week"
        } else {
            ""
        };
        let mut on = self.s.providers[i];
        let r = row(ui, Ico::Logo(idx), spec.name, &format!("{found}{extra}"), false, 50.0, |ui| {
            if switch(ui, &mut on) {
                ch = true;
            }
        });
        self.s.providers[i] = on;

        // Drag the left portion of a provider row to reorder `provider_order` (for pill & stacked charts).
        let drag_zone = Rect::from_min_max(r.min, Pos2::new(r.max.x - 56.0, r.max.y));
        let resp = ui.interact(drag_zone, egui::Id::NULL.with("ai").with(("prov", idx)), Sense::drag());
        if resp.drag_started() {
            self.provider_drag = Some(idx);
        }
        if resp.hovered() && self.provider_drag.is_none() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        if let (Some(src), Some(q)) = (self.provider_drag, pointer) {
            if src != idx && r.contains(q) {
                let after = q.y > r.center().y;
                let y = if after { r.max.y - 1.5 } else { r.min.y + 1.5 };
                ui.painter().rect_filled(Rect::from_min_size(Pos2::new(r.min.x, y), Vec2::new(r.width(), 2.5)), 1.25, BLUE);
                *drop_target = Some((idx, after));
            }
        }
        ch
    }

    /// Widget-style interactive panel editor: drag any tile anywhere, drag corner or click badge to resize, Ctrl+Z to undo.
    fn widget_editor(&mut self, ui: &mut Ui, snap: &Snapshot) -> (bool, bool) {
        let mut changed = false;
        let mut animating = false;

        let visible_indices: Vec<usize> = self
            .s
            .widgets
            .iter()
            .enumerate()
            .filter_map(|(idx, w)| {
                if !w.on || !w.is_known() {
                    return None;
                }
                if let Some(pi) = w.provider() {
                    let pr = &snap.providers[pi as usize];
                    if snap.ready && !pr.found && pr.limits.is_empty() && !pr.show {
                        return None;
                    }
                }
                Some(idx)
            })
            .collect();

        let outer_w = ui.available_width().min(crate::panel::WIDTH);
        let x0 = ui.cursor().min.x + (ui.available_width() - outer_w) / 2.0;
        let top = ui.cursor().min.y;
        let inner_x = x0 + PANEL_PAD;
        let inner_w = outer_w - 2.0 * PANEL_PAD;
        let grid_top = top + PANEL_PAD;
        let col_w = (inner_w - GRID_GAP) / 2.0;

        let vis_widgets: Vec<Widget> = visible_indices.iter().map(|&idx| self.s.widgets[idx].clone()).collect();
        let (_, grid_h) = layout::pack_rects(&vis_widgets, inner_w, GRID_GAP, |w, _| {
            w.h as f32 * EDITOR_ROW_H + (w.h.saturating_sub(1)) as f32 * GRID_GAP
        });

        let extra_drop_row = if self.drag.is_some() { EDITOR_ROW_H + GRID_GAP } else { 0.0 };
        let content_h = if vis_widgets.is_empty() { 44.0 } else { grid_h + extra_drop_row };
        let bottom = grid_top + content_h + PANEL_PAD;

        let (_, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), bottom - top), Sense::hover());
        let p = ui.painter().clone();
        let island = Rect::from_min_max(Pos2::new(x0, top), Pos2::new(x0 + outer_w, bottom));
        p.rect_filled(island, R_PANEL, Color32::BLACK);
        p.rect_stroke(island, R_PANEL, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);

        if vis_widgets.is_empty() {
            p.text(Pos2::new(island.center().x, grid_top + 18.0), Align2::CENTER_CENTER, "No widget selected.", reg(12.0), DIM);
        }

        let (pointer, press_origin, released, any_down) = ui.ctx().input(|i| {
            (
                i.pointer.hover_pos().or(i.pointer.interact_pos()),
                i.pointer.press_origin(),
                i.pointer.any_released(),
                i.pointer.any_down(),
            )
        });
        let max_row = vis_widgets.iter().map(|w| w.row + w.h as u16).max().unwrap_or(0);
        let vis_ids: Vec<String> = vis_widgets.iter().map(|w| w.id.clone()).collect();

        // Live drag reflow: recompute from `drag.before` so tiles pushed aside snap back when you move past them.
        if let (Some(drag), Some(q)) = (self.drag.clone(), pointer) {
            let ghost_pos = q - drag.grab_offset;
            let center_x = ghost_pos.x + drag.size_px.x * 0.5;
            let target_col = if center_x > inner_x + col_w + GRID_GAP * 0.5 { 1u8 } else { 0u8 };
            let target_row = (((ghost_pos.y + EDITOR_ROW_H * 0.4 - grid_top) / (EDITOR_ROW_H + GRID_GAP)).floor().max(0.0) as u16).min(max_row);
            if let Some(idx) = drag.before.iter().position(|w| w.id == drag.id) {
                let mut preview = drag.before.clone();
                let clamped_col = if preview[idx].w >= 2 { 0 } else { target_col };
                if preview[idx].col != clamped_col || preview[idx].row != target_row {
                    layout::move_widget(&mut preview, idx, clamped_col, target_row, |w| vis_ids.contains(&w.id));
                }
                if self.s.widgets != preview {
                    self.s.widgets = preview;
                }
            }
        }

        // Live corner-handle drag resize: recompute from `rs.before` so shrinking back restores displaced tiles.
        if let (Some(rs), Some(q)) = (self.resize.clone(), pointer) {
            if let Some(idx) = rs.before.iter().position(|w| w.id == rs.id) {
                let base_widgets: Vec<Widget> = visible_indices.iter().map(|&i| rs.before[i].clone()).collect();
                let (base_rects, _) = layout::pack_rects(&base_widgets, inner_w, GRID_GAP, |w, _| {
                    w.h as f32 * EDITOR_ROW_H + (w.h.saturating_sub(1)) as f32 * GRID_GAP
                });
                if let Some(vis_pos) = visible_indices.iter().position(|&i| i == idx) {
                    let base_r = base_rects[vis_pos].translate(Vec2::new(inner_x, grid_top));
                    let want_w = if rs.orig_col == 1 {
                        if q.x < inner_x + col_w || q.x > inner_x + inner_w + 6.0 { 2u8 } else { 1u8 }
                    } else if q.x - base_r.min.x > col_w + GRID_GAP * 0.5 {
                        2u8
                    } else {
                        1u8
                    };
                    let want_h = if q.y - base_r.min.y > EDITOR_ROW_H + GRID_GAP * 0.5 { 2u8 } else { 1u8 };
                    let allowed = rs.before[idx].allowed_sizes();
                    let best = allowed
                        .iter()
                        .min_by_key(|&&(aw, ah)| (aw as i32 - want_w as i32).abs() * 2 + (ah as i32 - want_h as i32).abs())
                        .copied()
                        .unwrap_or((1, 1));
                    let mut preview = rs.before.clone();
                    if (preview[idx].w, preview[idx].h) != best {
                        if best.0 == 1 {
                            preview[idx].col = rs.orig_col;
                        }
                        layout::resize_widget(&mut preview, idx, best.0, best.1, |w| vis_ids.contains(&w.id));
                    }
                    if self.s.widgets != preview {
                        self.s.widgets = preview;
                    }
                }
            }
        }

        // Recompute target rects after any live drag/resize update
        let vis_widgets: Vec<Widget> = visible_indices.iter().map(|&idx| self.s.widgets[idx].clone()).collect();
        let (rel_rects, _) = layout::pack_rects(&vis_widgets, inner_w, GRID_GAP, |w, _| {
            w.h as f32 * EDITOR_ROW_H + (w.h.saturating_sub(1)) as f32 * GRID_GAP
        });

        let mut hide_id: Option<String> = None;
        let mut cycle_size_idx: Option<usize> = None;

        for (k, &idx) in visible_indices.iter().enumerate() {
            let w = &self.s.widgets[idx];
            let target_r = rel_rects[k].translate(Vec2::new(inner_x, grid_top));
            let prev_r = self.anim_rects.get(&w.id).copied().unwrap_or(target_r);
            let delta = (target_r.min - prev_r.min).length() + (target_r.max - prev_r.max).length();
            let draw_r = if delta > 0.5 {
                animating = true;
                lerp_rect(prev_r, target_r, 0.32)
            } else {
                target_r
            };
            self.anim_rects.insert(w.id.clone(), draw_r);

            let is_dragging_me = self.drag.as_ref().is_some_and(|d| d.id == w.id);
            let is_resizing_me = self.resize.as_ref().is_some_and(|rs| rs.id == w.id);
            let disabled_prov = w.provider().is_some_and(|pi| !self.s.providers[pi as usize]);

            let is_tall = draw_r.height() > 80.0;
            let head_cy = if is_tall { draw_r.min.y + 24.0 } else { draw_r.center().y };
            let resp = ui.interact(target_r, egui::Id::NULL.with("ai").with(("wtile", &w.id)), Sense::click_and_drag());
            let xr = Rect::from_center_size(Pos2::new(draw_r.max.x - 18.0, head_cy), Vec2::splat(20.0));
            let size_btn = Rect::from_center_size(Pos2::new(xr.min.x - 20.0, head_cy), Vec2::new(30.0, 20.0));
            let corner_r = Rect::from_min_max(Pos2::new(draw_r.max.x - 18.0, draw_r.max.y - 18.0), draw_r.max);

            let tile_hover = pointer.is_some_and(|q| draw_r.contains(q));
            let on_x = pointer.is_some_and(|q| xr.contains(q));
            let on_size = w.allowed_sizes().len() > 1 && pointer.is_some_and(|q| size_btn.contains(q));
            let on_corner = w.allowed_sizes().len() > 1 && pointer.is_some_and(|q| corner_r.contains(q));

            if resp.drag_started() {
                let origin = press_origin.or(pointer);
                let started_corner = w.allowed_sizes().len() > 1 && origin.is_some_and(|q| corner_r.contains(q));
                let started_x = origin.is_some_and(|q| xr.contains(q));
                let started_size = w.allowed_sizes().len() > 1 && origin.is_some_and(|q| size_btn.contains(q));
                if started_corner {
                    self.resize = Some(ResizeState { id: w.id.clone(), orig_col: w.col, before: self.s.widgets.clone() });
                } else if !started_x && !started_size {
                    let grab = origin.map(|q| q - draw_r.min).unwrap_or(Vec2::new(30.0, 20.0));
                    self.drag = Some(DragState {
                        id: w.id.clone(),
                        grab_offset: grab,
                        size_px: draw_r.size(),
                        before: self.s.widgets.clone(),
                    });
                }
            }

            if resp.hovered() && self.drag.is_none() && self.resize.is_none() {
                ui.ctx().set_cursor_icon(if on_corner {
                    CursorIcon::ResizeNwSe
                } else if on_x || on_size {
                    CursorIcon::PointingHand
                } else {
                    CursorIcon::Grab
                });
            }

            if resp.clicked() && self.drag.is_none() && self.resize.is_none() {
                if on_x {
                    hide_id = Some(w.id.clone());
                } else if on_size {
                    cycle_size_idx = Some(idx);
                }
            }

            if is_dragging_me {
                // Draw subtle drop-slot outline in place of the lifted tile
                p.rect_filled(target_r, R_CARD, Color32::from_rgba_unmultiplied(0x0a, 0x84, 0xff, 22));
                p.rect_stroke(target_r, R_CARD, Stroke::new(1.5, BLUE.gamma_multiply(0.75)), egui::StrokeKind::Inside);
            } else {
                draw_widget_tile(
                    &p,
                    draw_r,
                    w,
                    if disabled_prov { 0.45 } else { 1.0 },
                    tile_hover || is_resizing_me,
                    on_x,
                    on_size,
                    on_corner || is_resizing_me,
                    disabled_prov,
                );
            }
        }

        if let Some(id) = hide_id {
            let before = self.s.widgets.clone();
            self.push_undo(before);
            for w in &mut self.s.widgets {
                if w.id == id {
                    w.on = false;
                }
            }
            let remaining: Vec<String> = vis_ids.iter().filter(|x| *x != &id).cloned().collect();
            layout::resolve(&mut self.s.widgets, None, |w| remaining.contains(&w.id));
            changed = true;
        }
        if let Some(idx) = cycle_size_idx {
            let before = self.s.widgets.clone();
            self.push_undo(before);
            let (nw, nh) = self.s.widgets[idx].next_size();
            layout::resize_widget(&mut self.s.widgets, idx, nw, nh, |w| vis_ids.contains(&w.id));
            changed = true;
        }

        // Floating drag ghost
        if let Some(drag) = self.drag.clone() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            if let (Some(q), Some(w)) = (pointer, self.s.widgets.iter().find(|w| w.id == drag.id)) {
                let lp = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::NULL.with("ai").with("ghost")));
                let g = Rect::from_min_size(q - drag.grab_offset, drag.size_px);
                lp.rect_filled(g.translate(Vec2::new(0.0, 6.0)).expand(2.0), R_CARD + 2.0, Color32::from_black_alpha(100));
                draw_widget_tile(&lp, g, w, 0.96, true, false, false, false, false);
                lp.rect_stroke(g, R_CARD, Stroke::new(1.5, BLUE), egui::StrokeKind::Inside);
            }
            if released || !any_down {
                if released && self.s.widgets != drag.before {
                    self.push_undo(drag.before);
                    changed = true;
                } else if !released {
                    self.s.widgets = drag.before;
                }
                self.drag = None;
            }
        }

        if let Some(rs) = self.resize.clone() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeNwSe);
            if released || !any_down {
                if released && self.s.widgets != rs.before {
                    self.push_undo(rs.before);
                    changed = true;
                } else if !released {
                    self.s.widgets = rs.before;
                }
                self.resize = None;
            }
        }

        // Hidden widgets as "+ Widget" chips
        let off: Vec<String> = self
            .s
            .widgets
            .iter()
            .filter(|w| {
                if w.on || !w.is_known() {
                    return false;
                }
                if let Some(pi) = w.provider() {
                    let pr = &snap.providers[pi as usize];
                    if snap.ready && !pr.found && pr.limits.is_empty() && !pr.show {
                        return false;
                    }
                }
                true
            })
            .map(|w| w.id.clone())
            .collect();

        if !off.is_empty() {
            ui.add_space(10.0);
            let widths: Vec<f32> = off
                .iter()
                .map(|id| p.layout_no_wrap(layout::widget_name(id).to_string(), reg(12.0), TEXT).size().x + 48.0)
                .collect();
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
                    let id = &off[k];
                    let cr = Rect::from_min_size(Pos2::new(x, r.min.y), Vec2::new(widths[k], 26.0));
                    let resp = ui.interact(cr, egui::Id::NULL.with("ai").with(("chip", id)), Sense::click());
                    p.rect_filled(cr, 13.0, if resp.hovered() { Color32::from_rgb(0x38, 0x38, 0x3c) } else { Color32::from_rgb(0x2f, 0x2f, 0x32) });
                    p.rect_stroke(cr, 13.0, Stroke::new(1.0, Color32::from_rgb(0x55, 0x55, 0x5a)), egui::StrokeKind::Inside);
                    p.text(Pos2::new(cr.min.x + 10.0, cr.center().y), Align2::LEFT_CENTER, "+", reg(12.0), Color32::from_rgb(0xcf, 0xcf, 0xd3));
                    let ico_r = Rect::from_center_size(Pos2::new(cr.min.x + 27.0, cr.center().y), Vec2::splat(13.0));
                    if let Some(pi) = id.strip_prefix("limit:").and_then(providers::by_id) {
                        logo(&p, pi as u8, ico_r, None);
                    } else {
                        icon(&p, id, ico_r, DIM);
                    }
                    p.text(Pos2::new(cr.min.x + 38.0, cr.center().y), Align2::LEFT_CENTER, layout::widget_name(id), reg(12.0), Color32::from_rgb(0xcf, 0xcf, 0xd3));
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        let before = self.s.widgets.clone();
                        self.push_undo(before);
                        let bottom_row = self.s.widgets.iter().filter(|w| w.on).map(|w| w.row + w.h as u16).max().unwrap_or(0);
                        for w in &mut self.s.widgets {
                            if &w.id == id {
                                w.on = true;
                                w.col = 0;
                                w.row = bottom_row;
                            }
                        }
                        let mut next_vis = vis_ids.clone();
                        next_vis.push(id.clone());
                        layout::resolve(&mut self.s.widgets, None, |w| next_vis.contains(&w.id));
                        changed = true;
                    }
                    x += widths[k] + 6.0;
                }
                ui.add_space(6.0);
            }
        }
        hint(
            ui,
            "Drag any widget anywhere to place it. Click the size badge or drag the bottom-right corner to resize. ✕ hides a widget, Ctrl+Z undoes.",
            true,
        );
        (changed, animating)
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_widget_tile(
    p: &egui::Painter,
    r: Rect,
    w: &Widget,
    alpha: f32,
    hovered: bool,
    x_hover: bool,
    size_hover: bool,
    corner_hover: bool,
    disabled_prov: bool,
) {
    p.rect_filled(r, R_CARD, CARD.gamma_multiply(alpha));
    if hovered {
        p.rect_stroke(r, R_CARD, Stroke::new(1.0, Color32::from_rgb(0x34, 0x34, 0x39)), egui::StrokeKind::Inside);
    }
    let is_tall = r.height() > 80.0;
    let head_cy = if is_tall { r.min.y + 24.0 } else { r.center().y };
    let ir = Rect::from_center_size(Pos2::new(r.min.x + CARD_PAD_X + 7.5, head_cy), Vec2::splat(15.0));
    let label = match w.provider() {
        Some(i) => {
            logo(p, i, ir, Some(provider_color(i).gamma_multiply(alpha)));
            provider_name(i)
        }
        None => {
            icon(p, &w.id, ir, DIM.gamma_multiply(alpha));
            layout::widget_name(&w.id)
        }
    };
    p.text(Pos2::new(ir.max.x + 9.0, head_cy), Align2::LEFT_CENTER, label, sb(13.0), TEXT.gamma_multiply(alpha));

    if disabled_prov {
        p.text(Pos2::new(r.min.x + CARD_PAD_X, r.max.y - 16.0), Align2::LEFT_CENTER, "Provider off", reg(11.0), DIM);
    } else if r.height() > 80.0 {
        p.text(Pos2::new(r.min.x + CARD_PAD_X, r.max.y - 16.0), Align2::LEFT_CENTER, "Tall widget", reg(11.0), DIM.gamma_multiply(0.8));
    }

    // Close button
    let xr = Rect::from_center_size(Pos2::new(r.max.x - 18.0, head_cy), Vec2::splat(20.0));
    if x_hover {
        p.circle_filled(xr.center(), 10.0, Color32::from_rgb(0x2c, 0x2c, 0x30));
    }
    p.text(xr.center(), Align2::CENTER_CENTER, "✕", reg(12.5), if x_hover { TEXT } else { DIM.gamma_multiply(alpha) });

    // Size cycle badge (e.g. "1×1", "2×1", "1×2", "2×2")
    if w.allowed_sizes().len() > 1 {
        let sr = Rect::from_center_size(Pos2::new(xr.min.x - 20.0, head_cy), Vec2::new(30.0, 20.0));
        let fill = if size_hover {
            Color32::from_rgb(0x36, 0x36, 0x3c)
        } else if hovered {
            Color32::from_rgb(0x24, 0x24, 0x28)
        } else {
            Color32::from_rgb(0x1d, 0x1d, 0x20)
        };
        p.rect_filled(sr, R_CONTROL_INNER, fill.gamma_multiply(alpha));
        p.text(sr.center(), Align2::CENTER_CENTER, w.size_label(), reg(10.5), if size_hover { TEXT } else { DIM.gamma_multiply(alpha) });

        // Bottom-right corner resize grip
        let grip = Rect::from_min_max(Pos2::new(r.max.x - 15.0, r.max.y - 15.0), Pos2::new(r.max.x - 4.0, r.max.y - 4.0));
        let grip_col = if corner_hover {
            BLUE
        } else if hovered {
            Color32::from_rgb(0x6e, 0x6e, 0x74)
        } else {
            Color32::from_rgb(0x3a, 0x3a, 0x3f)
        };
        icon(p, "resize", grip, grip_col.gamma_multiply(alpha));
    }
}
