//! 2-column widget grid layout engine shared by the panel and the Settings editor.
//!
//! Widgets occupy explicit `(col, row, w, h)` cells (`col` in `0..2`, `w` in `1..=2`,
//! `h` in `1..=2`). Collision resolution keeps a moved or resized widget pinned at
//! its chosen slot and flows conflicting tiles cleanly out of the way, then compacts
//! empty rows without discarding horizontal column placement.

use crate::providers;
use egui::{Pos2, Rect, Vec2};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const COLS: u8 = 2;

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Widget {
    /// Widget kind id: `"awake"`, `"spending"`, `"now"`, `"trend"`, `"models"`,
    /// `"projects"`, `"activity"`, or `"limit:<provider_id>"`.
    pub id: String,
    pub col: u8,
    pub row: u16,
    pub w: u8,
    pub h: u8,
    #[serde(default = "yes")]
    pub on: bool,
}

impl Widget {
    pub fn new(id: impl Into<String>, col: u8, row: u16, w: u8, h: u8, on: bool) -> Self {
        let mut w = Widget { id: id.into(), col, row, w, h, on };
        w.clamp();
        w
    }

    pub fn provider(&self) -> Option<u8> {
        self.id.strip_prefix("limit:").and_then(providers::by_id).map(|i| i as u8)
    }

    pub fn is_known(&self) -> bool {
        self.provider().is_some()
            || matches!(self.id.as_str(), "awake" | "spending" | "now" | "trend" | "models" | "projects" | "activity")
    }

    pub fn allowed_sizes(&self) -> &'static [(u8, u8)] {
        allowed_sizes(&self.id)
    }

    pub fn clamp(&mut self) {
        let allowed = self.allowed_sizes();
        if !allowed.contains(&(self.w, self.h)) {
            let best = allowed
                .iter()
                .min_by_key(|&&(aw, ah)| (aw as i32 - self.w as i32).abs() * 2 + (ah as i32 - self.h as i32).abs())
                .copied()
                .unwrap_or((1, 1));
            self.w = best.0;
            self.h = best.1;
        }
        if self.w >= COLS {
            self.col = 0;
        } else {
            self.col = self.col.min(COLS - self.w);
        }
    }

    pub fn next_size(&self) -> (u8, u8) {
        let allowed = self.allowed_sizes();
        let cur = allowed.iter().position(|&s| s == (self.w, self.h)).unwrap_or(0);
        allowed[(cur + 1) % allowed.len()]
    }

    pub fn size_label(&self) -> &'static str {
        match (self.w, self.h) {
            (1, 1) => "1×1",
            (2, 1) => "2×1",
            (1, 2) => "1×2",
            (2, 2) => "2×2",
            _ => "1×1",
        }
    }
}

pub fn allowed_sizes(id: &str) -> &'static [(u8, u8)] {
    if id.starts_with("limit:") {
        &[(1, 1), (2, 1)]
    } else {
        match id {
            "awake" => &[(1, 1), (2, 1)],
            "spending" => &[(1, 1), (2, 1)],
            "now" => &[(1, 1), (2, 1), (1, 2)],
            "trend" => &[(1, 1), (2, 1), (2, 2)],
            "models" | "projects" => &[(1, 1), (2, 1), (1, 2), (2, 2)],
            "activity" => &[(1, 1), (2, 1), (2, 2)],
            _ => &[(1, 1), (2, 1)],
        }
    }
}

pub fn default_size(id: &str) -> (u8, u8) {
    match id {
        "awake" | "trend" | "activity" => (2, 1),
        _ => (1, 1),
    }
}

pub fn widget_name(id: &str) -> &'static str {
    if let Some(p) = id.strip_prefix("limit:").and_then(providers::by_id) {
        return providers::name(p as u8);
    }
    match id {
        "awake" => "Keep awake",
        "spending" => "Spending",
        "now" => "Now",
        "trend" => "Trend",
        "models" => "Models",
        "projects" => "Projects",
        "activity" => "Activity",
        _ => "Widget",
    }
}

pub fn overlaps(a: &Widget, b: &Widget) -> bool {
    let a_x1 = a.col + a.w;
    let b_x1 = b.col + b.w;
    let a_y1 = a.row + a.h as u16;
    let b_y1 = b.row + b.h as u16;
    a.col < b_x1 && b.col < a_x1 && a.row < b_y1 && b.row < a_y1
}

/// Checks whether a widget fits at `(col, row)` without colliding with `placed`.
fn fits(placed: &[Widget], col: u8, row: u16, w: u8, h: u8) -> bool {
    let probe = Widget { id: String::new(), col, row, w, h, on: true };
    placed.iter().all(|other| !overlaps(&probe, other))
}

/// Resolves collisions among `widgets`, keeping `pinned` (if any) at its target slot,
/// then compacts empty rows. Only widgets where `visible(w)` is true participate in collision.
pub fn resolve(widgets: &mut [Widget], pinned: Option<usize>, visible: impl Fn(&Widget) -> bool) {
    for w in widgets.iter_mut() {
        w.clamp();
    }
    let mut placed: Vec<Widget> = Vec::new();
    if let Some(pi) = pinned {
        if pi < widgets.len() && visible(&widgets[pi]) {
            placed.push(widgets[pi].clone());
        }
    }
    let mut order: Vec<usize> = (0..widgets.len())
        .filter(|&i| Some(i) != pinned && visible(&widgets[i]))
        .collect();
    order.sort_by_key(|&i| (widgets[i].row, widgets[i].col, i));

    for i in order {
        let mut w = widgets[i].clone();
        while !fits(&placed, w.col, w.row, w.w, w.h) {
            w.row = w.row.saturating_add(1);
        }
        widgets[i].row = w.row;
        placed.push(w);
    }

    // Compact completely empty rows while preserving relative vertical order.
    let used_rows: BTreeSet<u16> = widgets
        .iter()
        .filter(|w| visible(w))
        .flat_map(|w| w.row..w.row + w.h as u16)
        .collect();
    if used_rows.is_empty() {
        return;
    }
    let row_list: Vec<u16> = used_rows.into_iter().collect();
    for w in widgets.iter_mut().filter(|w| visible(w)) {
        if let Ok(new_r) = row_list.binary_search(&w.row) {
            w.row = new_r as u16;
        }
    }
}

/// Computes visual rectangles for a list of visible widgets on the 2-column grid.
/// `height_fn(widget, width_in_points)` returns the required height in points.
/// Returns `(rects, total_height)` where `rects` are positioned relative to `(0, 0)`.
pub fn pack_rects(
    widgets: &[Widget],
    inner_w: f32,
    gap: f32,
    height_fn: impl Fn(&Widget, f32) -> f32,
) -> (Vec<Rect>, f32) {
    if widgets.is_empty() {
        return (vec![], 0.0);
    }
    let mut resolved = widgets.to_vec();
    resolve(&mut resolved, None, |_| true);

    let num_rows = resolved.iter().map(|w| (w.row + w.h as u16) as usize).max().unwrap_or(0);
    if num_rows == 0 {
        return (vec![], 0.0);
    }
    let col_w = (inner_w - gap) / 2.0;
    let width_of = |w: &Widget| if w.w >= 2 { inner_w } else { col_w };
    let mut row_h = vec![0.0f32; num_rows];

    // Pass 1: single-row widgets establish baseline row heights.
    for w in &resolved {
        if w.h == 1 {
            let r = w.row as usize;
            row_h[r] = row_h[r].max(height_fn(w, width_of(w)));
        }
    }
    // Pass 2: multi-row widgets expand their spanned rows if they need more height.
    for w in &resolved {
        if w.h > 1 {
            let r0 = w.row as usize;
            let span = (w.h as usize).min(num_rows - r0);
            let need = height_fn(w, width_of(w));
            let cur: f32 = row_h[r0..r0 + span].iter().sum::<f32>() + gap * (span - 1) as f32;
            if need > cur {
                let extra = need - cur;
                let zero_rows: Vec<usize> = (r0..r0 + span).filter(|&r| row_h[r] == 0.0).collect();
                if !zero_rows.is_empty() {
                    let per = extra / zero_rows.len() as f32;
                    for r in zero_rows {
                        row_h[r] += per;
                    }
                } else {
                    let per = extra / span as f32;
                    for r in r0..r0 + span {
                        row_h[r] += per;
                    }
                }
            }
        }
    }

    let mut row_y = vec![0.0f32; num_rows];
    let mut y = 0.0;
    for r in 0..num_rows {
        row_y[r] = y;
        y += row_h[r] + gap;
    }
    let total_h = (y - gap).max(0.0);

    let rects = resolved
        .iter()
        .map(|w| {
            let r0 = w.row as usize;
            let span = (w.h as usize).min(num_rows - r0);
            let x = if w.col == 1 { col_w + gap } else { 0.0 };
            let rw = width_of(w);
            let rh = row_h[r0..r0 + span].iter().sum::<f32>() + gap * (span - 1) as f32;
            Rect::from_min_size(Pos2::new(x, row_y[r0]), Vec2::new(rw, rh))
        })
        .collect();
    (rects, total_h)
}

/// Moves widget at `idx` to `(target_col, target_row)`.
/// - Exact same-size tile at target: swaps them cleanly.
/// - Moving downward over tiles that occupy intermediate/target rows: shifts those
///   displaced tiles up into the vacated row(s) so dragging 1 row down always moves.
/// - Otherwise pins the moved widget and reflows colliding tiles downward.
pub fn move_widget(
    widgets: &mut [Widget],
    idx: usize,
    target_col: u8,
    target_row: u16,
    visible: impl Fn(&Widget) -> bool,
) {
    if idx >= widgets.len() {
        return;
    }
    let w = widgets[idx].w;
    let h = widgets[idx].h;
    let col = if w >= COLS { 0 } else { target_col.min(COLS - w) };
    let old_col = widgets[idx].col;
    let old_row = widgets[idx].row;

    // Direct swap when dragging onto an identically sized tile.
    let swap_idx = widgets.iter().enumerate().find_map(|(i, other)| {
        (i != idx
            && visible(other)
            && other.col == col
            && other.row == target_row
            && other.w == w
            && other.h == h)
            .then_some(i)
    });
    if let Some(j) = swap_idx {
        widgets[j].col = old_col;
        widgets[j].row = old_row;
        widgets[idx].col = col;
        widgets[idx].row = target_row;
        resolve(widgets, Some(idx), visible);
        return;
    }

    // When moving downward, shift tiles in the displaced band up into the vacated space
    // so dragging e.g. a 2x1 tile 1 row down past two 1x1 tiles moves cleanly instead of snapping back.
    if target_row > old_row {
        let probe = Widget { id: String::new(), col, row: target_row, w, h, on: true };
        for i in 0..widgets.len() {
            if i == idx || !visible(&widgets[i]) {
                continue;
            }
            if widgets[i].row > old_row && widgets[i].row <= target_row && overlaps(&widgets[i], &probe) {
                widgets[i].row = widgets[i].row.saturating_sub(h as u16);
            }
        }
    }

    widgets[idx].col = col;
    widgets[idx].row = target_row;
    resolve(widgets, Some(idx), visible);
}

/// Resizes widget at `idx` to `(new_w, new_h)` (clamped to allowed sizes) and resolves overlaps.
pub fn resize_widget(
    widgets: &mut [Widget],
    idx: usize,
    new_w: u8,
    new_h: u8,
    visible: impl Fn(&Widget) -> bool,
) {
    if idx >= widgets.len() {
        return;
    }
    widgets[idx].w = new_w;
    widgets[idx].h = new_h;
    widgets[idx].clamp();
    resolve(widgets, Some(idx), visible);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_places_tall_widget_beside_two_half_widgets() {
        let widgets = vec![
            Widget::new("models", 0, 0, 1, 2, true),
            Widget::new("limit:claude", 1, 0, 1, 1, true),
            Widget::new("spending", 1, 1, 1, 1, true),
        ];
        let (rects, total) = pack_rects(&widgets, 510.0, 10.0, |w, _| if w.h == 2 { 180.0 } else { 80.0 });
        assert_eq!(rects.len(), 3);
        assert!((rects[0].width() - 250.0).abs() < 0.1);
        assert!((rects[1].min.x - 260.0).abs() < 0.1);
        assert!((rects[0].height() - total).abs() < 0.1);
        assert!((rects[1].height() - 85.0).abs() < 0.1);
        assert!((rects[2].height() - 85.0).abs() < 0.1);
        assert!((rects[2].max.y - rects[0].max.y).abs() < 0.1);
    }

    #[test]
    fn move_widget_swaps_same_size_and_reflows_on_overlap() {
        let mut widgets = vec![
            Widget::new("limit:claude", 0, 0, 1, 1, true),
            Widget::new("limit:antigravity", 1, 0, 1, 1, true),
            Widget::new("trend", 0, 1, 2, 1, true),
        ];
        move_widget(&mut widgets, 0, 1, 0, |w| w.on);
        assert_eq!((widgets[0].col, widgets[0].row), (1, 0));
        assert_eq!((widgets[1].col, widgets[1].row), (0, 0));

        resize_widget(&mut widgets, 0, 2, 1, |w| w.on);
        assert_eq!((widgets[0].col, widgets[0].row, widgets[0].w), (0, 0, 2));
        assert!(widgets[1].row >= 1);
        assert!(!overlaps(&widgets[0], &widgets[1]));
        assert!(!overlaps(&widgets[1], &widgets[2]));
    }

    #[test]
    fn move_wide_widget_one_row_down_past_pair_of_half_widgets() {
        let mut widgets = vec![
            Widget::new("awake", 0, 0, 2, 1, true),
            Widget::new("limit:claude", 0, 1, 1, 1, true),
            Widget::new("limit:antigravity", 1, 1, 1, 1, true),
            Widget::new("trend", 0, 2, 2, 1, true),
        ];
        move_widget(&mut widgets, 0, 0, 1, |w| w.on);
        assert_eq!(widgets[0].row, 1, "awake should move down to row 1");
        assert_eq!(widgets[1].row, 0, "claude should shift up to row 0");
        assert_eq!(widgets[2].row, 0, "antigravity should shift up to row 0");
        assert_eq!(widgets[3].row, 2, "trend stays at row 2");
    }
}
