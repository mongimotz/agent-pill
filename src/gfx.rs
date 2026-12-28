//! Fast CPU renderer for egui into a premultiplied BGRA buffer:
//! - Intercepts solid/stroked `Shape::Rect` and `Shape::Circle` before tessellation
//!   and rasterises them with exact analytical SDF anti-aliasing (zero polygon facets,
//!   fast horizontal span fills).
//! - Handles `PanelMask` callbacks in exact Z-order (after scrolled cards, before
//!   tooltips and foreground menus) so outer rounded corners never clip tooltips.
//! - Blits 1:1 axis-aligned glyph/image quads directly with rounded integer blending.
//! - Uses incremental edge steppers for remaining tessellated meshes (paths/icons).

use egui::epaint::{CircleShape, ClippedPrimitive, ClippedShape, ImageDelta, Primitive, RectShape, Shape, TextureId};
use egui::{Color32, ImageData, Rect, StrokeKind, TexturesDelta};
use std::collections::HashMap;

/// PaintCallback payload for masking the layered panel's outer rounded corners and
/// painting a crisp device-pixel-aligned border before tooltips/menus are rendered.
pub struct PanelMask {
    pub w_pt: f32,
    pub h_pt: f32,
    pub r_pt: f32,
    pub border: Color32,
}

struct Tex {
    w: usize,
    h: usize,
    px: Vec<[u8; 4]>, // premultiplied BGRA
}

#[derive(Default)]
pub struct Raster {
    textures: HashMap<TextureId, Tex>,
}

/// Owned premultiplied BGRA buffer (used for screenshots and tests).
#[cfg_attr(not(feature = "screenshots"), allow(dead_code))]
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[u8; 4]>,
}

#[cfg_attr(not(feature = "screenshots"), allow(dead_code))]
impl Canvas {
    pub fn new(w: usize, h: usize, fill_bgra: [u8; 4]) -> Canvas {
        Canvas { w, h, px: vec![fill_bgra; w * h] }
    }

    pub fn as_mut(&mut self) -> CanvasMut<'_> {
        CanvasMut { w: self.w, h: self.h, px: &mut self.px }
    }
}

/// Borrowed premultiplied BGRA pixel slice (can point directly into a Win32 DIB).
pub struct CanvasMut<'a> {
    pub w: usize,
    pub h: usize,
    pub px: &'a mut [[u8; 4]],
}

#[inline(always)]
pub fn color_to_bgra(c: Color32) -> [u8; 4] {
    let [r, g, b, a] = c.to_array();
    [b, g, r, a]
}

#[inline(always)]
fn div255(v: u32) -> u8 {
    ((v + 128 + ((v + 128) >> 8)) >> 8) as u8
}

#[inline(always)]
fn blend_over(dst: &mut [u8; 4], src: [u8; 4]) {
    let sa = src[3];
    if sa == 0 {
        return;
    }
    if sa == 255 {
        *dst = src;
        return;
    }
    let inv = 255u32 - sa as u32;
    dst[0] = (src[0] as u32 + div255(dst[0] as u32 * inv) as u32).min(255) as u8;
    dst[1] = (src[1] as u32 + div255(dst[1] as u32 * inv) as u32).min(255) as u8;
    dst[2] = (src[2] as u32 + div255(dst[2] as u32 * inv) as u32).min(255) as u8;
    dst[3] = (sa as u32 + div255(dst[3] as u32 * inv) as u32).min(255) as u8;
}

#[inline(always)]
fn scale_premul(c: [u8; 4], cov: f32) -> [u8; 4] {
    if cov <= 0.0 {
        return [0; 4];
    }
    if cov >= 1.0 {
        return c;
    }
    let m = (cov * 255.0 + 0.5) as u32;
    [
        div255(c[0] as u32 * m),
        div255(c[1] as u32 * m),
        div255(c[2] as u32 * m),
        div255(c[3] as u32 * m),
    ]
}

#[inline(always)]
fn over_premul(top: [u8; 4], bot: [u8; 4]) -> [u8; 4] {
    let mut out = bot;
    blend_over(&mut out, top);
    out
}

impl Raster {
    pub fn update(&mut self, delta: &mut TexturesDelta) {
        for (id, deltas) in &delta.set {
            for d in deltas {
                self.set(*id, d);
            }
        }
        for id in &delta.free {
            self.textures.remove(id);
        }
        delta.clear();
    }

    fn set(&mut self, id: TextureId, d: &ImageDelta) {
        let ImageData::Color(img) = &d.image;
        let [w, h] = img.resolution();
        let src: Vec<[u8; 4]> = img.pixels().iter().map(|c| color_to_bgra(*c)).collect();
        match d.pos {
            None => {
                self.textures.insert(id, Tex { w, h, px: src });
            }
            Some([x0, y0]) => {
                let Some(t) = self.textures.get_mut(&id) else { return };
                for y in 0..h {
                    if y0 + y >= t.h {
                        break;
                    }
                    let dst_row = (y0 + y) * t.w + x0;
                    let max_x = w.min(t.w.saturating_sub(x0));
                    t.px[dst_row..dst_row + max_x].copy_from_slice(&src[y * w..y * w + max_x]);
                }
            }
        }
    }

    /// Paints egui shapes in exact Z-order, using analytical SDF for solid/stroked
    /// rectangles and circles, `PanelMask` callbacks in place, and tessellation for text/paths/images.
    pub fn paint_shapes(&self, ctx: &egui::Context, shapes: Vec<ClippedShape>, ppp: f32, c: &mut CanvasMut<'_>) {
        let mut pending: Vec<ClippedShape> = Vec::new();
        for cs in shapes {
            if cs.transform_after_tessellation != egui::emath::TSTransform::IDENTITY {
                pending.push(cs);
            } else {
                self.walk_shape(ctx, cs.clip_rect, cs.shape, ppp, c, &mut pending);
            }
        }
        if !pending.is_empty() {
            let prims = ctx.tessellate(pending, ppp);
            self.paint(&prims, ppp, c);
        }
    }

    fn flush(&self, ctx: &egui::Context, pending: &mut Vec<ClippedShape>, ppp: f32, c: &mut CanvasMut<'_>) {
        if !pending.is_empty() {
            let batch = std::mem::take(pending);
            let prims = ctx.tessellate(batch, ppp);
            self.paint(&prims, ppp, c);
        }
    }

    fn walk_shape(
        &self,
        ctx: &egui::Context,
        clip: Rect,
        shape: Shape,
        ppp: f32,
        c: &mut CanvasMut<'_>,
        pending: &mut Vec<ClippedShape>,
    ) {
        match shape {
            Shape::Noop => {}
            Shape::Vec(list) => {
                for s in list {
                    self.walk_shape(ctx, clip, s, ppp, c, pending);
                }
            }
            Shape::Rect(rs) if rs.blur_width == 0.0 && rs.brush.is_none() && rs.angle == 0.0 => {
                self.flush(ctx, pending, ppp, c);
                paint_sdf_rect(c, clip, ppp, &rs);
            }
            Shape::Circle(cs) => {
                self.flush(ctx, pending, ppp, c);
                paint_sdf_circle(c, clip, ppp, &cs);
            }
            Shape::Callback(cb) => {
                self.flush(ctx, pending, ppp, c);
                if let Some(mask) = cb.callback.downcast_ref::<PanelMask>() {
                    mask_and_border_panel(c, mask.w_pt, mask.h_pt, mask.r_pt, mask.border, ppp);
                }
            }
            other => {
                pending.push(ClippedShape {
                    clip_rect: clip,
                    shape: other,
                    transform_after_tessellation: egui::emath::TSTransform::IDENTITY,
                });
            }
        }
    }

    pub fn paint(&self, prims: &[ClippedPrimitive], ppp: f32, c: &mut CanvasMut<'_>) {
        for p in prims {
            let clip = clip_px(p.clip_rect, ppp, c.w, c.h);
            if clip.0 >= clip.2 || clip.1 >= clip.3 {
                continue;
            }
            match &p.primitive {
                Primitive::Mesh(mesh) => {
                    let tex = self.textures.get(&mesh.texture_id);
                    let idxs = &mesh.indices;
                    let verts = &mesh.vertices;
                    let mut i = 0;
                    while i + 2 < idxs.len() {
                        if i + 5 < idxs.len() {
                            if let Some(t) = tex {
                                if blit_aligned_quad(c, clip, ppp, verts, &idxs[i..i + 6], t) {
                                    i += 6;
                                    continue;
                                }
                            }
                        }
                        let v = [
                            &verts[idxs[i] as usize],
                            &verts[idxs[i + 1] as usize],
                            &verts[idxs[i + 2] as usize],
                        ];
                        triangle(c, clip, ppp, v, tex);
                        i += 3;
                    }
                }
                Primitive::Clear(r) => {
                    let (x0, y0) = (((r.min.x * ppp) as i32).max(clip.0), ((r.min.y * ppp) as i32).max(clip.1));
                    let (x1, y1) = (((r.max.x * ppp) as i32).min(clip.2), ((r.max.y * ppp) as i32).min(clip.3));
                    if x0 < x1 && y0 < y1 {
                        for y in y0..y1 {
                            let row = y as usize * c.w;
                            c.px[row + x0 as usize..row + x1 as usize].fill([0; 4]);
                        }
                    }
                }
                Primitive::Callback(cb) => {
                    if let Some(mask) = cb.callback.downcast_ref::<PanelMask>() {
                        mask_and_border_panel(c, mask.w_pt, mask.h_pt, mask.r_pt, mask.border, ppp);
                    }
                }
            }
        }
    }
}

#[inline]
fn clip_px(r: Rect, ppp: f32, w: usize, h: usize) -> (i32, i32, i32, i32) {
    (
        (r.min.x * ppp).round().max(0.0) as i32,
        (r.min.y * ppp).round().max(0.0) as i32,
        (r.max.x * ppp).round().min(w as f32) as i32,
        (r.max.y * ppp).round().min(h as f32) as i32,
    )
}

#[inline(always)]
fn sd_rrect(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r_nw: f32, r_ne: f32, r_sw: f32, r_se: f32) -> f32 {
    let dx = px - cx;
    let dy = py - cy;
    let r = if dy < 0.0 {
        if dx < 0.0 { r_nw } else { r_ne }
    } else if dx < 0.0 {
        r_sw
    } else {
        r_se
    };
    let qx = dx.abs() - hx + r;
    let qy = dy.abs() - hy + r;
    qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - r
}

fn paint_sdf_rect(c: &mut CanvasMut<'_>, clip_rect: Rect, ppp: f32, rs: &RectShape) {
    let clip = clip_px(clip_rect, ppp, c.w, c.h);
    if clip.0 >= clip.2 || clip.1 >= clip.3 {
        return;
    }
    let fill = color_to_bgra(rs.fill);
    let has_fill = fill[3] > 0;
    let stroke_col = color_to_bgra(rs.stroke.color);
    let sw = if rs.stroke.width > 0.0 && stroke_col[3] > 0 { rs.stroke.width * ppp } else { 0.0 };
    let has_stroke = sw > 0.0;
    if !has_fill && !has_stroke {
        return;
    }
    if rs.rect.width() <= 0.0 || rs.rect.height() <= 0.0 {
        return;
    }

    let snap = rs.round_to_pixels.unwrap_or(true);
    let (mut x0, mut y0, mut x1, mut y1) = (rs.rect.min.x * ppp, rs.rect.min.y * ppp, rs.rect.max.x * ppp, rs.rect.max.y * ppp);
    if snap {
        x0 = x0.round();
        y0 = y0.round();
        x1 = x1.round();
        y1 = y1.round();
    }
    let w = x1 - x0;
    let h = y1 - y0;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let max_r = (w.min(h) * 0.5).max(0.0);
    let r_nw = (rs.corner_radius.nw as f32 * ppp).min(max_r);
    let r_ne = (rs.corner_radius.ne as f32 * ppp).min(max_r);
    let r_sw = (rs.corner_radius.sw as f32 * ppp).min(max_r);
    let r_se = (rs.corner_radius.se as f32 * ppp).min(max_r);

    let outset = match (has_stroke, rs.stroke_kind) {
        (true, StrokeKind::Outside) => sw,
        (true, StrokeKind::Middle) => sw * 0.5,
        _ => 0.0,
    };
    let bx0 = ((x0 - outset - 1.0).floor() as i32).max(clip.0);
    let by0 = ((y0 - outset - 1.0).floor() as i32).max(clip.1);
    let bx1 = ((x1 + outset + 1.0).ceil() as i32).min(clip.2);
    let by1 = ((y1 + outset + 1.0).ceil() as i32).min(clip.3);
    if bx0 >= bx1 || by0 >= by1 {
        return;
    }

    let max_corner = r_nw.max(r_ne).max(r_sw).max(r_se);
    if !has_stroke && max_corner == 0.0 && snap {
        let sx0 = (x0 as i32).max(clip.0);
        let sy0 = (y0 as i32).max(clip.1);
        let sx1 = (x1 as i32).min(clip.2);
        let sy1 = (y1 as i32).min(clip.3);
        if sx0 < sx1 && sy0 < sy1 {
            for y in sy0..sy1 {
                let row = y as usize * c.w;
                if fill[3] == 255 {
                    c.px[row + sx0 as usize..row + sx1 as usize].fill(fill);
                } else {
                    for x in sx0..sx1 {
                        blend_over(&mut c.px[row + x as usize], fill);
                    }
                }
            }
        }
        return;
    }

    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let hx = w * 0.5;
    let hy = h * 0.5;

    let (stroke_outer_d, stroke_inner_d) = match rs.stroke_kind {
        StrokeKind::Inside => (0.0, -sw),
        StrokeKind::Middle => (sw * 0.5, -sw * 0.5),
        StrokeKind::Outside => (sw, 0.0),
    };
    let stroke_over_fill = if has_fill && has_stroke { over_premul(stroke_col, fill) } else { stroke_col };

    let inset_left = r_nw.max(r_sw).max(if has_stroke { -stroke_inner_d } else { 0.0 }) + 1.0;
    let inset_right = r_ne.max(r_se).max(if has_stroke { -stroke_inner_d } else { 0.0 }) + 1.0;
    let inset_top = r_nw.max(r_ne).max(if has_stroke { -stroke_inner_d } else { 0.0 }) + 1.0;
    let inset_bot = r_sw.max(r_se).max(if has_stroke { -stroke_inner_d } else { 0.0 }) + 1.0;

    let fast_y0 = ((y0 + inset_top).ceil() as i32).max(by0);
    let fast_y1 = ((y1 - inset_bot).floor() as i32).min(by1);
    let fast_x0 = ((x0 + inset_left).ceil() as i32).max(bx0);
    let fast_x1 = ((x1 - inset_right).floor() as i32).min(bx1);
    let can_fast_mid = fast_y0 < fast_y1 && fast_x0 < fast_x1;

    let paint_px = |dst: &mut [u8; 4], px: f32, py: f32| {
        let d = sd_rrect(px, py, cx, cy, hx, hy, r_nw, r_ne, r_sw, r_se);
        if has_fill && !has_stroke {
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_over(dst, scale_premul(fill, cov));
            }
        } else if !has_fill && has_stroke {
            let c_out = (0.5 - (d - stroke_outer_d)).clamp(0.0, 1.0);
            let c_in = (0.5 - (d - stroke_inner_d)).clamp(0.0, 1.0);
            let cov = (c_out - c_in).max(0.0);
            if cov > 0.0 {
                blend_over(dst, scale_premul(stroke_col, cov));
            }
        } else if rs.stroke_kind == StrokeKind::Inside {
            let c_out = (0.5 - d).clamp(0.0, 1.0);
            if c_out <= 0.0 {
                return;
            }
            let c_in = (0.5 - (d + sw)).clamp(0.0, 1.0);
            let c_str = (c_out - c_in).max(0.0);
            let mut src = [0u8; 4];
            for k in 0..4 {
                src[k] = (stroke_over_fill[k] as f32 * c_str + fill[k] as f32 * c_in + 0.5).min(255.0) as u8;
            }
            blend_over(dst, src);
        } else {
            let c_fill = (0.5 - d).clamp(0.0, 1.0);
            if c_fill > 0.0 {
                blend_over(dst, scale_premul(fill, c_fill));
            }
            let c_out = (0.5 - (d - stroke_outer_d)).clamp(0.0, 1.0);
            let c_in = (0.5 - (d - stroke_inner_d)).clamp(0.0, 1.0);
            let cov = (c_out - c_in).max(0.0);
            if cov > 0.0 {
                blend_over(dst, scale_premul(stroke_col, cov));
            }
        }
    };

    for y in by0..by1 {
        let py = y as f32 + 0.5;
        let row = y as usize * c.w;
        if can_fast_mid && y >= fast_y0 && y < fast_y1 {
            for x in bx0..fast_x0 {
                paint_px(&mut c.px[row + x as usize], x as f32 + 0.5, py);
            }
            if has_fill {
                if fill[3] == 255 {
                    c.px[row + fast_x0 as usize..row + fast_x1 as usize].fill(fill);
                } else {
                    for x in fast_x0..fast_x1 {
                        blend_over(&mut c.px[row + x as usize], fill);
                    }
                }
            }
            for x in fast_x1..bx1 {
                paint_px(&mut c.px[row + x as usize], x as f32 + 0.5, py);
            }
        } else {
            for x in bx0..bx1 {
                paint_px(&mut c.px[row + x as usize], x as f32 + 0.5, py);
            }
        }
    }
}

fn paint_sdf_circle(c: &mut CanvasMut<'_>, clip_rect: Rect, ppp: f32, cs: &CircleShape) {
    let clip = clip_px(clip_rect, ppp, c.w, c.h);
    if clip.0 >= clip.2 || clip.1 >= clip.3 {
        return;
    }
    let fill = color_to_bgra(cs.fill);
    let has_fill = fill[3] > 0;
    let stroke_col = color_to_bgra(cs.stroke.color);
    let sw = if cs.stroke.width > 0.0 && stroke_col[3] > 0 { cs.stroke.width * ppp } else { 0.0 };
    let has_stroke = sw > 0.0;
    if !has_fill && !has_stroke {
        return;
    }
    let cx = cs.center.x * ppp;
    let cy = cs.center.y * ppp;
    let r = cs.radius * ppp;
    let ext = r + sw * 0.5 + 1.0;
    let bx0 = ((cx - ext).floor() as i32).max(clip.0);
    let by0 = ((cy - ext).floor() as i32).max(clip.1);
    let bx1 = ((cx + ext).ceil() as i32).min(clip.2);
    let by1 = ((cy + ext).ceil() as i32).min(clip.3);
    if bx0 >= bx1 || by0 >= by1 {
        return;
    }
    for y in by0..by1 {
        let dy = y as f32 + 0.5 - cy;
        let row = y as usize * c.w;
        for x in bx0..bx1 {
            let dx = x as f32 + 0.5 - cx;
            let d = dx.hypot(dy) - r;
            if has_fill {
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    blend_over(&mut c.px[row + x as usize], scale_premul(fill, cov));
                }
            }
            if has_stroke {
                let c_out = (0.5 - (d - sw * 0.5)).clamp(0.0, 1.0);
                let c_in = (0.5 - (d + sw * 0.5)).clamp(0.0, 1.0);
                let cov = (c_out - c_in).max(0.0);
                if cov > 0.0 {
                    blend_over(&mut c.px[row + x as usize], scale_premul(stroke_col, cov));
                }
            }
        }
    }
}

/// Applies an analytical rounded-rect alpha mask to the 4 corner regions of a layered window
/// and paints a crisp whole-device-pixel inside border on top.
pub fn mask_and_border_panel(c: &mut CanvasMut<'_>, w_pt: f32, h_pt: f32, r_pt: f32, border: Color32, ppp: f32) {
    let x1 = (w_pt * ppp).round().min(c.w as f32);
    let y1 = (h_pt * ppp).round().min(c.h as f32);
    if x1 <= 2.0 || y1 <= 2.0 {
        return;
    }
    let r = (r_pt * ppp).min(x1.min(y1) * 0.5);
    let cx = x1 * 0.5;
    let cy = y1 * 0.5;
    let hx = x1 * 0.5;
    let hy = y1 * 0.5;
    let iw = (x1 as usize).min(c.w);
    let ih = (y1 as usize).min(c.h);
    let cb = r.ceil() as usize + 2;

    // Non-overlapping corner bands so pixels are never masked twice on short panels.
    let y_top_end = cb.min(ih);
    let y_bot_start = ih.saturating_sub(cb).max(y_top_end);
    let x_left_end = cb.min(iw);
    let x_right_start = iw.saturating_sub(cb).max(x_left_end);

    for (ys, ye) in [(0, y_top_end), (y_bot_start, ih)] {
        for y in ys..ye {
            let py = y as f32 + 0.5;
            let row = y * c.w;
            for (xs, xe) in [(0, x_left_end), (x_right_start, iw)] {
                for x in xs..xe {
                    let d = sd_rrect(x as f32 + 0.5, py, cx, cy, hx, hy, r, r, r, r);
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    if cov < 1.0 {
                        c.px[row + x] = scale_premul(c.px[row + x], cov);
                    }
                }
            }
        }
    }

    // Whole device-pixel border width for crispness at 125% / 150% DPI.
    let stroke_pt = ppp.round().max(1.0) / ppp;
    let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(w_pt, h_pt));
    let border_shape = RectShape::stroke(rect, r_pt, egui::Stroke::new(stroke_pt, border), StrokeKind::Inside);
    paint_sdf_rect(c, rect, ppp, &border_shape);
}

// ---------------------------------------------------------------- fast 1:1 glyph / image quad blit

fn blit_aligned_quad(
    c: &mut CanvasMut<'_>,
    clip: (i32, i32, i32, i32),
    ppp: f32,
    verts: &[egui::epaint::Vertex],
    idx: &[u32],
    tex: &Tex,
) -> bool {
    if tex.w == 0 || tex.h == 0 {
        return true;
    }
    let mut uniq = [0u32; 4];
    let mut count = 0usize;
    for &k in idx {
        if !uniq[..count].contains(&k) {
            if count == 4 {
                return false;
            }
            uniq[count] = k;
            count += 1;
        }
    }
    if count != 4 {
        return false;
    }
    let vs = [
        &verts[uniq[0] as usize],
        &verts[uniq[1] as usize],
        &verts[uniq[2] as usize],
        &verts[uniq[3] as usize],
    ];
    let color = vs[0].color;
    if vs[1].color != color || vs[2].color != color || vs[3].color != color {
        return false;
    }
    let min_x = vs.iter().map(|v| v.pos.x).fold(f32::INFINITY, f32::min);
    let max_x = vs.iter().map(|v| v.pos.x).fold(f32::NEG_INFINITY, f32::max);
    let min_y = vs.iter().map(|v| v.pos.y).fold(f32::INFINITY, f32::min);
    let max_y = vs.iter().map(|v| v.pos.y).fold(f32::NEG_INFINITY, f32::max);
    for v in &vs {
        let on_x = (v.pos.x - min_x).abs() < 1e-3 || (v.pos.x - max_x).abs() < 1e-3;
        let on_y = (v.pos.y - min_y).abs() < 1e-3 || (v.pos.y - max_y).abs() < 1e-3;
        if !on_x || !on_y {
            return false;
        }
    }
    let min_u = vs.iter().map(|v| v.uv.x).fold(f32::INFINITY, f32::min);
    let max_u = vs.iter().map(|v| v.uv.x).fold(f32::NEG_INFINITY, f32::max);
    let min_v = vs.iter().map(|v| v.uv.y).fold(f32::INFINITY, f32::min);
    let max_v = vs.iter().map(|v| v.uv.y).fold(f32::NEG_INFINITY, f32::max);
    for v in &vs {
        let expect_u = if (v.pos.x - min_x).abs() < 1e-3 { min_u } else { max_u };
        let expect_v = if (v.pos.y - min_y).abs() < 1e-3 { min_v } else { max_v };
        if (v.uv.x - expect_u).abs() > 1e-4 || (v.uv.y - expect_v).abs() > 1e-4 {
            return false;
        }
    }
    let px0 = min_x * ppp;
    let py0 = min_y * ppp;
    let px1 = max_x * ppp;
    let py1 = max_y * ppp;
    let pw = px1 - px0;
    let ph = py1 - py0;
    let tw = (max_u - min_u) * tex.w as f32;
    let th = (max_v - min_v) * tex.h as f32;
    if (pw - tw).abs() > 0.05 || (ph - th).abs() > 0.05 {
        return false;
    }
    if (px0 - px0.round()).abs() > 0.05 || (py0 - py0.round()).abs() > 0.05 {
        return false;
    }
    let x0 = (px0.round() as i32).max(clip.0);
    let y0 = (py0.round() as i32).max(clip.1);
    let x1 = (px1.round() as i32).min(clip.2);
    let y1 = (py1.round() as i32).min(clip.3);
    if x0 >= x1 || y0 >= y1 {
        return true;
    }
    let vc = color_to_bgra(color);
    if vc[3] == 0 {
        return true;
    }
    let u0_px = (min_u * tex.w as f32).round() as i32;
    let v0_px = (min_v * tex.h as f32).round() as i32;
    let base_x = px0.round() as i32;
    let base_y = py0.round() as i32;
    let white = vc == [255, 255, 255, 255];

    for y in y0..y1 {
        let ty = (v0_px + (y - base_y)).clamp(0, tex.h as i32 - 1) as usize;
        let trow = ty * tex.w;
        let crow = y as usize * c.w;
        for x in x0..x1 {
            let tx = (u0_px + (x - base_x)).clamp(0, tex.w as i32 - 1) as usize;
            let t = tex.px[trow + tx];
            if t[3] == 0 {
                continue;
            }
            let src = if white {
                t
            } else {
                [
                    div255(vc[0] as u32 * t[0] as u32),
                    div255(vc[1] as u32 * t[1] as u32),
                    div255(vc[2] as u32 * t[2] as u32),
                    div255(vc[3] as u32 * t[3] as u32),
                ]
            };
            blend_over(&mut c.px[crow + x as usize], src);
        }
    }
    true
}

// ---------------------------------------------------------------- general triangle rasteriser

#[inline]
fn edge(a: (f32, f32), b: (f32, f32), p: (f32, f32)) -> f32 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

#[inline]
fn top_left(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.1 == b.1 && b.0 < a.0) || b.1 < a.1
}

fn sample(t: &Tex, u: f32, v: f32) -> [f32; 4] {
    if t.w == 0 || t.h == 0 {
        return [0.0; 4];
    }
    let x = (u * t.w as f32 - 0.5).clamp(0.0, (t.w - 1) as f32);
    let y = (v * t.h as f32 - 0.5).clamp(0.0, (t.h - 1) as f32);
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(t.w - 1), (y0 + 1).min(t.h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let p = |xx: usize, yy: usize| t.px[yy * t.w + xx];
    let (a, b, c, d) = (p(x0, y0), p(x1, y0), p(x0, y1), p(x1, y1));
    let mut out = [0f32; 4];
    for k in 0..4 {
        let top = a[k] as f32 * (1.0 - fx) + b[k] as f32 * fx;
        let bot = c[k] as f32 * (1.0 - fx) + d[k] as f32 * fx;
        out[k] = top * (1.0 - fy) + bot * fy;
    }
    out
}

fn triangle(c: &mut CanvasMut<'_>, clip: (i32, i32, i32, i32), ppp: f32, v: [&egui::epaint::Vertex; 3], tex: Option<&Tex>) {
    let mut p = [
        (v[0].pos.x * ppp, v[0].pos.y * ppp),
        (v[1].pos.x * ppp, v[1].pos.y * ppp),
        (v[2].pos.x * ppp, v[2].pos.y * ppp),
    ];
    let mut vv = v;
    let mut area = edge(p[0], p[1], p[2]);
    if area.abs() < 1e-6 {
        return;
    }
    if area < 0.0 {
        p.swap(1, 2);
        vv.swap(1, 2);
        area = -area;
    }
    let x0 = (p[0].0.min(p[1].0).min(p[2].0).floor() as i32).max(clip.0);
    let x1 = (p[0].0.max(p[1].0).max(p[2].0).ceil() as i32).min(clip.2);
    let y0 = (p[0].1.min(p[1].1).min(p[2].1).floor() as i32).max(clip.1);
    let y1 = (p[0].1.max(p[1].1).max(p[2].1).ceil() as i32).min(clip.3);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let col = [color_to_bgra(vv[0].color), color_to_bgra(vv[1].color), color_to_bgra(vv[2].color)];
    let flat = col[0] == col[1] && col[1] == col[2];
    let uv_same = vv[0].uv == vv[1].uv && vv[1].uv == vv[2].uv;
    let const_tex = match (tex, uv_same) {
        (Some(t), true) => Some(sample(t, vv[0].uv.x, vv[0].uv.y)),
        (None, _) => Some([255.0; 4]),
        _ => None,
    };
    let tl = [top_left(p[1], p[2]), top_left(p[2], p[0]), top_left(p[0], p[1])];
    let inv = 1.0 / area;

    let dw0_dx = -(p[2].1 - p[1].1);
    let dw1_dx = -(p[0].1 - p[2].1);
    let dw2_dx = -(p[1].1 - p[0].1);
    let dw0_dy = p[2].0 - p[1].0;
    let dw1_dy = p[0].0 - p[2].0;
    let dw2_dy = p[1].0 - p[0].0;

    let start = (x0 as f32 + 0.5, y0 as f32 + 0.5);
    let mut row_w0 = edge(p[1], p[2], start);
    let mut row_w1 = edge(p[2], p[0], start);
    let mut row_w2 = edge(p[0], p[1], start);

    for y in y0..y1 {
        let mut w0 = row_w0;
        let mut w1 = row_w1;
        let mut w2 = row_w2;
        let row = y as usize * c.w;
        let mut entered = false;
        for x in x0..x1 {
            let inside = w0 >= 0.0
                && w1 >= 0.0
                && w2 >= 0.0
                && !((w0 == 0.0 && !tl[0]) || (w1 == 0.0 && !tl[1]) || (w2 == 0.0 && !tl[2]));
            if inside {
                entered = true;
                let (b0, b1, b2) = (w0 * inv, w1 * inv, w2 * inv);
                let vc: [f32; 4] = if flat {
                    [col[0][0] as f32, col[0][1] as f32, col[0][2] as f32, col[0][3] as f32]
                } else {
                    [
                        col[0][0] as f32 * b0 + col[1][0] as f32 * b1 + col[2][0] as f32 * b2,
                        col[0][1] as f32 * b0 + col[1][1] as f32 * b1 + col[2][1] as f32 * b2,
                        col[0][2] as f32 * b0 + col[1][2] as f32 * b1 + col[2][2] as f32 * b2,
                        col[0][3] as f32 * b0 + col[1][3] as f32 * b1 + col[2][3] as f32 * b2,
                    ]
                };
                let t = match const_tex {
                    Some(t) => t,
                    None => {
                        let u = vv[0].uv.x * b0 + vv[1].uv.x * b1 + vv[2].uv.x * b2;
                        let wv = vv[0].uv.y * b0 + vv[1].uv.y * b1 + vv[2].uv.y * b2;
                        sample(tex.unwrap(), u, wv)
                    }
                };
                let src = [
                    (vc[0] * t[0] / 255.0 + 0.5).min(255.0) as u8,
                    (vc[1] * t[1] / 255.0 + 0.5).min(255.0) as u8,
                    (vc[2] * t[2] / 255.0 + 0.5).min(255.0) as u8,
                    (vc[3] * t[3] / 255.0 + 0.5).min(255.0) as u8,
                ];
                blend_over(&mut c.px[row + x as usize], src);
            } else if entered {
                break;
            }
            w0 += dw0_dx;
            w1 += dw1_dx;
            w2 += dw2_dx;
        }
        row_w0 += dw0_dy;
        row_w1 += dw1_dy;
        row_w2 += dw2_dy;
    }
}
