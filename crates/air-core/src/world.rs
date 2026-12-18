//! What the agent has put on the screen: named drawings (made of strokes) and named text boxes.
//! Coordinates are 0..1000 on both axes of the monitor the agent works on, x to the right, y down.
//! The stage draws this; the agent is told a summary of it every step.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write;

pub type P = (f32, f32);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rgba(pub [u8; 4]);

impl Rgba {
    pub const AMBER: Rgba = Rgba([0xF2, 0xA3, 0x3A, 255]);
    pub const PARCHMENT: Rgba = Rgba([0xFF, 0xF1, 0xD6, 255]);
    pub fn parse(s: &str) -> Option<Rgba> {
        let s = s.trim().to_lowercase();
        let named: &[(&str, [u8; 3])] = &[
            ("red", [0xE0, 0x3A, 0x2F]), ("orange", [0xEE, 0x8A, 0x2F]), ("amber", [0xF2, 0xA3, 0x3A]), ("yellow", [0xF7, 0xC9, 0x48]),
            ("gold", [0xE8, 0xB4, 0x2C]), ("green", [0x4F, 0xA3, 0x4C]), ("blue", [0x3A, 0x7B, 0xD5]), ("purple", [0x8E, 0x5B, 0xC9]),
            ("pink", [0xE8, 0x7F, 0xA8]), ("white", [0xFF, 0xFF, 0xFF]), ("black", [0x14, 0x10, 0x0E]), ("brown", [0x8B, 0x5A, 0x2B]),
            ("rust", [0xB7, 0x41, 0x0E]), ("crimson", [0xA1, 0x32, 0x24]), ("cream", [0xFF, 0xF1, 0xD6]), ("gray", [0x8A, 0x84, 0x7E]),
            ("grey", [0x8A, 0x84, 0x7E]), ("cyan", [0x2F, 0xB5, 0xC9]), ("teal", [0x2A, 0x9D, 0x8F]),
        ];
        if let Some((_, c)) = named.iter().find(|(n, _)| *n == s) {
            return Some(Rgba([c[0], c[1], c[2], 255]));
        }
        let h = s.strip_prefix('#')?;
        let v = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
        match h.len() {
            6 => Some(Rgba([v(0)?, v(2)?, v(4)?, 255])),
            8 => Some(Rgba([v(0)?, v(2)?, v(4)?, v(6)?])),
            3 => {
                let d = |i: usize| u8::from_str_radix(h.get(i..i + 1)?, 16).ok().map(|x| x * 17);
                Some(Rgba([d(0)?, d(1)?, d(2)?, 255]))
            }
            _ => None,
        }
    }
    pub fn hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0[0], self.0[1], self.0[2])
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stroke {
    pub id: u32,
    pub pts: Vec<P>,
    pub color: Rgba,
    /// pixels on a 1080-pixel-high screen
    pub thickness: f32,
    pub closed: bool,
    pub fill: Option<Rgba>,
    /// how much of the stroke has been drawn so far (0..1); the agent's pen is still on its way when < 1
    pub shown: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Drawing {
    pub name: String,
    /// the whole drawing is moved by this much (0..1000 units), see `draw_move`
    pub offset: P,
    pub strokes: Vec<Stroke>,
    pub rev: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TextBox {
    pub name: String,
    pub pos: P,
    pub text: String,
    /// characters shown so far: the text is written out one character at a time
    pub shown: usize,
    pub color: Rgba,
    /// pixels on a 1080-pixel-high screen
    pub size: f32,
    /// 1 regular .. 3 heavy
    pub thickness: u8,
    /// the widest the box gets, in 0..1000 units; longer lines wrap
    pub wrap: f32,
    pub rev: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct World {
    pub drawings: BTreeMap<String, Drawing>,
    pub texts: BTreeMap<String, TextBox>,
    pub next_stroke: u32,
    pub rev: u64,
}

impl World {
    pub fn bump(&mut self) {
        self.rev += 1;
    }
    pub fn drawing_mut(&mut self, name: &str) -> &mut Drawing {
        self.rev += 1;
        let rev = self.rev;
        self.drawings.entry(name.to_string()).or_insert_with(|| Drawing { name: name.to_string(), offset: (0.0, 0.0), strokes: vec![], rev })
    }
    pub fn add_stroke(&mut self, drawing: &str, mut s: Stroke) -> u32 {
        self.next_stroke += 1;
        s.id = self.next_stroke;
        let id = s.id;
        let d = self.drawing_mut(drawing);
        d.strokes.push(s);
        d.rev += 1;
        id
    }
    pub fn touch_drawing(&mut self, name: &str) {
        self.rev += 1;
        let r = self.rev;
        if let Some(d) = self.drawings.get_mut(name) {
            d.rev = r;
        }
    }
    pub fn touch_text(&mut self, name: &str) {
        self.rev += 1;
        let r = self.rev;
        if let Some(t) = self.texts.get_mut(name) {
            t.rev = r;
        }
    }
    pub fn clear(&mut self) {
        self.drawings.clear();
        self.texts.clear();
        self.rev += 1;
    }

    /// a few words on what is in here, "" when nothing is
    pub fn brief(&self) -> String {
        let mut parts = vec![];
        if !self.texts.is_empty() {
            parts.push(format!("text boxes {}", self.texts.keys().map(|k| format!("\"{k}\"")).collect::<Vec<_>>().join(", ")));
        }
        if !self.drawings.is_empty() {
            parts.push(format!("drawings {}", self.drawings.keys().map(|k| format!("\"{k}\"")).collect::<Vec<_>>().join(", ")));
        }
        parts.join(" and ")
    }

    /// what the agent is told about its own drawings and text boxes (compact on purpose)
    pub fn summary(&self) -> String {
        let mut s = String::new();
        if self.texts.is_empty() && self.drawings.is_empty() {
            return "Nothing of yours is on the screen.".into();
        }
        for t in self.texts.values() {
            let _ = writeln!(
                s,
                "text box \"{}\" at ({:.0},{:.0}) size {:.0} {}: {:?}",
                t.name, t.pos.0, t.pos.1, t.size, t.color.hex(), t.text
            );
        }
        for d in self.drawings.values() {
            let _ = write!(s, "drawing \"{}\"", d.name);
            if d.offset != (0.0, 0.0) {
                let _ = write!(s, " moved by ({:.0},{:.0})", d.offset.0, d.offset.1);
            }
            let _ = writeln!(s, ":");
            for st in &d.strokes {
                let (a, b) = (st.pts.first().copied().unwrap_or((0.0, 0.0)), st.pts.last().copied().unwrap_or((0.0, 0.0)));
                let _ = writeln!(
                    s,
                    "  stroke {} {} {:.0}px {} points from ({:.0},{:.0}) to ({:.0},{:.0}){}",
                    st.id, st.color.hex(), st.thickness, st.pts.len(), a.0, a.1, b.0, b.1,
                    if st.closed { " closed" } else { "" }
                );
            }
        }
        s.trim_end().to_string()
    }
}

/// Bounds of a stroke or box in 0..1000 units (before the drawing's offset), for the stage's damage tracking.
pub fn bounds(pts: &[P]) -> Option<(f32, f32, f32, f32)> {
    let mut it = pts.iter();
    let f = *it.next()?;
    let mut b = (f.0, f.1, f.0, f.1);
    for p in it {
        b.0 = b.0.min(p.0);
        b.1 = b.1.min(p.1);
        b.2 = b.2.max(p.0);
        b.3 = b.3.max(p.1);
    }
    Some(b)
}
