//! The stage layer: everything the agent puts on the desktop, drawn into the regions that changed.
//!
//! `damage` compares what is on stage now with what was drawn last time and returns the rectangles
//! that need new pixels; `render` draws one such rectangle. Coordinates are logical pixels of the
//! agent's monitor; `scale` turns them into the pixels of the buffer.
use crate::art::{CursorArt, CursorState, accent, hotspot};
use crate::font::{BOX_PAD, Fonts};
use air_core::director::{CursorMode, Director, TRAIL_SECONDS};
use air_core::world::{P, Stroke, TextBox, World, bounds};
use resvg::tiny_skia::{self as sk, Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect, Transform};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl IRect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> IRect {
        IRect { x, y, w, h }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn union(&self, o: &IRect) -> IRect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        IRect { x, y, w: self.right().max(o.right()) - x, h: self.bottom().max(o.bottom()) - y }
    }
    pub fn intersect(&self, o: &IRect) -> Option<IRect> {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = (self.right().min(o.right()), self.bottom().min(o.bottom()));
        (r > x && b > y).then_some(IRect { x, y, w: r - x, h: b - y })
    }
    pub fn expand(&self, n: i32) -> IRect {
        IRect { x: self.x - n, y: self.y - n, w: self.w + 2 * n, h: self.h + 2 * n }
    }
    pub fn area(&self) -> i64 {
        self.w as i64 * self.h as i64
    }
}

/// merge overlapping or nearly overlapping rectangles
pub fn merge_rects(mut v: Vec<IRect>) -> Vec<IRect> {
    let mut changed = true;
    while changed {
        changed = false;
        'outer: for i in 0..v.len() {
            for j in i + 1..v.len() {
                let u = v[i].union(&v[j]);
                if v[i].expand(24).intersect(&v[j]).is_some() || u.area() <= (v[i].area() + v[j].area()) * 3 / 2 {
                    v[i] = u;
                    v.remove(j);
                    changed = true;
                    break 'outer;
                }
            }
        }
    }
    v
}

fn paint(c: [u8; 4]) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c[0], c[1], c[2], c[3]);
    p.anti_alias = true;
    p
}


pub fn rrect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<sk::Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}

pub const CURSOR_PX: f32 = 72.0;

#[derive(Default)]
struct Snapshot {
    items: HashMap<String, (u64, IRect)>,
}

pub struct Stage {
    pub fonts: Rc<Fonts>,
    art: CursorArt,
    pub cursor_id: String,
    /// draw a background and an outline behind the agent's text boxes
    pub text_frame: bool,
    /// the blue colours: the agent's cursor, its trail and its ripples have red and blue swapped
    pub blue: bool,
    last: Snapshot,
    pub size: (f32, f32),
    /// the next `damage` reports the whole screen
    all: bool,
}

fn hash<T: Hash>(v: T) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

fn q(v: f32) -> i64 {
    (v * 8.0).round() as i64
}

impl Stage {
    pub fn new(fonts: Rc<Fonts>, cursor_id: &str, size: (f32, f32)) -> Stage {
        Stage { fonts, art: CursorArt::default(), cursor_id: cursor_id.to_string(), text_frame: false, blue: false, last: Snapshot::default(), size, all: false }
    }

    fn text_layout(&self, t: &TextBox, unit: f32) -> (Vec<(usize, String)>, f32, f32) {
        let px = t.size * unit;
        let bold = t.thickness >= 2;
        let max_w = t.wrap / 1000.0 * self.size.0;
        let lines = self.fonts.wrap(&t.text, px, bold, max_w);
        (lines, px, self.fonts.line_height(px))
    }

    /// (width, height) of the part of the box that is shown
    fn text_extent(&self, t: &TextBox, unit: f32) -> (f32, f32) {
        let (lines, px, lh) = self.text_layout(t, unit);
        let bold = t.thickness >= 2;
        let mut w: f32 = 0.0;
        let mut rows = 0;
        for (start, l) in &lines {
            if *start > t.shown && rows > 0 {
                break;
            }
            let n = t.shown.saturating_sub(*start).min(l.chars().count());
            let head: String = l.chars().take(n).collect();
            w = w.max(self.fonts.measure(&head, px, bold));
            rows += 1;
        }
        let pad = BOX_PAD * unit;
        (w + 2.0 * pad, rows as f32 * lh + 2.0 * pad)
    }

    fn cursor_bounds(&self, d: &Director, unit: f32) -> IRect {
        let c = &d.cursor;
        let hs = hotspot(if c.mode == CursorMode::Quill { "quill" } else { &self.cursor_id });
        let k = CURSOR_PX / 64.0;
        let mut b = IRect::new((c.pos.0 - hs.0 * k) as i32 - 4, (c.pos.1 - hs.1 * k) as i32 - 4, CURSOR_PX as i32 + 8, CURSOR_PX as i32 + 8);
        if !c.ripples.is_empty() {
            b = b.union(&IRect::new(c.pos.0 as i32 - 56, c.pos.1 as i32 - 56, 112, 112));
        }
        if let Some(bb) = bounds(&c.trail.iter().map(|(p, _)| *p).collect::<Vec<_>>()) {
            b = b.union(&IRect::new(bb.0 as i32 - 12, bb.1 as i32 - 12, (bb.2 - bb.0) as i32 + 24, (bb.3 - bb.1) as i32 + 24));
        }
        let _ = unit;
        b
    }

    fn drawing_bounds(&self, d: &air_core::world::Drawing, geo_size: P) -> IRect {
        let mut all: Vec<P> = vec![];
        let mut th: f32 = 4.0;
        for s in &d.strokes {
            th = th.max(s.thickness);
            all.extend(s.pts.iter().map(|p| ((p.0 + d.offset.0) / 1000.0 * geo_size.0, (p.1 + d.offset.1) / 1000.0 * geo_size.1)));
        }
        match bounds(&all) {
            Some(b) => IRect::new(b.0 as i32, b.1 as i32, (b.2 - b.0) as i32 + 1, (b.3 - b.1) as i32 + 1).expand((th * 1.3) as i32 + 6),
            None => IRect::new(0, 0, 0, 0),
        }
    }

    /// the rectangles (logical pixels) whose pixels differ from what was last drawn
    pub fn damage(&mut self, d: &Director, world: &World) -> Vec<IRect> {
        let geo = d.geo;
        let unit = geo.scale();
        let mut now: HashMap<String, (u64, IRect)> = HashMap::new();
        let c = &d.cursor;
        if c.visible {
            let sig = hash((q(c.pos.0), q(c.pos.1), c.mode as u8, c.pressed, c.thinking, c.writing, c.ripples.len(), c.ripples.iter().map(|r| (r.age * 60.0) as i64).sum::<i64>(), c.trail.len(), c.trail.front().map(|(p, t)| (q(p.0), (t * 100.0) as i64))));
            now.insert("cursor".into(), (sig, self.cursor_bounds(d, unit)));
        }
        if let Some(s) = &d.shot {
            let b = IRect::new(s.a.0.min(s.b.0) as i32, s.a.1.min(s.b.1) as i32, (s.a.0 - s.b.0).abs() as i32 + 1, (s.a.1 - s.b.1).abs() as i32 + 1).expand(8);
            now.insert("shot".into(), (hash((q(s.a.0), q(s.a.1), q(s.b.0), q(s.b.1), (s.flash * 50.0) as i64)), b));
        }
        for (n, dr) in &world.drawings {
            now.insert(format!("d:{n}"), (hash((dr.rev, q(dr.offset.0))), self.drawing_bounds(dr, geo.size)));
        }
        for (n, t) in &world.texts {
            let (w, h) = self.text_extent(t, unit);
            let o = geo.px(t.pos);
            now.insert(format!("t:{n}"), (hash((t.rev, t.shown, q(t.pos.0), q(t.pos.1))), IRect::new(o.0 as i32 - 6, o.1 as i32 - 6, w as i32 + 14, h as i32 + 14)));
        }
        let mut out = vec![];
        for (k, (sig, b)) in &now {
            match self.last.items.get(k) {
                Some((s0, b0)) if s0 == sig && b0 == b => {}
                Some((_, b0)) => {
                    out.push(*b0);
                    out.push(*b);
                }
                None => out.push(*b),
            }
        }
        for (k, (_, b0)) in &self.last.items {
            if !now.contains_key(k) {
                out.push(*b0);
            }
        }
        self.last.items = now;
        let screen = IRect::new(0, 0, geo.size.0 as i32, geo.size.1 as i32);
        if std::mem::take(&mut self.all) {
            return vec![screen];
        }
        merge_rects(out.into_iter().filter_map(|r| r.intersect(&screen)).collect())
    }

    /// force the next `damage` to report everything again
    pub fn forget(&mut self) {
        self.last.items.clear();
    }

    /// repaint the whole stage next time (what was drawn before may be gone from the model but not from the screen)
    pub fn invalidate(&mut self) {
        self.all = true;
    }

    /// Draw the stage into `out`, which holds `rect` (logical pixels) at `scale`.
    pub fn render(&self, d: &Director, world: &World, rect: IRect, scale: f32, out: &mut Pixmap) {
        out.fill(Color::TRANSPARENT);
        let tf = Transform::from_scale(scale, scale).post_translate(-(rect.x as f32) * scale, -(rect.y as f32) * scale);
        let geo = d.geo;
        let unit = geo.scale();
        let hit = |b: IRect| b.intersect(&rect).is_some();
        for dr in world.drawings.values() {
            if hit(self.drawing_bounds(dr, geo.size)) {
                self.draw_drawing(out, dr, geo.size, unit, tf);
            }
        }
        for t in world.texts.values() {
            let (w, h) = self.text_extent(t, unit);
            let o = geo.px(t.pos);
            if hit(IRect::new(o.0 as i32 - 6, o.1 as i32 - 6, w as i32 + 14, h as i32 + 14)) {
                self.draw_text(out, t, o, unit, scale, rect, tf);
            }
        }
        if let Some(s) = &d.shot {
            self.draw_shot(out, s, tf);
        }
        if d.cursor.visible && hit(self.cursor_bounds(d, unit)) {
            self.draw_cursor(out, d, scale, tf);
        }
    }

    fn draw_drawing(&self, out: &mut Pixmap, dr: &air_core::world::Drawing, size: P, unit: f32, tf: Transform) {
        for s in &dr.strokes {
            let pts: Vec<P> = s.pts.iter().map(|p| ((p.0 + dr.offset.0) / 1000.0 * size.0, (p.1 + dr.offset.1) / 1000.0 * size.1)).collect();
            self.draw_stroke(out, s, &pts, unit, tf);
        }
    }

    fn draw_stroke(&self, out: &mut Pixmap, s: &Stroke, pts: &[P], unit: f32, tf: Transform) {
        if pts.is_empty() {
            return;
        }
        let mut path_pts: Vec<P> = pts.to_vec();
        if s.closed && s.shown >= 1.0 {
            path_pts.push(pts[0]);
        }
        // only the part the pen has reached
        let total: f32 = path_pts.windows(2).map(|w| ((w[0].0 - w[1].0).powi(2) + (w[0].1 - w[1].1).powi(2)).sqrt()).sum();
        let mut limit = total * s.shown.clamp(0.0, 1.0);
        let mut pb = PathBuilder::new();
        pb.move_to(path_pts[0].0, path_pts[0].1);
        if path_pts.len() == 1 || total <= 0.0 {
            pb.line_to(path_pts[0].0 + 0.01, path_pts[0].1);
        }
        for w in path_pts.windows(2) {
            let l = ((w[0].0 - w[1].0).powi(2) + (w[0].1 - w[1].1).powi(2)).sqrt();
            if limit <= 0.0 {
                break;
            }
            if l <= limit {
                pb.line_to(w[1].0, w[1].1);
                limit -= l;
            } else {
                let u = limit / l;
                pb.line_to(w[0].0 + (w[1].0 - w[0].0) * u, w[0].1 + (w[1].1 - w[0].1) * u);
                limit = 0.0;
            }
        }
        let Some(path) = pb.finish() else { return };
        if let (Some(f), true) = (s.fill, s.closed && s.shown >= 1.0) {
            out.fill_path(&path, &paint(f.0), FillRule::Winding, tf, None);
        }
        let w = (s.thickness * unit).max(1.0);
        let stroke = sk::Stroke { width: w, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
        out.stroke_path(&path, &paint([20, 12, 8, 70]), &stroke, tf.pre_translate(1.4, 1.8), None);
        out.stroke_path(&path, &paint(s.color.0), &stroke, tf, None);
    }

    fn draw_text(&self, out: &mut Pixmap, t: &TextBox, origin: P, unit: f32, scale: f32, rect: IRect, tf: Transform) {
        let (lines, px, lh) = self.text_layout(t, unit);
        let (w, h) = self.text_extent(t, unit);
        let pad = BOX_PAD * unit;
        if self.text_frame {
            if let Some(p) = rrect_path(origin.0, origin.1, w, h, 10.0 * unit) {
                out.fill_path(&p, &paint([34, 20, 13, 222]), FillRule::Winding, tf, None);
                out.stroke_path(&p, &paint([242, 163, 58, 200]), &sk::Stroke { width: 1.6, ..Default::default() }, tf, None);
            }
        }
        // glyphs are drawn at buffer pixels: the pixmap holds `rect` scaled
        let to_px = |v: P| ((v.0 - rect.x as f32) * scale, (v.1 - rect.y as f32) * scale);
        for (i, (start, l)) in lines.iter().enumerate() {
            if *start > t.shown && i > 0 {
                break;
            }
            let n = t.shown.saturating_sub(*start).min(l.chars().count());
            let head: String = l.chars().take(n).collect();
            let (x, y) = to_px((origin.0 + pad, origin.1 + pad + i as f32 * lh + px * 0.82));
            if !self.text_frame {
                // no box behind the letters: a soft dark shadow keeps them readable on any picture
                for (dx, dy, a) in [(0.0, 0.0, 70u8), (1.4, 1.8, 150), (-0.8, 1.2, 70), (0.8, -0.6, 50)] {
                    self.fonts.draw(out, x + dx * scale, y + dy * scale, &head, px * scale, [14, 9, 6, a], t.thickness);
                }
            }
            self.fonts.draw(out, x, y, &head, px * scale, t.color.0, t.thickness);
        }
    }

    fn draw_shot(&self, out: &mut Pixmap, s: &air_core::director::ShotView, tf: Transform) {
        let (x0, y0) = (s.a.0.min(s.b.0), s.a.1.min(s.b.1));
        let (w, h) = ((s.a.0 - s.b.0).abs().max(1.0), (s.a.1 - s.b.1).abs().max(1.0));
        let Some(r) = Rect::from_xywh(x0, y0, w, h) else { return };
        let path = PathBuilder::from_rect(r);
        out.fill_path(&path, &paint([242, 163, 58, 46]), FillRule::Winding, tf, None);
        out.stroke_path(&path, &paint([242, 163, 58, 235]), &sk::Stroke { width: 2.0, dash: sk::StrokeDash::new(vec![9.0, 6.0], 0.0), ..Default::default() }, tf, None);
        if s.flash > 0.0 {
            out.fill_path(&path, &paint([255, 244, 218, (s.flash * 140.0) as u8]), FillRule::Winding, tf, None);
        }
    }

    fn draw_cursor(&self, out: &mut Pixmap, d: &Director, scale: f32, tf: Transform) {
        let c = &d.cursor;
        let swap = |c: [u8; 3]| if self.blue { [c[2], c[1], c[0]] } else { c };
        let acc = swap(accent(&self.cursor_id));
        let fade = swap([161, 50, 36]);
        // the trail: a ribbon that thins and fades with age
        let n = c.trail.len();
        if n >= 2 {
            let pts: Vec<(P, f32)> = c.trail.iter().cloned().collect();
            for w in pts.windows(2) {
                let age = (c.clock - w[1].1) / TRAIL_SECONDS;
                if age >= 1.0 {
                    continue;
                }
                let life = (1.0 - age).clamp(0.0, 1.0);
                let width = 1.5 + 8.5 * life * life;
                let mut pb = PathBuilder::new();
                pb.move_to(w[0].0 .0, w[0].0 .1);
                pb.line_to(w[1].0 .0, w[1].0 .1);
                if let Some(p) = pb.finish() {
                    let col = [(acc[0] as f32 * life + fade[0] as f32 * (1.0 - life)) as u8, (acc[1] as f32 * life + fade[1] as f32 * (1.0 - life)) as u8, (acc[2] as f32 * life + fade[2] as f32 * (1.0 - life)) as u8, (life * life * 200.0) as u8];
                    out.stroke_path(&p, &paint(col), &sk::Stroke { width, line_cap: LineCap::Round, ..Default::default() }, tf, None);
                }
            }
        }
        for r in &c.ripples {
            let u = (r.age / 0.7).clamp(0.0, 1.0);
            let mut pb = PathBuilder::new();
            pb.push_circle(r.pos.0, r.pos.1, 6.0 + 34.0 * u);
            if let Some(p) = pb.finish() {
                let col = if r.right { [193, 63, 42] } else { acc };
                out.stroke_path(&p, &paint([col[0], col[1], col[2], ((1.0 - u) * 210.0) as u8]), &sk::Stroke { width: 3.2 * (1.0 - u) + 1.0, ..Default::default() }, tf, None);
            }
        }
        let (id, state) = match c.mode {
            CursorMode::Quill => ("quill", None),
            CursorMode::Pointer => {
                let st = if c.pressed {
                    if c.vel.0.abs() + c.vel.1.abs() > 0.5 { CursorState::Drag } else { CursorState::Press }
                } else if c.thinking {
                    CursorState::Think
                } else {
                    CursorState::Idle
                };
                (self.cursor_id.as_str(), Some(st))
            }
        };
        let k = CURSOR_PX / 64.0;
        let px = (CURSOR_PX * scale).round().max(8.0) as u32;
        if let Some(pm) = self.art.get(id, state, px) {
            let hs = hotspot(id);
            let (tx, ty) = (tf.tx + (c.pos.0 - hs.0 * k) * scale, tf.ty + (c.pos.1 - hs.1 * k) * scale);
            let blue_pm;
            let pm = if self.blue {
                let mut m = Pixmap::clone(&pm);
                for px in m.data_mut().chunks_exact_mut(4) {
                    px.swap(0, 2);
                }
                blue_pm = m;
                &blue_pm
            } else {
                &*pm
            };
            out.draw_pixmap(tx.round() as i32, ty.round() as i32, Pixmap::as_ref(pm), &sk::PixmapPaint::default(), Transform::identity(), None);
        }
    }
}
