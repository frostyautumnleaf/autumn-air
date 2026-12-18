//! The pictures: the agent's cursors (one SVG per state), the quill, and the companions, whose
//! animation (written as CSS in their SVG, which a renderer cannot run) is evaluated here every frame.
use resvg::tiny_skia::{self, Pixmap, Transform};
use resvg::usvg;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

thread_local! {
    static OPTIONS: usvg::Options<'static> = {
        let mut o = usvg::Options::default();
        o.fontdb_mut().load_system_fonts();
        o
    };
}

pub fn render_svg(svg: &str, w: u32, h: u32, extra: Transform) -> Option<Pixmap> {
    let tree = OPTIONS.with(|o| usvg::Tree::from_str(svg, o)).ok()?;
    let mut pm = Pixmap::new(w.max(1), h.max(1))?;
    let sz = tree.size();
    let fit = Transform::from_scale(w as f32 / sz.width(), h as f32 / sz.height());
    resvg::render(&tree, extra.pre_concat(fit), &mut pm.as_mut());
    Some(pm)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CursorState {
    Idle,
    Hover,
    Press,
    Drag,
    Think,
}
impl CursorState {
    fn word(self) -> &'static str {
        match self {
            CursorState::Idle => "idle",
            CursorState::Hover => "hover",
            CursorState::Press => "press",
            CursorState::Drag => "drag",
            CursorState::Think => "think",
        }
    }
}

macro_rules! cursor_svgs {
    ($($id:literal => $file:literal),*) => {
        fn cursor_svg(id: &str, st: CursorState) -> Option<&'static str> {
            match (id, st.word()) {
                $(
                  ($id, "idle") => Some(include_str!(concat!("../../../design/cursors/svg/static/", $file, "-idle.svg"))),
                  ($id, "hover") => Some(include_str!(concat!("../../../design/cursors/svg/static/", $file, "-hover.svg"))),
                  ($id, "press") => Some(include_str!(concat!("../../../design/cursors/svg/static/", $file, "-press.svg"))),
                  ($id, "drag") => Some(include_str!(concat!("../../../design/cursors/svg/static/", $file, "-drag.svg"))),
                  ($id, "think") => Some(include_str!(concat!("../../../design/cursors/svg/static/", $file, "-think.svg"))),
                )*
                _ => None,
            }
        }
    };
}
cursor_svgs!("leaflet" => "01-leaflet", "pumpkin" => "02-pumpkin");

const QUILL_SVG: &str = include_str!("../../../design/cursors/svg/quill.svg");

pub const CURSOR_IDS: &[&str] = &["leaflet", "pumpkin"];
pub const COMPANION_IDS: &[&str] = &["mistral", "drift"];

/// where the tip is inside the 64x64 art
pub fn hotspot(id: &str) -> (f32, f32) {
    match id {
        "quill" => (4.0, 62.0),
        _ => (16.0, 16.0),
    }
}

pub fn accent(id: &str) -> [u8; 3] {
    let _ = id;
    [232, 137, 43]
}

/// cursor pictures, rendered once per size
#[derive(Default)]
pub struct CursorArt {
    cache: RefCell<HashMap<(String, Option<CursorState>, u32), Option<Rc<Pixmap>>>>,
}

impl CursorArt {
    /// the picture of cursor `id` (or the quill when `st` is None) at `px` pixels square
    pub fn get(&self, id: &str, st: Option<CursorState>, px: u32) -> Option<Rc<Pixmap>> {
        let key = (id.to_string(), st, px);
        if let Some(v) = self.cache.borrow().get(&key) {
            return v.clone();
        }
        let svg = match st {
            None => Some(QUILL_SVG),
            Some(s) => cursor_svg(id, s).or_else(|| cursor_svg("leaflet", s)),
        };
        let pm = svg.and_then(|s| render_svg(s, px, px, Transform::identity())).map(Rc::new);
        self.cache.borrow_mut().insert(key, pm.clone());
        pm
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mood {
    Idle,
    Listening,
    Thinking,
    Speaking,
}

const MISTRAL: &str = include_str!("../../../design/companions/svg/02-mistral.svg");
const DRIFT: &str = include_str!("../../../design/companions/svg/01-drift.svg");

fn strip_style(svg: &str) -> String {
    match (svg.find("<style>"), svg.find("</style>")) {
        (Some(a), Some(b)) => format!("{}{}", &svg[..a], &svg[b + "</style>".len()..]),
        _ => svg.to_string(),
    }
}

fn about(cx: f32, cy: f32, sx: f32, sy: f32) -> String {
    format!("translate({cx:.2} {cy:.2}) scale({sx:.4} {sy:.4}) translate({:.2} {:.2})", -cx, -cy)
}

/// A companion that animates: its phases are kept so a change of mood speeds things up or slows them
/// down without a jump.
pub struct CompanionAnim {
    pub id: String,
    base: String,
    t: f32,
    orbit: f32,
    blobs: f32,
    listen: f32,
    mood: Mood,
    speak: f32,
}

impl CompanionAnim {
    pub fn new(id: &str) -> CompanionAnim {
        let raw = if id == "drift" { DRIFT } else { MISTRAL };
        CompanionAnim { id: if id == "drift" { "drift".into() } else { "mistral".into() }, base: strip_style(raw), t: 0.0, orbit: 0.0, blobs: 0.0, listen: 0.0, mood: Mood::Idle, speak: 0.0 }
    }

    pub fn set_mood(&mut self, m: Mood) {
        self.mood = m;
    }

    pub fn advance(&mut self, dt: f32) {
        self.t += dt;
        let (orbit_period, blob_period) = match self.mood {
            Mood::Thinking => (2.4, 2.6),
            _ => (36.0, 11.0),
        };
        self.orbit = (self.orbit + 360.0 * dt / orbit_period) % 360.0;
        self.blobs = (self.blobs + 360.0 * dt / blob_period) % 360.0;
        let target = if self.mood == Mood::Listening { 1.0 } else { 0.0 };
        self.listen += (target - self.listen) * (1.0 - (-dt * 6.0).exp());
        self.speak += dt;
    }

    pub fn render(&self, px: u32) -> Option<Pixmap> {
        if self.id == "drift" {
            return self.render_drift(px);
        }
        let t = self.t;
        let wave = |period: f32, phase: f32| 0.5 - 0.5 * ((t + phase) * std::f32::consts::TAU / period).cos();
        let fl = -7.0 * wave(6.0, 0.0);
        let sh = wave(6.0, 0.0);
        let hl_period = match self.mood {
            Mood::Listening => 1.9,
            Mood::Speaking => 0.9,
            _ => 4.2,
        };
        let hl = wave(hl_period, 0.0);
        let core = wave(3.6, 0.0);
        let rp = |delay: f32| -> (f32, f32) {
            if self.listen < 0.05 {
                return (1.0, 0.0);
            }
            let u = (((t - delay) % 1.9) + 1.9) % 1.9 / 1.9;
            (1.0 + 0.55 * u, 0.7 * (1.0 - u) * self.listen)
        };
        let orb = match self.mood {
            Mood::Speaking => 1.0 + 0.09 * (0.5 - 0.5 * (self.speak * std::f32::consts::TAU / 0.5).cos()),
            _ => 1.0 + 0.07 * self.listen,
        };
        let lk = format!("rotate({:.2} 120 120) translate({:.2} 0)", -5.0 * self.listen, -2.0 * self.listen);
        let mut s = self.base.clone();
        let mut sub = |from: &str, to: String| {
            s = s.replacen(from, &to, 1);
        };
        sub("<ellipse class=\"sh\"", format!("<ellipse transform=\"{}\" opacity=\"{:.3}\"", about(120.0, 228.0, 1.0 - 0.2 * sh, 1.0 - 0.2 * sh), 0.95 - 0.35 * sh));
        sub("<g class=\"fl\">", format!("<g transform=\"translate(0 {fl:.2})\">"));
        sub("<g class=\"lk\">", format!("<g transform=\"{lk}\">"));
        sub("<circle class=\"hl\"", format!("<circle transform=\"{}\" opacity=\"{:.3}\"", about(120.0, 112.0, 1.0 + 0.07 * hl, 1.0 + 0.07 * hl), 0.7 + 0.3 * hl));
        let (r1, o1) = rp(0.0);
        let (r2, o2) = rp(0.95);
        sub("<circle class=\"rp\"", format!("<circle transform=\"{}\" opacity=\"{o1:.3}\"", about(120.0, 112.0, r1, r1)));
        sub("<circle class=\"rp rp2\"", format!("<circle transform=\"{}\" opacity=\"{o2:.3}\"", about(120.0, 112.0, r2, r2)));
        sub("<g class=\"or\">", format!("<g transform=\"rotate({:.2} 120 112)\">", self.orbit));
        sub("<g class=\"orb\">", format!("<g transform=\"{}\">", about(120.0, 112.0, orb, orb)));
        sub("class=\"b b1\"", format!("transform=\"rotate({:.2} 120 112)\"", self.blobs));
        sub("class=\"b b2\"", format!("transform=\"rotate({:.2} 120 112)\"", -self.blobs / 1.3));
        sub("class=\"b b3\"", format!("transform=\"rotate({:.2} 120 112)\"", self.blobs / 1.7));
        sub("<circle class=\"core\"", format!("<circle transform=\"{}\" opacity=\"{:.3}\"", about(112.0, 104.0, 1.0 + 0.07 * core, 1.0 + 0.07 * core), 0.7 + 0.3 * core));
        render_svg(&s, px, px, Transform::identity())
    }

    fn render_drift(&self, px: u32) -> Option<Pixmap> {
        let k = px as f32 / 240.0;
        let bob = 7.0 * (self.t * 1.7).sin() * k;
        let tilt = 2.5 * (self.t * 0.9).sin();
        let tf = Transform::from_rotate_at(tilt, px as f32 / 2.0, px as f32 / 2.0).post_translate(0.0, bob);
        render_svg(&self.base, px, px, tf)
    }
}

pub use tiny_skia::Pixmap as Px;
