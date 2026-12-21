//! A small CPU renderer for egui: fills egui's triangle meshes into an RGBA
//! buffer (premultiplied alpha). No GPU, no graphics driver in the process.

use egui::epaint::{ClippedPrimitive, ImageDelta, Primitive, TextureId};
use egui::{Color32, ImageData, TexturesDelta};
use std::collections::HashMap;

struct Tex {
    w: usize,
    h: usize,
    px: Vec<[u8; 4]>, // premultiplied RGBA
}

#[derive(Default)]
pub struct Raster {
    textures: HashMap<TextureId, Tex>,
}

/// Premultiplied RGBA pixels of one window.
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[u8; 4]>,
}

impl Canvas {
    pub fn new(w: usize, h: usize, fill: [u8; 4]) -> Canvas {
        Canvas { w, h, px: vec![fill; w * h] }
    }
}

impl Raster {
    pub fn update(&mut self, delta: &TexturesDelta) {
        for (id, deltas) in &delta.set {
            for d in deltas {
                self.set(*id, d);
            }
        }
        for id in &delta.free {
            self.textures.remove(id);
        }
    }

    fn set(&mut self, id: TextureId, d: &ImageDelta) {
        let ImageData::Color(img) = &d.image;
        let [w, h] = img.resolution();
        let src: Vec<[u8; 4]> = img.pixels().iter().map(|c: &Color32| c.to_array()).collect();
        match d.pos {
            None => {
                self.textures.insert(id, Tex { w, h, px: src });
            }
            Some([x0, y0]) => {
                let Some(t) = self.textures.get_mut(&id) else { return };
                for y in 0..h {
                    for x in 0..w {
                        if x0 + x < t.w && y0 + y < t.h {
                            t.px[(y0 + y) * t.w + x0 + x] = src[y * w + x];
                        }
                    }
                }
            }
        }
    }

    pub fn paint(&self, prims: &[ClippedPrimitive], ppp: f32, c: &mut Canvas) {
        for p in prims {
            let clip = (
                ((p.clip_rect.min.x * ppp).round().max(0.0)) as i32,
                ((p.clip_rect.min.y * ppp).round().max(0.0)) as i32,
                ((p.clip_rect.max.x * ppp).round().min(c.w as f32)) as i32,
                ((p.clip_rect.max.y * ppp).round().min(c.h as f32)) as i32,
            );
            if clip.0 >= clip.2 || clip.1 >= clip.3 {
                continue;
            }
            match &p.primitive {
                Primitive::Mesh(mesh) => {
                    let tex = self.textures.get(&mesh.texture_id);
                    for tri in mesh.indices.chunks_exact(3) {
                        let v = [&mesh.vertices[tri[0] as usize], &mesh.vertices[tri[1] as usize], &mesh.vertices[tri[2] as usize]];
                        triangle(c, clip, ppp, v, tex);
                    }
                }
                Primitive::Clear(r) => {
                    let (x0, y0) = (((r.min.x * ppp) as i32).max(clip.0), ((r.min.y * ppp) as i32).max(clip.1));
                    let (x1, y1) = (((r.max.x * ppp) as i32).min(clip.2), ((r.max.y * ppp) as i32).min(clip.3));
                    for y in y0..y1 {
                        for x in x0..x1 {
                            c.px[y as usize * c.w + x as usize] = [0; 4];
                        }
                    }
                }
                Primitive::Callback(_) => {}
            }
        }
    }
}

#[inline]
fn edge(a: (f32, f32), b: (f32, f32), p: (f32, f32)) -> f32 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

/// Top-left fill rule, so pixels on an edge shared by two triangles are drawn once.
#[inline]
fn top_left(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.1 == b.1 && b.0 < a.0) || b.1 < a.1
}

fn sample(t: &Tex, u: f32, v: f32) -> [f32; 4] {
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

fn triangle(c: &mut Canvas, clip: (i32, i32, i32, i32), ppp: f32, v: [&egui::epaint::Vertex; 3], tex: Option<&Tex>) {
    let mut p = [(v[0].pos.x * ppp, v[0].pos.y * ppp), (v[1].pos.x * ppp, v[1].pos.y * ppp), (v[2].pos.x * ppp, v[2].pos.y * ppp)];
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
    let col = [vv[0].color.to_array(), vv[1].color.to_array(), vv[2].color.to_array()];
    let flat = col[0] == col[1] && col[1] == col[2];
    let uv_same = vv[0].uv == vv[1].uv && vv[1].uv == vv[2].uv;
    // a solid shape samples one texel; look it up once
    let const_tex = match (tex, uv_same) {
        (Some(t), true) => Some(sample(t, vv[0].uv.x, vv[0].uv.y)),
        (None, _) => Some([255.0; 4]),
        _ => None,
    };
    let tl = [top_left(p[1], p[2]), top_left(p[2], p[0]), top_left(p[0], p[1])];
    let inv = 1.0 / area;
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row = y as usize * c.w;
        for x in x0..x1 {
            let q = (x as f32 + 0.5, py);
            let w0 = edge(p[1], p[2], q);
            let w1 = edge(p[2], p[0], q);
            let w2 = edge(p[0], p[1], q);
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }
            if (w0 == 0.0 && !tl[0]) || (w1 == 0.0 && !tl[1]) || (w2 == 0.0 && !tl[2]) {
                continue;
            }
            let (b0, b1, b2) = (w0 * inv, w1 * inv, w2 * inv);
            let vc: [f32; 4] = if flat {
                [col[0][0] as f32, col[0][1] as f32, col[0][2] as f32, col[0][3] as f32]
            } else {
                let mut o = [0f32; 4];
                for k in 0..4 {
                    o[k] = col[0][k] as f32 * b0 + col[1][k] as f32 * b1 + col[2][k] as f32 * b2;
                }
                o
            };
            let t = match const_tex {
                Some(t) => t,
                None => {
                    let u = vv[0].uv.x * b0 + vv[1].uv.x * b1 + vv[2].uv.x * b2;
                    let w = vv[0].uv.y * b0 + vv[1].uv.y * b1 + vv[2].uv.y * b2;
                    sample(tex.unwrap(), u, w)
                }
            };
            let sa = vc[3] * t[3] / 255.0;
            if sa <= 0.0 {
                continue;
            }
            let d = &mut c.px[row + x as usize];
            let keep = 1.0 - sa / 255.0;
            for k in 0..3 {
                let s = vc[k] * t[k] / 255.0;
                d[k] = (s + d[k] as f32 * keep).min(255.0) as u8;
            }
            d[3] = (sa + d[3] as f32 * keep).min(255.0) as u8;
        }
    }
}
