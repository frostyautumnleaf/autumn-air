//! The companion's own windows, in the "Hearth" look: a dark bark card with an amber edge, a serif
//! title, status pills, one clear action per screen. The first menu (the companion with Start and
//! Settings), the settings (six tabs), the loading screen, the small companion that floats at the top
//! while the agent runs, and the panel that opens when it is clicked.
//!
//! Immediate mode: every frame draws all widgets and returns what was clicked.
use crate::art::{COMPANION_IDS, CURSOR_IDS, CompanionAnim, Mood, render_svg};
use crate::font::Fonts;
use crate::render::rrect_path;
use air_core::agent::AgentState;
use air_core::config::Config;
use air_core::gguf::{self, ModelInfo};
use air_core::lan::{ServerSettings, ServerView};
use air_core::strata_setup::{Op as SetupOp, Snapshot as SetupSnapshot, State as SetupState};
use resvg::tiny_skia::{self as sk, Color, FillRule, Paint, Pixmap, PixmapPaint, Transform};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Enter,
    Escape,
}

#[derive(Default, Clone)]
pub struct UiInput {
    pub pointer: Option<(f32, f32)>,
    /// button presses since the last frame: x, y, 0 = left
    pub clicks: Vec<(f32, f32, u8)>,
    pub keys: Vec<Key>,
    pub typed: String,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Screen {
    Menu,
    Settings,
    Loading,
    Running,
    Panel,
    Error(String),
    /// connecting to another PC's server; the text is why the last try failed (or empty)
    Connect(String),
}

#[derive(Debug)]
pub enum UiEvent {
    Start,
    Stop,
    Quit,
    Pause(bool),
    SendText(String),
    OpenPanel,
    ClosePanel,
    SaveSettings(Box<Config>),
    /// the model folder changed: search it
    Rescan(Box<Config>),
    /// install, check or update strata-autumn-edition (or cancel that)
    Strata(SetupOp),
    /// use the model of the server PC at this address
    Connect(String),
    /// connected: save these settings on the server (they apply when it restarts)
    ServerSave(ServerSettings),
    /// connected: save these settings on the server and restart it
    ServerRestart(ServerSettings),
}

#[derive(Default, Clone)]
pub struct RunInfo {
    pub loading_text: String,
    pub loading_secs: f32,
    pub state: Option<AgentState>,
    pub step_ms: u32,
    pub prompt_tokens: u32,
    pub reused_tokens: u32,
    pub requests: u32,
    pub error: String,
    pub paused: bool,
    pub speaking: bool,
    pub no_frames: bool,
    /// the server PC whose model is used (empty: this PC's own)
    pub server: String,
}

#[derive(Default, Clone)]
pub struct Choices {
    pub models: Vec<ModelInfo>,
    /// LoRA adapters found in the folders searched for them
    pub loras: Vec<ModelInfo>,
    pub outputs: Vec<String>,
    /// the monitor the companion is on now
    pub current_output: String,
    pub mics: Vec<String>,
    /// strata-autumn-edition: installed or not, new changes, and the progress of an install
    pub strata: SetupSnapshot,
    /// connected to a server: its settings replace this PC's model and backend settings
    pub server: Option<ServerPane>,
}

/// the settings of the server PC this program is connected to
#[derive(Default, Clone)]
pub struct ServerPane {
    pub address: String,
    /// what the server last said (None until it answers)
    pub view: Option<ServerView>,
    /// why the last request failed
    pub error: String,
    /// a request is on its way
    pub busy: bool,
}

#[derive(Clone, Copy)]
struct R {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}
impl R {
    fn new(x: f32, y: f32, w: f32, h: f32) -> R {
        R { x, y, w, h }
    }
    fn has(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }
}

// the Hearth palette
const BG_TOP: [u8; 4] = [45, 29, 21, 255];
const BG_BOT: [u8; 4] = [36, 22, 17, 255];
const INK: [u8; 4] = [23, 16, 12, 255];
const EDGE: [u8; 4] = [242, 163, 58, 140];
const EDGE_SOFT: [u8; 4] = [242, 163, 58, 77];
const LINE: [u8; 4] = [242, 163, 58, 41];
const LINE_STRONG: [u8; 4] = [242, 163, 58, 64];
const CREAM: [u8; 4] = [255, 241, 214, 255];
const DIM: [u8; 4] = [205, 181, 150, 255];
const FAINT: [u8; 4] = [168, 147, 119, 255];
const AMBER: [u8; 4] = [242, 163, 58, 255];
const DARK: [u8; 4] = [43, 26, 18, 255];
const CRIMSON: [u8; 4] = [178, 52, 36, 255];
const WARN: [u8; 4] = [255, 154, 107, 255];
const GREEN: [u8; 4] = [143, 209, 139, 255];
const GOLD: [u8; 4] = [255, 211, 106, 255];
const TINT: [u8; 4] = [255, 241, 214, 18];
const TINT2: [u8; 4] = [255, 241, 214, 15];

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Primary,
    Plain,
    Danger,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Field {
    ModelDir,
    LoraDir,
    StrataRoot,
    ServerGpus,
    ServerSplit,
}

struct Edit {
    field: Field,
    text: String,
    at: usize,
}

#[derive(Default)]
struct Line {
    text: String,
    at: usize,
}
impl Line {
    fn apply(&mut self, input: &UiInput) -> bool {
        let mut submit = false;
        for c in input.typed.chars().filter(|c| !c.is_control()) {
            let i = self.text.char_indices().nth(self.at).map(|(i, _)| i).unwrap_or(self.text.len());
            self.text.insert(i, c);
            self.at += 1;
        }
        for k in &input.keys {
            let n = self.text.chars().count();
            let byte = |at: usize, t: &str| t.char_indices().nth(at).map(|(i, _)| i).unwrap_or(t.len());
            match k {
                Key::Backspace if self.at > 0 => {
                    let i = byte(self.at - 1, &self.text);
                    self.text.remove(i);
                    self.at -= 1;
                }
                Key::Delete if self.at < n => {
                    let i = byte(self.at, &self.text);
                    self.text.remove(i);
                }
                Key::Left => self.at = self.at.saturating_sub(1),
                Key::Right => self.at = (self.at + 1).min(n),
                Key::Home => self.at = 0,
                Key::End => self.at = n,
                Key::Enter => submit = true,
                _ => {}
            }
        }
        submit
    }
}

/// a drop-down list that is open: where it is and what it lists
#[derive(Clone)]
struct Open {
    id: u8,
    list: R,
    item_h: f32,
    first: usize,
    shown: usize,
}

/// what the open drop-down draws on top of the window at the end of the frame
struct Pop {
    open: Open,
    options: Vec<String>,
    current: Option<usize>,
}

const TABS: [(&str, &str, &str); 6] = [
    ("leaf", "Look", "How Autumn appears on your desktop."),
    ("brain", "Model", "The mind behind Autumn."),
    ("eye", "Video", "What Autumn sees of your screen."),
    ("mic", "Voice", "Talk to Autumn instead of typing."),
    ("hand", "Agent", "What Autumn may do on its own."),
    ("box", "Backend", "The Strata engine that runs the model."),
];
const TAB_BACKEND: usize = 5;

pub struct Ui {
    fonts: Rc<Fonts>,
    icons: Rc<RefCell<HashMap<(&'static str, u32, [u8; 4], u32), Pixmap>>>,
    anim: CompanionAnim,
    pub screen: Screen,
    before_settings: Screen,
    pub draft: Config,
    /// the server's settings being edited (while connected to one)
    sdraft: Option<ServerSettings>,
    pub choices: Choices,
    edit: Option<Edit>,
    chat: Line,
    connect: Line,
    tab: usize,
    open: Option<Open>,
    picked: Option<(u8, usize)>,
    t: f32,
    /// the monitor in logical pixels: a window that is bigger shrinks to fit
    pub screen_px: (f32, f32),
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// the strokes of the line icons, drawn on a 24 by 24 grid
/// a warning box without an action line is this much shorter
const PLAIN_CUT: f32 = 26.0;

fn icon_body(name: &str) -> &'static str {
    match name {
        "play" => r#"<path d="M8 5.5v13l11-6.5z" fill="currentColor" stroke="none"/>"#,
        "gear" => r#"<circle cx="12" cy="12" r="3.2"/><path d="M12 2.8v3M12 18.2v3M2.8 12h3M18.2 12h3M5.5 5.5l2.1 2.1M16.4 16.4l2.1 2.1M18.5 5.5l-2.1 2.1M7.6 16.4l-2.1 2.1"/>"#,
        "power" => r#"<path d="M12 3.5v8"/><path d="M6.6 7.2a7.5 7.5 0 1 0 10.8 0"/>"#,
        "pause" => r#"<path d="M8 5v14M16 5v14" stroke-width="3"/>"#,
        "stop" => r#"<rect x="6" y="6" width="12" height="12" rx="2" fill="currentColor" stroke="none"/>"#,
        "chev" => r#"<path d="m6 9 6 6 6-6"/>"#,
        "right" => r#"<path d="m9 6 6 6-6 6"/>"#,
        "check" => r#"<path d="m5 12.5 4.5 4.5L19 7.5"/>"#,
        "mic" => r#"<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v3"/>"#,
        "eye" => r#"<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12Z"/><circle cx="12" cy="12" r="2.8"/>"#,
        "brain" => r#"<path d="M9 4.5a3 3 0 0 0-3 3 3 3 0 0 0-1.5 5.3A3.2 3.2 0 0 0 8 17.5h1V4.5ZM15 4.5a3 3 0 0 1 3 3 3 3 0 0 1 1.5 5.3 3.2 3.2 0 0 1-3.5 4.7h-1V4.5Z"/>"#,
        "hand" => r#"<path d="M8 12V5.5a1.5 1.5 0 0 1 3 0V11m0-1V4a1.5 1.5 0 0 1 3 0v6m0-3a1.5 1.5 0 0 1 3 0v7a6 6 0 0 1-6 6h-1a5 5 0 0 1-4-2L4 15.5a1.5 1.5 0 0 1 2.3-1.8L8 15"/>"#,
        "box" => r#"<path d="m12 3 8 4.5v9L12 21l-8-4.5v-9z"/><path d="m4 7.5 8 4.5 8-4.5M12 12v9"/>"#,
        "leaf" => r#"<path d="M5 19C5 9 11 4 20 4c0 9-5 15-15 15zM5 19 14 10"/>"#,
        "alert" => r#"<path d="M12 3.5 22 20H2z"/><path d="M12 10v4.5M12 17.2v.1"/>"#,
        "send" => r#"<path d="M4 12 20 4l-6 16-3-7z"/>"#,
        "network" => r#"<rect x="9" y="3" width="6" height="6" rx="1"/><rect x="3" y="15" width="6" height="6" rx="1"/><rect x="15" y="15" width="6" height="6" rx="1"/><path d="M12 9v3M6 15v-3h12v3"/>"#,
        _ => "",
    }
}

struct P<'a> {
    pm: &'a mut Pixmap,
    s: f32,
    fonts: &'a Fonts,
    icons: &'a RefCell<HashMap<(&'static str, u32, [u8; 4], u32), Pixmap>>,
}

fn color(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

impl P<'_> {
    fn paint(c: [u8; 4]) -> Paint<'static> {
        let mut p = Paint::default();
        p.set_color_rgba8(c[0], c[1], c[2], c[3]);
        p.anti_alias = true;
        p
    }
    fn rrect(&mut self, r: R, radius: f32, fill: [u8; 4], edge: Option<([u8; 4], f32)>) {
        let s = self.s;
        if let Some(p) = rrect_path(r.x * s, r.y * s, r.w * s, r.h * s, radius * s) {
            if fill[3] > 0 {
                self.pm.fill_path(&p, &Self::paint(fill), FillRule::Winding, Transform::identity(), None);
            }
            if let Some((c, w)) = edge {
                self.pm.stroke_path(&p, &Self::paint(c), &sk::Stroke { width: w * s, ..Default::default() }, Transform::identity(), None);
            }
        }
    }
    /// a rounded rectangle filled with a gradient from top to bottom
    fn card(&mut self, r: R, radius: f32, top: [u8; 4], bot: [u8; 4], edge: Option<([u8; 4], f32)>) {
        let s = self.s;
        if let Some(p) = rrect_path(r.x * s, r.y * s, r.w * s, r.h * s, radius * s) {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            paint.shader = sk::LinearGradient::new(
                sk::Point::from_xy(0.0, r.y * s),
                sk::Point::from_xy(0.0, (r.y + r.h) * s),
                vec![sk::GradientStop::new(0.0, color(top)), sk::GradientStop::new(1.0, color(bot))],
                sk::SpreadMode::Pad,
                Transform::identity(),
            )
            .unwrap_or(sk::Shader::SolidColor(color(top)));
            self.pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
            if let Some((c, w)) = edge {
                self.pm.stroke_path(&p, &Self::paint(c), &sk::Stroke { width: w * s, ..Default::default() }, Transform::identity(), None);
            }
        }
    }
    fn circle(&mut self, cx: f32, cy: f32, rad: f32, fill: [u8; 4], edge: Option<([u8; 4], f32)>) {
        let s = self.s;
        if let Some(p) = sk::PathBuilder::from_circle(cx * s, cy * s, rad * s) {
            self.pm.fill_path(&p, &Self::paint(fill), FillRule::Winding, Transform::identity(), None);
            if let Some((c, w)) = edge {
                self.pm.stroke_path(&p, &Self::paint(c), &sk::Stroke { width: w * s, ..Default::default() }, Transform::identity(), None);
            }
        }
    }
    /// an open arc (three quarters of a circle) that turns: the spinner of the step that is running
    fn arc(&mut self, cx: f32, cy: f32, rad: f32, from: f32, c: [u8; 4], width: f32) {
        let s = self.s;
        let mut pb = sk::PathBuilder::new();
        for i in 0..=18 {
            let a = from + i as f32 / 18.0 * std::f32::consts::TAU * 0.75;
            let (x, y) = ((cx + rad * a.cos()) * s, (cy + rad * a.sin()) * s);
            if i == 0 {
                pb.move_to(x, y);
            } else {
                pb.line_to(x, y);
            }
        }
        if let Some(p) = pb.finish() {
            self.pm.stroke_path(&p, &Self::paint(c), &sk::Stroke { width: width * s, line_cap: sk::LineCap::Round, line_join: sk::LineJoin::Round, ..Default::default() }, Transform::identity(), None);
        }
    }
    fn text(&mut self, x: f32, baseline: f32, t: &str, px: f32, c: [u8; 4], weight: u8) {
        self.fonts.draw(self.pm, x * self.s, baseline * self.s, t, px * self.s, c, weight);
    }
    /// the serif of titles
    fn title(&mut self, x: f32, baseline: f32, t: &str, px: f32, c: [u8; 4]) {
        self.text(x, baseline, t, px, c, 4);
    }
    fn width(&self, t: &str, px: f32, bold: bool) -> f32 {
        self.fonts.measure(t, px, bold)
    }
    fn title_width(&self, t: &str, px: f32) -> f32 {
        self.fonts.measure_title(t, px)
    }
    fn centered(&mut self, r: R, t: &str, px: f32, c: [u8; 4], weight: u8) {
        let w = self.width(t, px, weight >= 2);
        self.text(r.x + (r.w - w) / 2.0, r.y + r.h / 2.0 + px * 0.35, t, px, c, weight);
    }
    fn pixmap(&mut self, pm: &Pixmap, x: f32, y: f32) {
        self.pm.draw_pixmap((x * self.s) as i32, (y * self.s) as i32, pm.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
    /// a line icon of `size` logical pixels with its top left corner at x, y
    fn icon(&mut self, name: &'static str, x: f32, y: f32, size: f32, c: [u8; 4], stroke: f32) {
        let px = (size * self.s).round().max(1.0) as u32;
        let key = (name, px, c, (stroke * 10.0) as u32);
        let mut icons = self.icons.borrow_mut();
        if !icons.contains_key(&key) {
            let col = format!("rgb({},{},{})", c[0], c[1], c[2]);
            let body = icon_body(name).replace("currentColor", &col);
            let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="{col}" stroke-width="{stroke}" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"#);
            if let Some(pm) = render_svg(&svg, px, px, Transform::identity()) {
                icons.insert(key, pm);
            }
        }
        if let Some(pm) = icons.get(&key) {
            let paint = PixmapPaint { opacity: c[3] as f32 / 255.0, ..Default::default() };
            self.pm.draw_pixmap((x * self.s).round() as i32, (y * self.s).round() as i32, pm.as_ref(), &paint, Transform::identity(), None);
        }
    }
    /// `t` cut to fit `max_w`, with an ellipsis
    fn clip(&self, t: &str, px: f32, bold: bool, max_w: f32) -> String {
        if self.width(t, px, bold) <= max_w {
            return t.to_string();
        }
        let mut out = String::new();
        let mut w = self.width("…", px, bold);
        for ch in t.chars() {
            w += self.fonts.advance(ch, px, bold);
            if w > max_w {
                break;
            }
            out.push(ch);
        }
        out.push('…');
        out
    }
    /// the end of `t` that fits `max_w`
    fn tail(&self, t: &str, px: f32, max_w: f32) -> String {
        let mut w = 0.0;
        let mut n = 0;
        for ch in t.chars().rev() {
            w += self.fonts.advance(ch, px, false);
            if w > max_w {
                break;
            }
            n += 1;
        }
        t.chars().skip(t.chars().count() - n).collect()
    }
    /// the start of `t` that fits `max_w`
    fn head(&self, t: &str, px: f32, max_w: f32) -> String {
        let mut w = 0.0;
        let mut out = String::new();
        for ch in t.chars() {
            w += self.fonts.advance(ch, px, false);
            if w > max_w {
                break;
            }
            out.push(ch);
        }
        out
    }
}

/// where the pointer is and what was clicked this frame
struct Cx<'a> {
    ptr: Option<(f32, f32)>,
    clicks: &'a [(f32, f32, u8)],
    /// an open drop-down took this frame's click: nothing under it reacts
    swallow: bool,
    /// the window is drawn with red and blue swapped afterwards (the blue colours)
    swap: bool,
}
impl Cx<'_> {
    /// a colour that must come out as it is (red for danger) after the swap
    fn keep(&self, c: [u8; 4]) -> [u8; 4] {
        if self.swap { [c[2], c[1], c[0], c[3]] } else { c }
    }
    fn hover(&self, r: R) -> bool {
        !self.swallow && self.ptr.is_some_and(|q| r.has(q))
    }
    fn clicked(&self, r: R) -> bool {
        !self.swallow && self.clicks.iter().any(|c| c.2 == 0 && r.has((c.0, c.1)))
    }
}

fn button(p: &mut P, cx: &Cx, r: R, label: &str, icon: Option<&'static str>, look: Look) -> bool {
    let (mut fill, text, edge) = match look {
        Look::Primary => (AMBER, DARK, AMBER),
        Look::Plain => (TINT, CREAM, EDGE),
        Look::Danger => (cx.keep(CRIMSON), CREAM, cx.keep(CRIMSON)),
    };
    if cx.hover(r) {
        for k in 0..3 {
            fill[k] = (fill[k] as u32 + 38).min(255) as u8;
        }
        fill[3] = fill[3].saturating_add(30);
    }
    p.rrect(r, 14.0, fill, Some((edge, 1.5)));
    let tw = p.width(label, 16.0, true);
    let iw = if icon.is_some() { 26.0 } else { 0.0 };
    let x = r.x + (r.w - tw - iw) / 2.0;
    if let Some(i) = icon {
        p.icon(i, x, r.y + (r.h - 18.0) / 2.0, 18.0, text, 2.4);
    }
    p.text(x + iw, r.y + r.h / 2.0 + 5.6, label, 16.0, text, 2);
    cx.clicked(r)
}

/// a small rounded label with an optional coloured dot; returns its width (when `draw` is false it only measures)
fn pill(p: &mut P, x: f32, y: f32, text: &str, dot: Option<[u8; 4]>, draw: bool) -> f32 {
    let w = 12.0 + if dot.is_some() { 16.0 } else { 0.0 } + p.width(text, 13.0, false) + 12.0;
    if draw {
        p.rrect(R::new(x, y, w, 30.0), 15.0, TINT, Some((EDGE_SOFT, 1.0)));
        let mut tx = x + 12.0;
        if let Some(d) = dot {
            p.circle(x + 16.0, y + 15.0, 4.0, d, None);
            tx += 16.0;
        }
        p.text(tx, y + 19.5, text, 13.0, CREAM, 1);
    }
    w
}

/// the segmented choice: returns the option clicked; right edge at `right`, centred on `cy`
fn seg(p: &mut P, cx: &Cx, right: f32, cy: f32, opts: &[String], sel: Option<usize>) -> Option<usize> {
    let widths: Vec<f32> = opts.iter().map(|o| p.width(o, 14.0, true) + 28.0).collect();
    let total: f32 = widths.iter().sum::<f32>() + 4.0 * (opts.len().saturating_sub(1)) as f32 + 8.0;
    let r = R::new(right - total, cy - 20.0, total, 40.0);
    p.rrect(r, 12.0, INK, Some((EDGE_SOFT, 1.0)));
    let mut x = r.x + 4.0;
    let mut hit = None;
    for (i, o) in opts.iter().enumerate() {
        let item = R::new(x, r.y + 4.0, widths[i], 32.0);
        let on = sel == Some(i);
        if on {
            p.rrect(item, 9.0, AMBER, None);
        } else if cx.hover(item) {
            p.rrect(item, 9.0, TINT, None);
        }
        p.centered(item, o, 14.0, if on { DARK } else { CREAM }, if on { 2 } else { 1 });
        if cx.clicked(item) {
            hit = Some(i);
        }
        x += widths[i] + 4.0;
    }
    hit
}

fn toggle(p: &mut P, cx: &Cx, right: f32, cy: f32, on: bool) -> bool {
    let r = R::new(right - 54.0, cy - 15.0, 54.0, 30.0);
    p.rrect(r, 15.0, if on { AMBER } else { [90, 74, 62, 255] }, None);
    let kx = if on { r.x + r.w - 27.0 } else { r.x + 3.0 };
    p.circle(kx + 12.0, r.y + 15.0, 12.0, CREAM, None);
    cx.clicked(R::new(r.x - 6.0, r.y - 6.0, r.w + 12.0, r.h + 12.0))
}

/// where a settings row puts its control: right aligned, centred on the row
fn control(right: f32, top: f32, w: f32, h: f32) -> R {
    R::new(right - w, top + ROW_H / 2.0 - h / 2.0 - 1.0, w, h)
}

const ROW_H: f32 = 74.0;

/// a settings row: the name, a hint under it, a line below
fn setrow(p: &mut P, x: f32, right: f32, top: f32, label: &str, hint: &str, hint_color: [u8; 4]) {
    p.text(x, top + 32.0, label, 15.5, CREAM, 2);
    let hint = p.clip(hint, 13.0, false, 330.0);
    p.text(x, top + 51.0, &hint, 13.0, hint_color, 1);
    p.rrect(R::new(x, top + ROW_H - 1.0, right - x, 1.0), 0.0, LINE, None);
}

impl Ui {
    pub fn new(fonts: Rc<Fonts>, cfg: &Config) -> Ui {
        Ui {
            fonts,
            icons: Rc::new(RefCell::new(HashMap::new())),
            anim: CompanionAnim::new(&cfg.companion),
            screen: Screen::Menu,
            before_settings: Screen::Menu,
            draft: cfg.clone(),
            sdraft: None,
            choices: Choices::default(),
            edit: None,
            chat: Line::default(),
            connect: Line::default(),
            tab: 0,
            open: None,
            picked: None,
            t: 0.0,
            screen_px: (1920.0, 1080.0),
        }
    }

    /// open one tab of the settings (the previews and tests use this)
    pub fn show_tab(&mut self, i: usize) {
        self.tab = i.min(TABS.len() - 1);
        self.edit = None;
        self.open = None;
    }

    pub fn set_companion(&mut self, id: &str) {
        if self.anim.id != id {
            self.anim = CompanionAnim::new(id);
        }
    }

    /// how much smaller than its natural size the window is drawn so that it fits the monitor
    fn fit(&self) -> f32 {
        let (w, h) = self.natural();
        ((self.screen_px.0 * 0.96 / w as f32).min(self.screen_px.1 * 0.94 / h as f32)).min(1.0).max(0.4)
    }

    /// logical size of the window for the screen
    pub fn size(&self) -> (u32, u32) {
        let (w, h) = self.natural();
        if self.screen == Screen::Settings {
            let k = self.fit();
            return ((w as f32 * k).round() as u32, (h as f32 * k).round() as u32);
        }
        (w, h)
    }

    fn natural(&self) -> (u32, u32) {
        match &self.screen {
            Screen::Menu => (400, 568),
            Screen::Settings => (940, 716),
            Screen::Loading => (380, 410),
            Screen::Running => (120, 120),
            Screen::Panel => (420, 392),
            Screen::Error(e) => (400, 568 + self.callout_h(e) as u32 + 14),
            Screen::Connect(m) => (400, 462 + if m.is_empty() { 0 } else { (self.callout_h(m) - PLAIN_CUT) as u32 + 14 }),
        }
    }

    /// the words of an error, wrapped to the callout of the menu (at most eight lines)
    fn error_lines(&self, e: &str) -> Vec<String> {
        self.fonts.wrap(e, 13.5, false, 274.0).into_iter().take(8).map(|l| l.1).collect()
    }

    fn callout_h(&self, e: &str) -> f32 {
        let n = self.error_lines(e).len() as f32;
        28.0 + (18.0 + 6.0 + n * 19.5 + 10.0 + 14.0).max(30.0)
    }

    pub fn wants_keyboard(&self) -> bool {
        matches!(self.screen, Screen::Panel | Screen::Settings | Screen::Connect(_))
    }

    /// the run the settings were opened from has ended: closing them goes to the menu
    pub fn run_ended(&mut self) {
        if matches!(self.before_settings, Screen::Running | Screen::Panel | Screen::Loading) {
            self.before_settings = Screen::Menu;
        }
    }

    pub fn open_settings(&mut self, cfg: &Config) {
        if self.screen != Screen::Settings {
            self.before_settings = self.screen.clone();
        }
        self.draft = cfg.clone();
        self.sdraft = None;
        self.edit = None;
        self.open = None;
        self.picked = None;
        self.tab = 0;
        self.screen = Screen::Settings;
    }

    /// the Connect screen, with the server last used in its field
    fn open_connect(&mut self, cfg: &Config) {
        self.connect = Line { text: cfg.remote.address.clone(), at: cfg.remote.address.chars().count() };
        self.screen = Screen::Connect(String::new());
    }

    /// a warning box: a round mark, a title, the words, and (when asked) an action line
    fn callout(&self, p: &mut P, y: f32, w: f32, head: &str, msg: &str, action: Option<&str>) -> R {
        let lines = self.error_lines(msg);
        let r = R::new(28.0, y, w - 56.0, self.callout_h(msg) - if action.is_none() { PLAIN_CUT } else { 0.0 });
        p.rrect(r, 16.0, [255, 154, 107, 26], Some(([255, 154, 107, 140], 1.0)));
        p.circle(r.x + 14.0 + 15.0, r.y + 14.0 + 15.0, 15.0, WARN, None);
        p.icon("alert", r.x + 14.0 + 6.5, r.y + 14.0 + 6.5, 17.0, DARK, 2.4);
        let tx = r.x + 14.0 + 30.0 + 12.0;
        p.text(tx, r.y + 14.0 + 14.0, head, 15.0, CREAM, 2);
        for (i, l) in lines.iter().enumerate() {
            p.text(tx, r.y + 14.0 + 38.0 + i as f32 * 19.5, l, 13.5, DIM, 1);
        }
        if let Some(a) = action {
            let ay = r.y + 14.0 + 38.0 + lines.len() as f32 * 19.5 + 12.0;
            p.text(tx, ay, a, 13.5, AMBER, 2);
            p.icon("right", tx + p.width(a, 13.5, true) + 4.0, ay - 12.0, 14.0, AMBER, 2.6);
        }
        r
    }

    fn mood(info: &RunInfo) -> Mood {
        if info.speaking {
            return Mood::Listening;
        }
        match info.state {
            Some(AgentState::Thinking) => Mood::Thinking,
            Some(AgentState::Acting) => Mood::Speaking,
            Some(AgentState::Listening) => Mood::Listening,
            _ => Mood::Idle,
        }
    }

    /// the colour and the word for what the agent is doing
    fn status(info: &RunInfo) -> ([u8; 4], &'static str) {
        match info.state {
            _ if !info.error.is_empty() => ([194, 58, 40, 255], "problem"),
            _ if info.paused => ([140, 130, 120, 255], "paused"),
            Some(AgentState::Thinking) => (AMBER, "thinking"),
            Some(AgentState::Acting) => ([79, 163, 76, 255], "acting"),
            Some(AgentState::Listening) => ([90, 160, 230, 255], "listening"),
            _ => ([110, 193, 110, 255], "watching"),
        }
    }

    pub fn render(&mut self, dt: f32, input: &UiInput, info: &RunInfo, cfg: &Config, scale: f32) -> (Pixmap, Vec<UiEvent>) {
        self.t += dt;
        let (w, h) = self.size();
        let mut pm = Pixmap::new((w as f32 * scale) as u32, (h as f32 * scale) as u32).unwrap();
        // a settings window shrunk to fit the monitor is laid out at its natural size and drawn smaller
        let k = if self.screen == Screen::Settings { self.fit() } else { 1.0 };
        let scaled_input;
        let (scale, input) = if k < 1.0 {
            scaled_input = UiInput {
                pointer: input.pointer.map(|p| (p.0 / k, p.1 / k)),
                clicks: input.clicks.iter().map(|c| (c.0 / k, c.1 / k, c.2)).collect(),
                keys: input.keys.clone(),
                typed: input.typed.clone(),
            };
            (scale * k, &scaled_input)
        } else {
            (scale, input)
        };
        let (w, h) = if k < 1.0 { self.natural() } else { (w, h) };
        pm.fill(Color::TRANSPARENT);
        let mut ev: Vec<UiEvent> = vec![];
        self.anim.set_mood(if matches!(self.screen, Screen::Loading) { Mood::Thinking } else { Self::mood(info) });
        self.anim.advance(dt);
        let swallow = self.screen == Screen::Settings && self.update_open(input);
        let fonts = self.fonts.clone();
        let icons = self.icons.clone();
        let mut p = P { pm: &mut pm, s: scale, fonts: &fonts, icons: &icons };
        let (w, h) = (w as f32, h as f32);
        let blue = if self.screen == Screen::Settings { self.draft.theme == "blue" } else { cfg.theme == "blue" };
        let cx = Cx { ptr: input.pointer, clicks: &input.clicks, swallow, swap: blue };

        match self.screen.clone() {
            Screen::Menu | Screen::Error(_) => {
                p.card(R::new(0.0, 0.0, w, h), 28.0, BG_TOP, BG_BOT, Some((EDGE, 1.5)));
                if let Some(c) = self.anim.render((232.0 * scale) as u32) {
                    p.pixmap(&c, (w - 232.0) / 2.0, 2.0);
                }
                let title = "Autumn Air";
                let tw = p.title_width(title, 38.0);
                p.title((w - tw) / 2.0, 260.0, title, 38.0, AMBER);
                // what is ready: the model and the backend
                let (btext, bdot): (String, [u8; 4]) = match &self.choices.strata.state {
                    SetupState::NotInstalled => ("Backend not installed".into(), WARN),
                    SetupState::NotBuilt => ("Backend not built".into(), WARN),
                    SetupState::Installed => ("Backend installed".into(), GREEN),
                    SetupState::Checking => ("Checking the backend".into(), DIM),
                    SetupState::UpToDate => ("Backend up to date".into(), GREEN),
                    SetupState::UpdateAvailable(_) => ("Backend update ready".into(), GOLD),
                    SetupState::Working(_) => ("Backend installing".into(), AMBER),
                    SetupState::Failed(_) => ("Backend problem".into(), WARN),
                };
                let bw = pill(&mut p, 0.0, 0.0, &btext, Some(bdot), false);
                let (mtext, mdot) = match &cfg.model.path {
                    Some(m) => {
                        let name = m.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                        (p.clip(&name, 13.0, false, w - 56.0 - 8.0 - bw - 40.0), GREEN)
                    }
                    None => ("No model chosen".to_string(), WARN),
                };
                let mw = pill(&mut p, 0.0, 0.0, &mtext, Some(mdot), false);
                let mut x = (w - mw - bw - 8.0) / 2.0;
                pill(&mut p, x, 282.0, &mtext, Some(mdot), true);
                x += mw + 8.0;
                pill(&mut p, x, 282.0, &btext, Some(bdot), true);
                if let Screen::Error(e) = &self.screen {
                    let head = if e.starts_with("No model") { "Pick a model first" } else { "Autumn can't start yet" };
                    let r = self.callout(&mut p, 330.0, w, head, e, Some("Open Settings"));
                    if cx.clicked(r) {
                        self.open_settings(cfg);
                    }
                }
                let quit_y = h - 28.0 - 48.0;
                let half = (w - 56.0 - 10.0) / 2.0;
                if button(&mut p, &cx, R::new(28.0, quit_y - 10.0 - 44.0 - 10.0 - 58.0, w - 56.0, 58.0), "Start", Some("play"), Look::Primary) {
                    ev.push(UiEvent::Start);
                }
                if button(&mut p, &cx, R::new(28.0, quit_y - 10.0 - 44.0, w - 56.0, 44.0), "Connect to a server", Some("network"), Look::Plain) {
                    self.open_connect(cfg);
                }
                if button(&mut p, &cx, R::new(28.0, quit_y, half, 48.0), "Settings", Some("gear"), Look::Plain) {
                    self.open_settings(cfg);
                }
                if button(&mut p, &cx, R::new(28.0 + half + 10.0, quit_y, half, 48.0), "Quit", Some("power"), Look::Plain) {
                    ev.push(UiEvent::Quit);
                }
            }
            Screen::Connect(msg) => {
                p.card(R::new(0.0, 0.0, w, h), 28.0, BG_TOP, BG_BOT, Some((EDGE, 1.5)));
                if let Some(c) = self.anim.render((150.0 * scale) as u32) {
                    p.pixmap(&c, (w - 150.0) / 2.0, 6.0);
                }
                let t = "Connect to a server";
                let tw = p.title_width(t, 26.0);
                p.title((w - tw) / 2.0, 172.0, t, 26.0, AMBER);
                let blurb = "Use another PC's graphics card and model. On that PC, start Autumn Air with --server, then type its local network address here.";
                for (i, l) in self.fonts.wrap(blurb, 13.5, false, w - 64.0).iter().enumerate() {
                    let lw = p.width(&l.1, 13.5, false);
                    p.text((w - lw) / 2.0, 202.0 + i as f32 * 19.5, &l.1, 13.5, DIM, 1);
                }
                p.text(28.0, 308.0, "Server address", 13.0, DIM, 1);
                let field = R::new(28.0, 318.0, w - 56.0, 46.0);
                p.rrect(field, 12.0, INK, Some((AMBER, 1.5)));
                let submit = self.connect.apply(input);
                let inner = field.w - 28.0;
                if self.connect.text.is_empty() {
                    p.text(field.x + 14.0, field.y + field.h / 2.0 + 5.3, "192.168.1.20", 15.0, FAINT, 1);
                }
                let head: String = self.connect.text.chars().take(self.connect.at).collect();
                let hs = p.tail(&head, 15.0, inner - 4.0);
                let hw = p.width(&hs, 15.0, false);
                let rest: String = self.connect.text.chars().skip(self.connect.at).collect();
                let line = format!("{hs}{}", p.head(&rest, 15.0, inner - hw));
                p.text(field.x + 14.0, field.y + field.h / 2.0 + 5.3, &line, 15.0, CREAM, 1);
                if (self.t * 1.6) as i32 % 2 == 0 {
                    p.rrect(R::new(field.x + 14.0 + hw, field.y + 12.0, 2.0, 22.0), 1.0, AMBER, None);
                }
                if !msg.is_empty() {
                    self.callout(&mut p, 380.0, w, "Could not connect", &msg, None);
                }
                let by = h - 28.0 - 48.0;
                let half = (w - 56.0 - 10.0) / 2.0;
                if button(&mut p, &cx, R::new(28.0, by, half, 48.0), "Cancel", None, Look::Plain) || input.keys.contains(&Key::Escape) {
                    self.screen = Screen::Menu;
                }
                if button(&mut p, &cx, R::new(28.0 + half + 10.0, by, half, 48.0), "Connect", Some("network"), Look::Primary) || submit {
                    ev.push(UiEvent::Connect(self.connect.text.trim().to_string()));
                }
            }
            Screen::Loading => {
                p.card(R::new(0.0, 0.0, w, h), 28.0, BG_TOP, BG_BOT, Some((EDGE, 1.5)));
                if let Some(c) = self.anim.render((176.0 * scale) as u32) {
                    p.pixmap(&c, (w - 176.0) / 2.0, 4.0);
                }
                let t = "Waking up";
                let tw = p.title_width(t, 28.0);
                p.title((w - tw) / 2.0, 194.0, t, 28.0, AMBER);
                let remote = !info.server.is_empty();
                let t = info.loading_text.as_str();
                let now = if t.starts_with("loading") || t.starts_with("joining") {
                    2
                } else if t.starts_with("starting") || t.starts_with("asking") {
                    1
                } else {
                    0
                };
                let fixed = if remote { ["Reaching the server", "Asking for its model", "Joining the server"] } else { ["Preparing the model", "Starting the engine", "Loading it onto the GPU"] };
                for (i, label) in fixed.iter().enumerate() {
                    let y = 226.0 + i as f32 * 36.0;
                    let (mx, my) = (26.0 + 11.0, y + 11.0);
                    if i < now {
                        p.circle(mx, my, 11.0, GREEN, None);
                        p.icon("check", mx - 7.0, my - 7.0, 14.0, DARK, 3.2);
                        p.text(60.0, y + 16.0, label, 15.0, DIM, 1);
                    } else if i == now {
                        p.arc(mx, my, 9.5, self.t * 5.0, AMBER, 3.0);
                        let raw = cap(&info.loading_text.replace(" onto the GPU", ""));
                        let shown = if raw.is_empty() { label.to_string() } else { p.clip(&raw, 15.0, true, w - 60.0 - 26.0) };
                        p.text(60.0, y + 16.0, &shown, 15.0, CREAM, 2);
                    } else {
                        p.circle(mx, my, 10.0, [0, 0, 0, 0], Some(([205, 181, 150, 115], 2.0)));
                        p.text(60.0, y + 16.0, label, 15.0, FAINT, 1);
                    }
                }
                let secs = info.loading_secs as u32;
                let clock = format!("{}:{:02}", secs / 60, secs % 60);
                let by = h - 26.0 - 42.0;
                p.text(26.0, by + 26.0, &clock, 14.0, DIM, 1);
                if button(&mut p, &cx, R::new(w - 26.0 - 150.0, by, 150.0, 42.0), "Cancel", None, Look::Plain) {
                    ev.push(UiEvent::Stop);
                }
            }
            Screen::Running => {
                if let Some(c) = self.anim.render((140.0 * scale) as u32) {
                    p.pixmap(&c, -10.0, -4.0);
                }
                let (dot, word) = Self::status(info);
                let dot = if word == "problem" { cx.keep(dot) } else { dot };
                p.circle(w - 20.0, 22.0, 9.0, dot, Some((BG_BOT, 2.5)));
                if cx.clicked(R::new(0.0, 0.0, w, h)) {
                    ev.push(UiEvent::OpenPanel);
                }
            }
            Screen::Panel => {
                p.card(R::new(0.0, 0.0, w, h), 28.0, BG_TOP, BG_BOT, Some((EDGE, 1.5)));
                if let Some(c) = self.anim.render((104.0 * scale) as u32) {
                    p.pixmap(&c, 6.0, 4.0);
                }
                let (dot, word) = Self::status(info);
                let dot = if word == "problem" { cx.keep(dot) } else { dot };
                p.title(114.0, 46.0, "Autumn Air", 22.0, AMBER);
                let pw = pill(&mut p, 114.0, 56.0, word, Some(dot), true);
                if !info.server.is_empty() {
                    let shown = info.server.trim_end_matches(":18766");
                    let text = p.clip(&format!("on {shown}"), 13.0, false, w - 24.0 - 114.0 - pw - 8.0 - 24.0);
                    pill(&mut p, 114.0 + pw + 8.0, 56.0, &text, None, true);
                }
                // what the last steps cost
                let reads = info.prompt_tokens.saturating_sub(info.reused_tokens);
                let stats = [(format!("{:.1} s", info.step_ms as f32 / 1000.0), "a step"), (format!("{:.1}k", reads as f32 / 1000.0), "tokens read"), (format!("{:.1}k", info.reused_tokens as f32 / 1000.0), "reused")];
                let sw = (w - 48.0 - 16.0) / 3.0;
                for (i, (v, l)) in stats.iter().enumerate() {
                    let r = R::new(24.0 + i as f32 * (sw + 8.0), 106.0, sw, 53.0);
                    p.rrect(r, 12.0, TINT2, None);
                    p.text(r.x + 12.0, r.y + 27.0, v, 17.0, CREAM, 2);
                    p.text(r.x + 12.0, r.y + 43.0, l, 11.5, DIM, 1);
                }
                p.text(24.0, 190.0, "Tell Autumn something", 13.0, DIM, 1);
                let field = R::new(24.0, 200.0, w - 48.0 - 8.0 - 78.0, 46.0);
                p.rrect(field, 12.0, INK, Some((AMBER, 1.5)));
                let submit = self.chat.apply(input);
                let shown = if self.chat.text.is_empty() { "type here and press Enter".to_string() } else { self.chat.text.clone() };
                let col = if self.chat.text.is_empty() { FAINT } else { CREAM };
                let inner = field.w - 28.0;
                let head: String = self.chat.text.chars().take(self.chat.at).collect();
                let (draw, caret_x) = if self.chat.text.is_empty() {
                    (shown, 0.0)
                } else {
                    let hs = p.tail(&head, 15.0, inner - 4.0);
                    let rest: String = self.chat.text.chars().skip(self.chat.at).collect();
                    let hw = p.width(&hs, 15.0, false);
                    (format!("{hs}{}", p.head(&rest, 15.0, inner - hw)), hw)
                };
                p.text(field.x + 14.0, field.y + field.h / 2.0 + 5.3, &draw, 15.0, col, 1);
                if (self.t * 1.6) as i32 % 2 == 0 {
                    p.rrect(R::new(field.x + 14.0 + caret_x, field.y + 12.0, 2.0, 22.0), 1.0, AMBER, None);
                }
                if button(&mut p, &cx, R::new(w - 24.0 - 78.0, 200.0, 78.0, 46.0), "Send", None, Look::Primary) || submit {
                    let text = self.chat.text.trim().to_string();
                    if !text.is_empty() {
                        ev.push(UiEvent::SendText(text));
                    }
                    self.chat = Line::default();
                }
                // a problem, or that the screen is not being captured yet
                let note = if !info.error.is_empty() {
                    info.error.clone()
                } else if info.no_frames {
                    "no screen frames yet: capture is starting".into()
                } else {
                    String::new()
                };
                for (i, l) in self.fonts.wrap(&note, 12.5, false, w - 48.0).iter().take(2).enumerate() {
                    p.text(24.0, 268.0 + i as f32 * 16.0, &l.1, 12.5, WARN, 1);
                }
                let by = 296.0;
                let bw = (w - 48.0 - 16.0) / 3.0;
                if button(&mut p, &cx, R::new(24.0, by, bw, 44.0), if info.paused { "Resume" } else { "Pause" }, Some("pause"), Look::Plain) {
                    ev.push(UiEvent::Pause(!info.paused));
                }
                if button(&mut p, &cx, R::new(32.0 + bw, by, bw, 44.0), "Settings", Some("gear"), Look::Plain) {
                    self.open_settings(cfg);
                }
                if button(&mut p, &cx, R::new(40.0 + 2.0 * bw, by, bw, 44.0), "Stop", Some("stop"), Look::Danger) {
                    ev.push(UiEvent::Stop);
                }
                let hide = R::new(w / 2.0 - 70.0, by + 44.0 + 8.0, 140.0, 28.0);
                let hc = if cx.hover(hide) { CREAM } else { DIM };
                p.centered(hide, "Hide this panel", 13.0, hc, 1);
                if cx.clicked(hide) || input.keys.contains(&Key::Escape) {
                    ev.push(UiEvent::ClosePanel);
                }
            }
            Screen::Settings => self.draw_settings(&mut p, &cx, input, w, h, cfg, &mut ev),
        }
        // the blue colours are the autumn ones with red and blue swapped; the settings window shows the
        // colours being chosen at once
        if blue {
            for px in pm.data_mut().chunks_exact_mut(4) {
                px.swap(0, 2);
            }
        }
        (pm, ev)
    }

    /// An open drop-down list takes the click of this frame: a click on an entry picks it, any other
    /// click closes the list. Returns whether a click was taken.
    fn update_open(&mut self, input: &UiInput) -> bool {
        let Some(o) = self.open.take() else { return false };
        let mut taken = false;
        for c in input.clicks.iter().filter(|c| c.2 == 0) {
            taken = true;
            if o.list.has((c.0, c.1)) {
                let i = ((c.1 - o.list.y - 4.0) / o.item_h).floor();
                if i >= 0.0 && (i as usize) < o.shown {
                    self.picked = Some((o.id, o.first + i as usize));
                }
            }
        }
        if input.keys.contains(&Key::Escape) {
            taken = true;
        } else if !taken {
            self.open = Some(o);
        }
        taken
    }

    /// A drop-down: the closed box, which opens a list on a click. Returns the entry picked.
    #[allow(clippy::too_many_arguments)]
    fn select(&mut self, p: &mut P, cx: &Cx, r: R, id: u8, options: &[String], current: Option<usize>, empty: &str, pop: &mut Option<Pop>, win_h: f32) -> Option<usize> {
        let is_open = self.open.as_ref().is_some_and(|o| o.id == id);
        let hovered = cx.hover(r);
        p.rrect(r, 12.0, if hovered { [32, 22, 16, 255] } else { INK }, Some((if is_open { AMBER } else { EDGE_SOFT }, 1.0)));
        let label = current.and_then(|i| options.get(i).cloned()).unwrap_or_else(|| empty.to_string());
        let shown = p.clip(&label, 14.5, false, r.w - 28.0 - 24.0);
        p.text(r.x + 14.0, r.y + r.h / 2.0 + 5.1, &shown, 14.5, if current.is_some() { CREAM } else { FAINT }, 1);
        p.icon("chev", r.x + r.w - 14.0 - 18.0, r.y + (r.h - 18.0) / 2.0, 18.0, DIM, 2.0);
        if cx.clicked(r) && !options.is_empty() {
            let shown_n = options.len().min(8);
            let first = match current {
                Some(c) if options.len() > 8 => c.saturating_sub(3).min(options.len() - 8),
                _ => 0,
            };
            let item_h = 38.0;
            let lh = shown_n as f32 * item_h + 8.0;
            let lw = r.w.max(260.0);
            let below = r.y + r.h + 4.0;
            let y = if below + lh > win_h - 8.0 { (r.y - 4.0 - lh).max(4.0) } else { below };
            self.open = Some(Open { id, list: R::new(r.x + r.w - lw, y, lw, lh), item_h, first, shown: shown_n });
        }
        if let Some(o) = &self.open {
            if o.id == id {
                *pop = Some(Pop { open: o.clone(), options: options[o.first..(o.first + o.shown).min(options.len())].to_vec(), current: current.and_then(|c| c.checked_sub(o.first)) });
            }
        }
        match self.picked {
            Some((pid, i)) if pid == id => {
                self.picked = None;
                Some(i)
            }
            _ => None,
        }
    }

    /// a one line text field in a settings row: click to edit, Enter or a click elsewhere to finish
    fn text_field(&mut self, p: &mut P, cx: &Cx, input: &UiInput, r: R, f: Field, value: String) -> Option<String> {
        let editing = self.edit.as_ref().is_some_and(|e| e.field == f);
        p.rrect(r, 12.0, INK, Some((if editing { AMBER } else { EDGE_SOFT }, if editing { 1.5 } else { 1.0 })));
        let mut done = None;
        let inner = r.w - 28.0;
        if editing {
            let e = self.edit.as_mut().unwrap();
            let mut l = Line { text: std::mem::take(&mut e.text), at: e.at };
            let enter = l.apply(input);
            e.text = l.text;
            e.at = l.at;
            let head: String = e.text.chars().take(e.at).collect();
            let rest: String = e.text.chars().skip(e.at).collect();
            let hs = p.tail(&head, 14.0, inner - 4.0);
            let hw = p.width(&hs, 14.0, false);
            let line = format!("{hs}{}", p.head(&rest, 14.0, inner - hw));
            p.text(r.x + 14.0, r.y + r.h / 2.0 + 4.9, &line, 14.0, CREAM, 1);
            if (self.t * 1.6) as i32 % 2 == 0 {
                p.rrect(R::new(r.x + 14.0 + hw, r.y + 11.0, 1.5, r.h - 22.0), 0.7, AMBER, None);
            }
            if enter || input.clicks.iter().any(|c| !r.has((c.0, c.1))) {
                done = Some(e.text.trim().to_string());
            } else if input.keys.contains(&Key::Escape) {
                self.edit = None;
            }
        } else {
            let shown = p.tail(&value, 14.0, inner);
            p.text(r.x + 14.0, r.y + r.h / 2.0 + 4.9, if value.is_empty() { "click to set" } else { &shown }, 14.0, if value.is_empty() { FAINT } else { CREAM }, 1);
            if cx.clicked(r) {
                self.edit = Some(Edit { field: f, text: value.clone(), at: value.chars().count() });
            }
        }
        if done.is_some() {
            self.edit = None;
        }
        done
    }

    /// the Model tab while connected: the server's model, adapter, context and cards
    #[allow(clippy::too_many_arguments)]
    fn draw_server_model(&mut self, p: &mut P, cx: &Cx, input: &UiInput, x0: f32, right: f32, y0: f32, h: f32, pop: &mut Option<Pop>) {
        let view: ServerView = self.choices.server.as_ref().and_then(|pn| pn.view.clone()).unwrap_or_default();
        let Some(mut sd) = self.sdraft.take() else {
            let msg = self.choices.server.as_ref().map(|pn| if pn.error.is_empty() { "asking the server for its settings...".to_string() } else { pn.error.clone() }).unwrap_or_default();
            p.text(x0, y0 + 24.0, &msg, 14.0, if self.choices.server.as_ref().is_some_and(|pn| !pn.error.is_empty()) { WARN } else { DIM }, 1);
            return;
        };
        setrow(p, x0, right, y0, "AI model", "Models on the server PC.", DIM);
        let names: Vec<String> = view.models.iter().map(|m| m.label.clone()).collect();
        let cur = view.models.iter().position(|m| m.path == sd.model);
        let shown = if cur.is_none() { sd.model.rsplit('/').next().unwrap_or("").to_string() } else { String::new() };
        if let Some(i) = self.select(p, cx, control(right, y0, 330.0, 42.0), 3, &names, cur, &shown, pop, h) {
            sd.model = view.models[i].path.clone();
        }
        let y = y0 + ROW_H;
        setrow(p, x0, right, y, "LoRA", "Adapters on the server PC.", DIM);
        let mut names: Vec<String> = vec!["none".to_string()];
        names.extend(view.loras.iter().map(|m| m.label.clone()));
        let (cur, shown) = if sd.lora.is_empty() {
            (Some(0), "none".to_string())
        } else {
            match view.loras.iter().position(|m| m.path == sd.lora) {
                Some(i) => (Some(i + 1), String::new()),
                None => (None, format!("missing: {}", sd.lora.rsplit('/').next().unwrap_or(""))),
            }
        };
        if let Some(i) = self.select(p, cx, control(right, y, 330.0, 42.0), 9, &names, cur, &shown, pop, h) {
            sd.lora = if i == 0 { String::new() } else { view.loras[i - 1].path.clone() };
        }
        let y = y0 + 2.0 * ROW_H;
        setrow(p, x0, right, y, "Context size", "How much Autumn can keep in mind.", DIM);
        let sizes = [16384u32, 24576, 32768, 49152, 65536, 98304, 131072];
        let names: Vec<String> = sizes.iter().map(|s| format!("{s} tokens")).collect();
        let cur = sizes.iter().position(|s| *s == sd.context);
        if let Some(i) = self.select(p, cx, control(right, y, 260.0, 42.0), 6, &names, cur, &format!("{} tokens", sd.context), pop, h) {
            sd.context = sizes[i];
        }
        let y = y0 + 3.0 * ROW_H;
        setrow(p, x0, right, y, "KV cache type", "fp8 is the safe choice; fp4 saves memory.", DIM);
        let kv: Vec<String> = ["fp4", "fp8", "fp16"].iter().map(|s| s.to_string()).collect();
        let cur = kv.iter().position(|k| *k == sd.kv);
        if let Some(i) = seg(p, cx, right, y + ROW_H / 2.0 - 1.0, &kv, cur) {
            sd.kv = kv[i].clone();
        }
        let y = y0 + 4.0 * ROW_H;
        setrow(p, x0, right, y, "Graphics cards", &if view.cards.is_empty() { "auto, all, or numbers like 0,1.".to_string() } else { format!("auto, all, or numbers like 0,1 ({} on the server)", view.cards.len()) }, DIM);
        if let Some(v) = self.text_field(p, cx, input, control(right, y, 200.0, 42.0), Field::ServerGpus, sd.gpus.clone()) {
            if air_core::config::Gpus::parse(&v).is_ok() {
                sd.gpus = v;
            }
        }
        let y = y0 + 5.0 * ROW_H;
        setrow(p, x0, right, y, "Frames per step", "Each frame costs the server time: fewer is faster.", DIM);
        let fr = [0u32, 2, 4, 6, 8, 12];
        let names: Vec<String> = fr.iter().map(|f| if *f == 0 { "auto".to_string() } else { f.to_string() }).collect();
        let cur = fr.iter().position(|f| *f == sd.frames);
        if let Some(i) = seg(p, cx, right, y + ROW_H / 2.0 - 1.0, &names, cur) {
            sd.frames = fr[i];
        }
        self.sdraft = Some(sd);
    }

    /// the Backend tab while connected: what the server is doing, and the restart
    #[allow(clippy::too_many_arguments)]
    fn draw_server_pane(&mut self, p: &mut P, cx: &Cx, input: &UiInput, x0: f32, right: f32, y0: f32, h: f32, pop: &mut Option<Pop>, ev: &mut Vec<UiEvent>) {
        let pane = self.choices.server.clone().unwrap_or_default();
        let view = pane.view.clone().unwrap_or_default();
        let (status, tint) = match (view.status.as_str(), pane.view.is_some()) {
            (_, false) => (if pane.error.is_empty() { "Asking the server...".to_string() } else { pane.error.clone() }, if pane.error.is_empty() { DIM } else { WARN }),
            ("ready", _) => (format!("Running {}", view.running.model.rsplit('/').next().unwrap_or("")), GREEN),
            ("restarting", _) => (format!("Restarting, {} s", view.secs), AMBER),
            _ => ("The model is not running".to_string(), WARN),
        };
        let status = p.clip(&status, 14.0, false, right - x0 - 230.0);
        setrow(p, x0, right, y0, "Server", &status, tint);
        let busy = view.status == "restarting" || pane.busy;
        let label = if busy { "Restarting..." } else { "Restart server" };
        if button(p, cx, control(right, y0, 200.0, 42.0), label, None, if busy { Look::Plain } else { Look::Primary }) && !busy {
            if let Some(sd) = self.sdraft.clone() {
                ev.push(UiEvent::ServerRestart(sd));
            }
        }
        // below: what it is doing, and whether it runs what is saved
        let top = y0 + ROW_H + 14.0;
        let mut lines: Vec<(String, [u8; 4])> = vec![];
        match view.status.as_str() {
            "restarting" if !view.detail.is_empty() => lines.push((view.detail.clone(), DIM)),
            "failed" => lines.push((view.detail.clone(), WARN)),
            _ => {}
        }
        if let (Some(sd), true) = (&self.sdraft, pane.view.is_some()) {
            if *sd != view.running {
                lines.push(("These settings are not what the server runs: restart it to apply them.".to_string(), GOLD));
            }
        }
        if !pane.error.is_empty() && pane.view.is_some() {
            lines.push((pane.error.clone(), WARN));
        }
        let mut y = top + 12.0;
        for (t, col) in &lines {
            for l in self.fonts.wrap(t, 13.0, false, right - x0).iter().take(3) {
                p.text(x0, y, &l.1, 13.0, *col, 1);
                y += 17.0;
            }
        }
        let y = y0 + ROW_H + 14.0 + 70.0;
        setrow(p, x0, right, y, "Layer split", "auto, or the first layer of each later card: 17,34.", DIM);
        if let Some(mut sd) = self.sdraft.take() {
            if let Some(v) = self.text_field(p, cx, input, control(right, y, 200.0, 42.0), Field::ServerSplit, sd.layer_split.clone()) {
                if !v.is_empty() {
                    sd.layer_split = v;
                }
            }
            let y = y + ROW_H;
            setrow(p, x0, right, y, "Prompt chunk", "Prompt tokens read at a time; bigger is faster.", DIM);
            let chunks = ["auto", "256", "1024", "2048", "4096", "8192"];
            let names: Vec<String> = chunks.iter().map(|s| s.to_string()).collect();
            let cur = chunks.iter().position(|c| *c == sd.prefill);
            if let Some(i) = self.select(p, cx, control(right, y, 200.0, 42.0), 22, &names, cur, &sd.prefill.clone(), pop, h) {
                sd.prefill = chunks[i].to_string();
            }
            let y = y + ROW_H;
            setrow(p, x0, right, y, "Words guessed ahead", "Qwen4 drafting; Gemma 4 uses its drafter file.", DIM);
            let ds: Vec<String> = (0..=4).map(|d| d.to_string()).collect();
            let cur = ds.iter().position(|d| d.parse::<u32>().ok() == Some(sd.draft));
            if let Some(i) = seg(p, cx, right, y + ROW_H / 2.0 - 1.0, &ds, cur) {
                sd.draft = i as u32;
            }
            self.sdraft = Some(sd);
        }
        // the cards the server has
        let mut yy = y + 3.0 * ROW_H + 26.0;
        if !view.cards.is_empty() {
            p.text(x0, yy, "Graphics cards on the server", 13.5, CREAM, 2);
            for c in &view.cards {
                yy += 21.0;
                p.text(x0, yy, &format!("{}   {}   {:.0} GB", c.index, c.name, c.mib as f32 / 1024.0), 13.0, DIM, 1);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_settings(&mut self, p: &mut P, cx: &Cx, input: &UiInput, w: f32, h: f32, cfg: &Config, ev: &mut Vec<UiEvent>) {
        p.card(R::new(0.0, 0.0, w, h), 28.0, BG_TOP, BG_BOT, Some((EDGE, 1.5)));
        let side = 230.0;
        p.rrect(R::new(side, 20.0, 1.0, h - 40.0), 0.0, LINE_STRONG, None);
        let st = self.choices.strata.clone();
        let backend_flag = self.choices.server.is_none() && matches!(st.state, SetupState::UpdateAvailable(_) | SetupState::NotInstalled | SetupState::NotBuilt | SetupState::Failed(_) | SetupState::Working(_));

        // the sidebar: the tabs
        p.title(26.0, 46.0, "Settings", 24.0, AMBER);
        for (i, (ic, name, _)) in TABS.iter().enumerate() {
            let r = R::new(14.0, 62.0 + i as f32 * 45.0, side - 28.0, 41.0);
            let on = self.tab == i;
            if on {
                p.rrect(r, 12.0, AMBER, None);
            } else if cx.hover(r) {
                p.rrect(r, 12.0, TINT, None);
            }
            p.icon(ic, r.x + 12.0, r.y + 11.0, 19.0, if on { DARK } else { DIM }, 2.1);
            let name = if i == TAB_BACKEND && self.choices.server.is_some() { &"Server" } else { name };
            p.text(r.x + 43.0, r.y + 26.0, name, 15.0, if on { DARK } else { CREAM }, if on { 2 } else { 1 });
            if i == TAB_BACKEND && backend_flag {
                p.circle(r.x + r.w - 16.0, r.y + 20.5, 4.0, if matches!(st.state, SetupState::Working(_)) { AMBER } else { GOLD }, None);
            }
            if cx.clicked(r) {
                self.tab = i;
                self.edit = None;
                self.open = None;
            }
        }
        // the sidebar's card: a new version of the backend, or the install that is running
        let card = if self.choices.server.is_some() { None } else { match &st.state {
            SetupState::UpdateAvailable(n) => Some((format!("{n} new change{} {} ready", if *n == 1 { "" } else { "s" }, if *n == 1 { "is" } else { "are" }), 131.0)),
            SetupState::Working(_) => Some((st.step.clone(), 101.0)),
            _ => None,
        } };
        if let Some((text, ch)) = card {
            let r = R::new(14.0, h - 22.0 - ch, side - 28.0, ch);
            p.rrect(r, 16.0, TINT2, Some((LINE_STRONG, 1.0)));
            p.text(r.x + 14.0, r.y + 27.0, "Strata backend", 13.0, CREAM, 2);
            p.circle(r.x + 18.0, r.y + 45.0, 4.0, if matches!(st.state, SetupState::Working(_)) { AMBER } else { GOLD }, None);
            for (i, l) in self.fonts.wrap(&text, 12.5, false, r.w - 28.0 - 14.0).iter().take(2).enumerate() {
                p.text(r.x + 14.0 + 14.0, r.y + 49.0 + i as f32 * 16.5, &l.1, 12.5, DIM, 1);
            }
            if matches!(st.state, SetupState::Working(_)) {
                let bar = R::new(r.x + 14.0, r.y + r.h - 14.0 - 6.0, r.w - 28.0, 6.0);
                p.rrect(bar, 3.0, [90, 74, 62, 255], None);
                p.rrect(R::new(bar.x, bar.y, (bar.w * st.progress).max(6.0), bar.h), 3.0, AMBER, None);
                if cx.clicked(r) {
                    self.tab = TAB_BACKEND;
                }
            } else if button(p, cx, R::new(r.x + 14.0, r.y + r.h - 14.0 - 36.0, r.w - 28.0, 36.0), "Update", None, Look::Primary) {
                ev.push(UiEvent::Strata(SetupOp::Update));
            }
        }

        // the body: the tab's name, then its rows
        let x0 = side + 32.0;
        let right = w - 32.0;
        // connected to a server: the Model and Backend tabs are that server's
        let pane = self.choices.server.clone();
        if let Some(pn) = &pane {
            if self.sdraft.is_none() {
                self.sdraft = pn.view.as_ref().map(|v| v.settings.clone());
            }
        }
        let remote = pane.is_some() && (self.tab == 1 || self.tab == TAB_BACKEND);
        let (title, sub) = match (&pane, self.tab) {
            (Some(pn), 1) => ("Model", format!("The mind behind Autumn, running on {}.", pn.address)),
            (Some(pn), TAB_BACKEND) => ("Server", format!("The PC that runs the model: {}.", pn.address)),
            _ => (TABS[self.tab].1, TABS[self.tab].2.to_string()),
        };
        p.title(x0, 54.0, title, 28.0, CREAM);
        p.text(x0, 80.0, &sub, 14.0, DIM, 1);
        let y0 = 98.0;
        let mut pop: Option<Pop> = None;
        let mut rescan = false;
        match self.tab {
            0 => {
                setrow(p, x0, right, y0, "Companion", "Who floats on your screen.", DIM);
                let ids: Vec<String> = COMPANION_IDS.iter().map(|s| s.to_string()).collect();
                let names: Vec<String> = ids.iter().map(|s| cap(s)).collect();
                let cur = ids.iter().position(|i| *i == self.draft.companion);
                if let Some(i) = self.select(p, cx, control(right, y0, 260.0, 42.0), 1, &names, cur, "choose", &mut pop, h) {
                    self.draft.companion = ids[i].clone();
                    self.anim = CompanionAnim::new(&self.draft.companion);
                }
                let y = y0 + ROW_H;
                setrow(p, x0, right, y, "Cursor", "The pointer Autumn moves for you.", DIM);
                let ids: Vec<String> = CURSOR_IDS.iter().map(|s| s.to_string()).collect();
                let names: Vec<String> = ids.iter().map(|s| cap(s)).collect();
                let cur = ids.iter().position(|i| *i == self.draft.cursor);
                if let Some(i) = self.select(p, cx, control(right, y, 260.0, 42.0), 2, &names, cur, "choose", &mut pop, h) {
                    self.draft.cursor = ids[i].clone();
                }
                let y = y0 + 2.0 * ROW_H;
                setrow(p, x0, right, y, "Colours", "Autumn is amber on bark; blue is its mirror.", DIM);
                let themes: Vec<String> = vec!["Autumn".into(), "Blue".into()];
                let cur = Some(if self.draft.theme == "blue" { 1 } else { 0 });
                if let Some(i) = seg(p, cx, right, y + ROW_H / 2.0 - 1.0, &themes, cur) {
                    self.draft.theme = if i == 1 { "blue".into() } else { "autumn".into() };
                }
                // the companion as it will look, alive
                if let Some(c) = self.anim.render((200.0 * p.s) as u32) {
                    p.pixmap(&c, x0 + (right - x0 - 200.0) / 2.0, y0 + 3.0 * ROW_H + 4.0);
                }
            }
            1 if remote => self.draw_server_model(p, cx, input, x0, right, y0, h, &mut pop),
            1 => {
                setrow(p, x0, right, y0, "AI model", "A Qwen3.5, Qwen4 or Gemma 4 model with its vision file.", DIM);
                let names: Vec<String> = self.choices.models.iter().map(|m| m.label()).collect();
                let cur = self.draft.model.path.as_ref().and_then(|pth| self.choices.models.iter().position(|m| &m.path == pth));
                let empty = if names.is_empty() { "none found: set a model folder below" } else { "choose a model" };
                if let Some(i) = self.select(p, cx, control(right, y0, 330.0, 42.0), 3, &names, cur, empty, &mut pop, h) {
                    self.draft.model.path = Some(self.choices.models[i].path.clone());
                }
                let y = y0 + ROW_H;
                setrow(p, x0, right, y, "LoRA", "Loaded with the model (Qwen4, Gemma 4).", DIM);
                let mut names: Vec<String> = vec!["none".to_string()];
                names.extend(self.choices.loras.iter().map(|m| gguf::lora_label(&m.path)));
                let (cur, shown) = match &self.draft.model.lora {
                    None => (Some(0), "none".to_string()),
                    Some(pth) => match self.choices.loras.iter().position(|m| &m.path == pth) {
                        Some(i) => (Some(i + 1), String::new()),
                        None => (None, format!("missing: {}", gguf::lora_label(pth))),
                    },
                };
                if let Some(i) = self.select(p, cx, control(right, y, 330.0, 42.0), 9, &names, cur, &shown, &mut pop, h) {
                    self.draft.model.lora = if i == 0 { None } else { Some(self.choices.loras[i - 1].path.clone()) };
                }
                let y = y0 + 2.0 * ROW_H;
                setrow(p, x0, right, y, "Context size", "How much Autumn can keep in mind.", DIM);
                let sizes = [16384u32, 24576, 32768, 49152, 65536, 98304, 131072];
                let names: Vec<String> = sizes.iter().map(|s| format!("{s} tokens")).collect();
                let cur = sizes.iter().position(|s| *s == self.draft.strata.context);
                if let Some(i) = self.select(p, cx, control(right, y, 260.0, 42.0), 6, &names, cur, &format!("{} tokens", self.draft.strata.context), &mut pop, h) {
                    self.draft.strata.context = sizes[i];
                }
                let y = y0 + 3.0 * ROW_H;
                setrow(p, x0, right, y, "KV cache type", "fp8 is the safe choice; fp4 saves memory.", DIM);
                let kv: Vec<String> = ["fp4", "fp8", "fp16"].iter().map(|s| s.to_string()).collect();
                let cur = kv.iter().position(|k| *k == self.draft.strata.kv);
                if let Some(i) = seg(p, cx, right, y + ROW_H / 2.0 - 1.0, &kv, cur) {
                    self.draft.strata.kv = kv[i].clone();
                }
                let y = y0 + 4.0 * ROW_H;
                setrow(p, x0, right, y, "Requests kept in memory", "Older steps are dropped past this.", DIM);
                let keep = [25usize, 50, 100, 200];
                let names: Vec<String> = keep.iter().map(|k| k.to_string()).collect();
                let cur = keep.iter().position(|k| *k == self.draft.agent.history_requests);
                if let Some(i) = seg(p, cx, right, y + ROW_H / 2.0 - 1.0, &names, cur) {
                    self.draft.agent.history_requests = keep[i];
                }
                let y = y0 + 5.0 * ROW_H;
                setrow(p, x0, right, y, "Model folder", "Where Autumn looks for model files.", DIM);
                let dir = self.draft.model.dirs.first().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
                if let Some(v) = self.text_field(p, cx, input, control(right, y, 330.0, 42.0), Field::ModelDir, dir) {
                    self.draft.model.dirs = if v.is_empty() { vec![] } else { vec![v.into()] };
                    rescan = true;
                }
                let y = y0 + 6.0 * ROW_H;
                setrow(p, x0, right, y, "LoRA folder", "Where Autumn looks for adapters.", DIM);
                let dir = self.draft.model.lora_dirs.first().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
                if let Some(v) = self.text_field(p, cx, input, control(right, y, 330.0, 42.0), Field::LoraDir, dir) {
                    self.draft.model.lora_dirs = if v.is_empty() { vec![] } else { vec![v.into()] };
                    rescan = true;
                }
            }
            2 => {
                setrow(p, x0, right, y0, "Screen", "The monitor Autumn watches and works on.", DIM);
                let cur_name = if !self.draft.monitor.is_empty() { self.draft.monitor.clone() } else if !self.choices.current_output.is_empty() { self.choices.current_output.clone() } else { self.choices.outputs.first().cloned().unwrap_or_else(|| "first".into()) };
                let outs = self.choices.outputs.clone();
                let cur = outs.iter().position(|o| *o == cur_name);
                if let Some(i) = self.select(p, cx, control(right, y0, 260.0, 42.0), 4, &outs, cur, &cur_name, &mut pop, h) {
                    self.draft.monitor = outs[i].clone();
                }
                let y = y0 + ROW_H;
                setrow(p, x0, right, y, "Frames per second", "More frames follow quick motion.", DIM);
                let mut fps = vec![12u32, 15, 20, 24, 30, 48, 60];
                if !fps.contains(&self.draft.video.fps) {
                    fps.push(self.draft.video.fps);
                    fps.sort();
                }
                let names: Vec<String> = fps.iter().map(|f| f.to_string()).collect();
                let cur = fps.iter().position(|f| *f == self.draft.video.fps);
                if let Some(i) = seg(p, cx, right, y + ROW_H / 2.0 - 1.0, &names, cur) {
                    self.draft.video.fps = fps[i];
                }
                let y = y0 + 2.0 * ROW_H;
                setrow(p, x0, right, y, "Video size", "The picture the model reads.", DIM);
                let sides = [0u32, 1280, 960, 768, 640, 512, 384];
                let names: Vec<String> = sides.iter().map(|s| if *s == 0 { "Same as the screen".to_string() } else { format!("{s} px (longest side)") }).collect();
                let cur = sides.iter().position(|s| *s == self.draft.video.max_side);
                if let Some(i) = self.select(p, cx, control(right, y, 260.0, 42.0), 5, &names, cur, &format!("{} px", self.draft.video.max_side), &mut pop, h) {
                    self.draft.video.max_side = sides[i];
                }
                let y = y0 + 3.0 * ROW_H;
                setrow(p, x0, right, y, "Make the video on the GPU", "Uses the graphics card to make the frames.", DIM);
                if toggle(p, cx, right, y + ROW_H / 2.0 - 1.0, self.draft.video.gpu) {
                    self.draft.video.gpu = !self.draft.video.gpu;
                }
                let y = y0 + 4.0 * ROW_H;
                setrow(p, x0, right, y, "Send the screen as", "Screenshots: one picture a step, like Natter.", DIM);
                let modes = ["Video".to_string(), "Screenshots".to_string()];
                let cur = Some(if self.draft.video.mode == air_core::config::VideoMode::Screenshots { 1 } else { 0 });
                if let Some(i) = seg(p, cx, right, y + ROW_H / 2.0 - 1.0, &modes, cur) {
                    self.draft.video.mode = if i == 1 { air_core::config::VideoMode::Screenshots } else { air_core::config::VideoMode::Video };
                }
            }
            3 => {
                setrow(p, x0, right, y0, "Speech to text", "Whisper listens on the CPU.", DIM);
                if toggle(p, cx, right, y0 + ROW_H / 2.0 - 1.0, self.draft.speech.enabled) {
                    self.draft.speech.enabled = !self.draft.speech.enabled;
                }
                let y = y0 + ROW_H;
                setrow(p, x0, right, y, "Whisper model", "Bigger models hear better and run slower.", DIM);
                let models: Vec<String> = ["tiny.en", "base.en", "small.en", "tiny", "base", "small"].iter().map(|s| s.to_string()).collect();
                let cur = models.iter().position(|m| *m == self.draft.speech.model);
                if let Some(i) = self.select(p, cx, control(right, y, 260.0, 42.0), 7, &models, cur, &self.draft.speech.model.clone(), &mut pop, h) {
                    self.draft.speech.model = models[i].clone();
                }
                let y = y0 + 2.0 * ROW_H;
                setrow(p, x0, right, y, "Microphone", "Which input Autumn listens to.", DIM);
                let mut mics = vec!["default".to_string()];
                mics.extend(self.choices.mics.iter().cloned());
                let curm = if self.draft.speech.microphone.is_empty() { "default".to_string() } else { self.draft.speech.microphone.clone() };
                let cur = mics.iter().position(|m| *m == curm);
                if let Some(i) = self.select(p, cx, control(right, y, 330.0, 42.0), 8, &mics, cur, &curm, &mut pop, h) {
                    self.draft.speech.microphone = if mics[i] == "default" { String::new() } else { mics[i].clone() };
                }
            }
            4 => {
                if pane.is_some() {
                    // this one is the client's own, and the Model tab shows the server's
                    let y = y0 + 2.0 * ROW_H;
                    setrow(p, x0, right, y, "Requests kept in memory", "Older steps are dropped past this.", DIM);
                    let keep = [25usize, 50, 100, 200];
                    let names: Vec<String> = keep.iter().map(|k| k.to_string()).collect();
                    let cur = keep.iter().position(|k| *k == self.draft.agent.history_requests);
                    if let Some(i) = seg(p, cx, right, y + ROW_H / 2.0 - 1.0, &names, cur) {
                        self.draft.agent.history_requests = keep[i];
                    }
                }
                setrow(p, x0, right, y0, "Let Autumn click and type", "Without it Autumn can only look and draw.", DIM);
                if toggle(p, cx, right, y0 + ROW_H / 2.0 - 1.0, self.draft.agent.allow_input) {
                    self.draft.agent.allow_input = !self.draft.agent.allow_input;
                }
                let y = y0 + ROW_H;
                setrow(p, x0, right, y, "Box behind the agent's text", "A backing panel so written text is easy to read.", DIM);
                if toggle(p, cx, right, y + ROW_H / 2.0 - 1.0, self.draft.agent.text_frame) {
                    self.draft.agent.text_frame = !self.draft.agent.text_frame;
                }
            }
            _ if remote => self.draw_server_pane(p, cx, input, x0, right, y0, h, &mut pop, ev),
            _ => {
                // strata-autumn-edition: install, check for updates, update
                let working = matches!(st.state, SetupState::Working(_));
                let (status, tint, label, op, look): (String, [u8; 4], &str, Option<SetupOp>, Look) = match &st.state {
                    SetupState::NotInstalled => ("Not installed".into(), WARN, "Install", Some(SetupOp::Install), Look::Primary),
                    SetupState::NotBuilt => ("Not built yet".into(), WARN, "Build it", Some(SetupOp::Install), Look::Primary),
                    SetupState::Installed => (format!("Installed, {}", st.version), DIM, "Check for updates", Some(SetupOp::Check), Look::Plain),
                    SetupState::Checking => ("Asking GitHub...".into(), DIM, "", None, Look::Plain),
                    SetupState::UpToDate => (format!("Up to date, {}", st.version), GREEN, "Check again", Some(SetupOp::Check), Look::Plain),
                    SetupState::UpdateAvailable(n) => (format!("{n} new change{} available", if *n == 1 { "" } else { "s" }), GOLD, "Update", Some(SetupOp::Update), Look::Primary),
                    SetupState::Working(o) => (if *o == SetupOp::Update { "Updating..." } else { "Installing..." }.into(), AMBER, if *o == SetupOp::Update { "Stop updating" } else { "Stop installing" }, Some(SetupOp::Cancel), Look::Danger),
                    SetupState::Failed(_) => ("Did not work".into(), WARN, "Try again", match &st.state { SetupState::Failed(o) => Some(*o), _ => None }, Look::Plain),
                };
                setrow(p, x0, right, y0, "strata-autumn-edition", &status, tint);
                if let Some(o) = op {
                    if button(p, cx, control(right, y0, 200.0, 42.0), label, None, look) {
                        ev.push(UiEvent::Strata(o));
                    }
                }
                // below: progress while it works, the reason when it did not, else where it is
                let top = y0 + ROW_H + 14.0;
                if working {
                    let secs = st.secs as u32;
                    p.text(x0, top + 12.0, &st.step, 13.5, CREAM, 1);
                    let clock = format!("{}:{:02}", secs / 60, secs % 60);
                    let cw = p.width(&clock, 13.5, false);
                    p.text(right - cw, top + 12.0, &clock, 13.5, DIM, 1);
                    let bar = R::new(x0, top + 22.0, right - x0, 8.0);
                    p.rrect(bar, 4.0, [90, 74, 62, 255], None);
                    p.rrect(R::new(bar.x, bar.y, (bar.w * st.progress).max(8.0), bar.h), 4.0, AMBER, None);
                    let tail: String = st.detail.chars().take(110).collect();
                    let tail = p.clip(&tail, 12.0, false, right - x0);
                    p.text(x0, top + 48.0, &tail, 12.0, DIM, 1);
                } else {
                    let (text, col) = match &st.state {
                        SetupState::Failed(_) => (st.detail.clone(), WARN),
                        SetupState::NotInstalled => ("Downloads strata-autumn-edition (about 230 MB) into the Autumn Air folder and compiles it for your graphics card. Needs git, the CUDA toolkit, g++ and Python 3.10 or newer; takes 5 to 30 minutes.".to_string(), DIM),
                        _ if !st.detail.is_empty() => (st.detail.clone(), DIM),
                        _ => (st.root.as_ref().map(|r| format!("in {}", r.display())).unwrap_or_default(), DIM),
                    };
                    for (i, l) in self.fonts.wrap(&text, 13.0, false, right - x0).iter().take(3).enumerate() {
                        p.text(x0, top + 12.0 + i as f32 * 17.0, &l.1, 13.0, col, 1);
                    }
                }
                let y = y0 + ROW_H + 14.0 + 70.0;
                setrow(p, x0, right, y, "strata-autumn-edition folder", "Where the engine lives.", DIM);
                let root = self.draft.strata.root.as_ref().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
                if let Some(v) = self.text_field(p, cx, input, control(right, y, 330.0, 42.0), Field::StrataRoot, root) {
                    self.draft.strata.root = if v.is_empty() { None } else { Some(v.into()) };
                }
            }
        }
        if rescan {
            ev.push(UiEvent::Rescan(Box::new(self.draft.clone())));
        }

        // the footer
        let by = h - 22.0 - 46.0;
        p.text(x0, by + 28.0, if pane.is_some() { "kept on the server; restart it to apply" } else { "changes apply to the next Start" }, 13.0, DIM, 1);
        if button(p, cx, R::new(right - 150.0 - 12.0 - 130.0, by, 130.0, 46.0), "Cancel", None, Look::Plain) {
            self.screen = self.before_settings.clone();
            self.edit = None;
            self.open = None;
            self.anim = CompanionAnim::new(&cfg.companion);
        }
        if button(p, cx, R::new(right - 150.0, by, 150.0, 46.0), "Save", None, Look::Primary) {
            ev.push(UiEvent::SaveSettings(Box::new(self.draft.clone())));
            if let (Some(sd), Some(v)) = (&self.sdraft, pane.as_ref().and_then(|pn| pn.view.as_ref())) {
                if *sd != v.settings {
                    ev.push(UiEvent::ServerSave(sd.clone()));
                }
            }
            // a message about the old settings (no model, ...) does not stay on the menu
            self.screen = if matches!(self.before_settings, Screen::Error(_)) { Screen::Menu } else { self.before_settings.clone() };
            self.edit = None;
            self.open = None;
        }

        // the open drop-down list, on top of everything
        if let Some(pop) = pop {
            let o = &pop.open;
            p.rrect(R::new(o.list.x + 2.0, o.list.y + 5.0, o.list.w, o.list.h), 12.0, [0, 0, 0, 90], None);
            p.rrect(o.list, 12.0, [27, 18, 13, 255], Some((EDGE, 1.2)));
            for (i, opt) in pop.options.iter().enumerate() {
                let item = R::new(o.list.x + 4.0, o.list.y + 4.0 + i as f32 * o.item_h, o.list.w - 8.0, o.item_h);
                let on = pop.current == Some(i);
                let hov = input.pointer.is_some_and(|q| item.has(q));
                if hov {
                    p.rrect(item, 8.0, [242, 163, 58, 56], None);
                }
                let shown = p.clip(opt, 14.5, on, item.w - 28.0 - 24.0);
                p.text(item.x + 12.0, item.y + item.h / 2.0 + 5.1, &shown, 14.5, if on { AMBER } else { CREAM }, if on { 2 } else { 1 });
                if on {
                    p.icon("check", item.x + item.w - 12.0 - 16.0, item.y + (item.h - 16.0) / 2.0, 16.0, AMBER, 2.6);
                }
            }
        }
    }
}
