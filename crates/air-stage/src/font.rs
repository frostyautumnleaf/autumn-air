//! Text: DM Sans (body) and Fraunces (titles), bundled with the program, rasterized with fontdue and
//! cached per glyph. A system sans-serif font fills in the characters they lack (other alphabets).
use air_core::director::{Geometry, TextMetrics};
use air_core::world::TextBox;
use resvg::tiny_skia::Pixmap;
use resvg::usvg::fontdb;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

struct Glyph {
    m: fontdue::Metrics,
    bm: Vec<u8>,
}

/// regular, bold, or the serif of titles
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Face {
    Regular,
    Bold,
    Title,
}

pub struct Fonts {
    regular: fontdue::Font,
    bold: fontdue::Font,
    title: fontdue::Font,
    /// the system font, for characters the bundled ones lack
    fallback: Option<(fontdue::Font, fontdue::Font)>,
    cache: RefCell<HashMap<(char, u32, Face), Rc<Glyph>>>,
}

fn load_face(db: &fontdb::Database, weight: u16) -> Option<fontdue::Font> {
    let names = ["Noto Sans", "DejaVu Sans", "Liberation Sans", "Cantarell", "Ubuntu", "Segoe UI", "Helvetica Neue", "Arial", "Roboto", "Inter"];
    let fams: Vec<fontdb::Family> = names.iter().map(|n| fontdb::Family::Name(n)).chain([fontdb::Family::SansSerif]).collect();
    let id = db.query(&fontdb::Query { families: &fams, weight: fontdb::Weight(weight), ..Default::default() })?;
    db.with_face_data(id, |data, index| fontdue::Font::from_bytes(data, fontdue::FontSettings { collection_index: index, ..Default::default() }).ok()).flatten()
}

fn bundled(data: &'static [u8]) -> Result<fontdue::Font, String> {
    fontdue::Font::from_bytes(data, fontdue::FontSettings::default()).map_err(|e| format!("a bundled font did not load: {e}"))
}

impl Fonts {
    pub fn load() -> Result<Rc<Fonts>, String> {
        let regular = bundled(include_bytes!("../assets/fonts/DMSans-Regular.ttf"))?;
        let bold = bundled(include_bytes!("../assets/fonts/DMSans-Bold.ttf"))?;
        let title = bundled(include_bytes!("../assets/fonts/Fraunces-SemiBold.ttf"))?;
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let fallback = load_face(&db, 400).map(|r| (r, load_face(&db, 700).unwrap_or_else(|| load_face(&db, 400).unwrap())));
        Ok(Rc::new(Fonts { regular, bold, title, fallback, cache: RefCell::new(HashMap::new()) }))
    }

    fn face(&self, ch: char, face: Face) -> &fontdue::Font {
        let f = match face {
            Face::Regular => &self.regular,
            Face::Bold => &self.bold,
            Face::Title => &self.title,
        };
        if f.lookup_glyph_index(ch) != 0 {
            return f;
        }
        match &self.fallback {
            Some((r, _)) if face == Face::Regular => r,
            Some((_, b)) => b,
            None => f,
        }
    }

    fn glyph(&self, ch: char, px: f32, face: Face) -> Rc<Glyph> {
        let key = (ch, (px * 4.0) as u32, face);
        if let Some(g) = self.cache.borrow().get(&key) {
            return g.clone();
        }
        let (m, bm) = self.face(ch, face).rasterize(ch, px);
        let g = Rc::new(Glyph { m, bm });
        let mut c = self.cache.borrow_mut();
        if c.len() > 6000 {
            c.clear();
        }
        c.insert(key, g.clone());
        g
    }

    fn advance_of(&self, ch: char, px: f32, face: Face) -> f32 {
        self.face(ch, face).metrics(ch, px).advance_width
    }

    pub fn advance(&self, ch: char, px: f32, bold: bool) -> f32 {
        self.advance_of(ch, px, if bold { Face::Bold } else { Face::Regular })
    }

    pub fn measure(&self, text: &str, px: f32, bold: bool) -> f32 {
        text.chars().map(|c| self.advance(c, px, bold)).sum()
    }

    /// width of text in the serif of titles
    pub fn measure_title(&self, text: &str, px: f32) -> f32 {
        text.chars().map(|c| self.advance_of(c, px, Face::Title)).sum()
    }

    pub fn line_height(&self, px: f32) -> f32 {
        px * 1.32
    }

    /// Lines of `text` for a box at most `max_w` wide, each with the index of its first character in `text`:
    /// newlines kept (they are not in any line), words wrapped, an over-long word split.
    pub fn wrap(&self, text: &str, px: f32, bold: bool, max_w: f32) -> Vec<(usize, String)> {
        let mut lines = vec![];
        let mut base = 0usize;
        for para in text.split('\n') {
            let mut cur = String::new();
            let mut flushed = 0usize;
            let mut w = 0.0;
            let mut flush = |cur: &mut String, flushed: &mut usize, w: &mut f32| {
                *flushed += cur.chars().count();
                lines.push((base + *flushed - cur.chars().count(), std::mem::take(cur)));
                *w = 0.0;
            };
            for word in para.split_inclusive(' ') {
                let ww = self.measure(word, px, bold);
                if w + ww > max_w && !cur.is_empty() {
                    flush(&mut cur, &mut flushed, &mut w);
                }
                if ww > max_w {
                    for c in word.chars() {
                        let cw = self.advance(c, px, bold);
                        if w + cw > max_w && !cur.is_empty() {
                            flush(&mut cur, &mut flushed, &mut w);
                        }
                        cur.push(c);
                        w += cw;
                    }
                } else {
                    cur.push_str(word);
                    w += ww;
                }
            }
            flush(&mut cur, &mut flushed, &mut w);
            base += para.chars().count() + 1;
        }
        lines
    }

    /// `x` is the left edge, `base` the baseline. `weight` 1 regular, 2 bold, 3 heavy, 4 the serif of titles.
    pub fn draw(&self, pm: &mut Pixmap, x: f32, base: f32, text: &str, px: f32, color: [u8; 4], weight: u8) {
        let face = match weight {
            4 => Face::Title,
            2.. => Face::Bold,
            _ => Face::Regular,
        };
        let passes: &[(f32, f32)] = if weight >= 3 { &[(0.0, 0.0), (0.6, 0.0), (0.0, 0.5)] } else { &[(0.0, 0.0)] };
        let (w, h) = (pm.width() as i32, pm.height() as i32);
        let data = pm.data_mut();
        for (dx, dy) in passes {
            let mut pen = x + dx;
            for ch in text.chars() {
                if ch == '\n' {
                    continue;
                }
                let g = self.glyph(ch, px, face);
                let gx = (pen + g.m.xmin as f32).round() as i32;
                let gy = (base + dy - g.m.height as f32 - g.m.ymin as f32).round() as i32;
                for row in 0..g.m.height {
                    let py = gy + row as i32;
                    if py < 0 || py >= h {
                        continue;
                    }
                    for col in 0..g.m.width {
                        let cov = g.bm[row * g.m.width + col] as u32;
                        if cov == 0 {
                            continue;
                        }
                        let pxx = gx + col as i32;
                        if pxx < 0 || pxx >= w {
                            continue;
                        }
                        let a = cov * color[3] as u32 / 255;
                        let i = ((py * w + pxx) * 4) as usize;
                        let inv = 255 - a;
                        for k in 0..3 {
                            let src = color[k] as u32 * a / 255;
                            data[i + k] = (src + data[i + k] as u32 * inv / 255).min(255) as u8;
                        }
                        data[i + 3] = (a + data[i + 3] as u32 * inv / 255).min(255) as u8;
                    }
                }
                pen += g.m.advance_width;
            }
        }
    }
}

/// the director asks where the quill goes while a text box is written
pub struct FontMetrics(pub Rc<Fonts>);

impl TextMetrics for FontMetrics {
    fn caret(&self, t: &TextBox, shown: usize, geo: &Geometry) -> (f32, f32) {
        let px = t.size * geo.scale();
        let bold = t.thickness >= 2;
        let max_w = t.wrap / 1000.0 * geo.size.0;
        let lines = self.0.wrap(&t.text, px, bold, max_w);
        let pad = BOX_PAD * geo.scale();
        let mut at = 0;
        for (i, (start, _)) in lines.iter().enumerate() {
            if *start <= shown {
                at = i;
            }
        }
        let (start, line) = &lines[at];
        let head: String = line.chars().take(shown.saturating_sub(*start)).collect();
        (pad + self.0.measure(&head, px, bold), pad + at as f32 * self.0.line_height(px) + px * 0.82)
    }
}

pub const BOX_PAD: f32 = 10.0;
