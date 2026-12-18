//! SVG -> premultiplied pixels, shared by every platform's overlay.
use resvg::{tiny_skia, usvg};

pub struct Sprite {
    tree: usvg::Tree,
}

impl Sprite {
    pub fn from_svg(svg: &str) -> Result<Self, String> {
        let mut opt = usvg::Options::default();
        opt.fontdb_mut().load_system_fonts();
        let tree = usvg::Tree::from_str(svg, &opt).map_err(|e| format!("svg: {e}"))?;
        Ok(Self { tree })
    }

    /// Render fitted into `w`x`h`, with an extra transform applied after fitting
    /// (used for bobbing, squash and press scale without re-authoring the art).
    pub fn render(&self, w: u32, h: u32, extra: tiny_skia::Transform) -> tiny_skia::Pixmap {
        let mut pix = tiny_skia::Pixmap::new(w, h).expect("non-zero size");
        let sz = self.tree.size();
        let fit = tiny_skia::Transform::from_scale(w as f32 / sz.width(), h as f32 / sz.height());
        resvg::render(&self.tree, extra.pre_concat(fit), &mut pix.as_mut());
        pix
    }
}

/// tiny-skia gives premultiplied RGBA; wl_shm ARGB8888 on little-endian is premultiplied BGRA.
pub fn copy_to_argb8888(src: &tiny_skia::Pixmap, dst: &mut [u8]) {
    for (s, d) in src.data().chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
}

pub use resvg::tiny_skia as skia;

/// Size of the cursor panel and where the 64x64 art sits inside it. The margin around the art
/// leaves room for the click ripple.
pub const PANEL: u32 = 144;
pub const SPRITE: u32 = 64;
pub const SPRITE_OFF: u32 = 40;

/// One frame of the agent cursor: the art (pressed = slightly smaller, scaled about the tip so
/// the tip stays on the target) plus the click ripple. Same on every platform.
pub fn cursor_frame(art: &Sprite, pressed: bool, ripple: Option<f32>, hotspot: (f32, f32), accent: (u8, u8, u8)) -> skia::Pixmap {
    let (hx, hy) = hotspot;
    let s = if pressed { 0.86 } else { 1.0 };
    let tf = skia::Transform::from_translate(-hx, -hy).post_scale(s, s).post_translate(hx, hy);
    let sprite_px = art.render(SPRITE, SPRITE, tf);
    let mut canvas = skia::Pixmap::new(PANEL, PANEL).unwrap();
    canvas.draw_pixmap(SPRITE_OFF as i32, SPRITE_OFF as i32, sprite_px.as_ref(), &skia::PixmapPaint::default(), skia::Transform::identity(), None);
    if let Some(r) = ripple {
        let (cx, cy) = (SPRITE_OFF as f32 + hx, SPRITE_OFF as f32 + hy);
        let mut pb = skia::PathBuilder::new();
        pb.push_circle(cx, cy, 6.0 + 34.0 * r);
        if let Some(path) = pb.finish() {
            let mut paint = skia::Paint::default();
            paint.set_color_rgba8(accent.0, accent.1, accent.2, ((1.0 - r) * 200.0) as u8);
            paint.anti_alias = true;
            let stroke = skia::Stroke { width: 3.0 * (1.0 - r) + 1.0, ..Default::default() };
            canvas.stroke_path(&path, &paint, &stroke, skia::Transform::identity(), None);
        }
    }
    canvas
}
