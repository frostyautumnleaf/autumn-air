//! The companion's own windows: the first menu (the companion in the middle of the screen with Start
//! and Settings), the settings, the loading screen, the small companion that floats at the top while
//! the agent runs, and the panel that opens when it is clicked.
//!
//! Immediate mode: every frame draws all widgets and returns what was clicked.
use crate::art::{COMPANION_IDS, CURSOR_IDS, CompanionAnim, Mood};
use crate::font::Fonts;
use crate::render::rrect_path;
use air_core::agent::AgentState;
use air_core::config::Config;
use air_core::gguf::ModelInfo;
use air_core::strata_setup::{Op as SetupOp, Snapshot as SetupSnapshot, State as SetupState};
use resvg::tiny_skia::{self as sk, Color, FillRule, Paint, Pixmap, PixmapPaint, Transform};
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
}

#[derive(Default, Clone)]
pub struct Choices {
    pub models: Vec<ModelInfo>,
    pub outputs: Vec<String>,
    /// the monitor the companion is on now
    pub current_output: String,
    pub mics: Vec<String>,
    /// strata-autumn-edition: installed or not, new changes, and the progress of an install
    pub strata: SetupSnapshot,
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

const BG: [u8; 4] = [36, 23, 16, 255];
const EDGE: [u8; 4] = [242, 163, 58, 215];
const CREAM: [u8; 4] = [255, 241, 214, 255];
const DIM: [u8; 4] = [208, 182, 150, 255];
const AMBER: [u8; 4] = [242, 163, 58, 255];
const DARK: [u8; 4] = [43, 26, 18, 255];
const CRIMSON: [u8; 4] = [178, 52, 36, 255];
const WARN: [u8; 4] = [255, 170, 120, 255];

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Primary,
    Plain,
    Danger,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Field {
    ModelDir,
    StrataRoot,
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

pub struct Ui {
    fonts: Rc<Fonts>,
    anim: CompanionAnim,
    pub screen: Screen,
    before_settings: Screen,
    pub draft: Config,
    pub choices: Choices,
    edit: Option<Edit>,
    chat: Line,
    t: f32,
    /// the monitor in logical pixels: a window that is bigger shrinks to fit
    pub screen_px: (f32, f32),
}

fn cycle<T: Clone + PartialEq>(opts: &[T], cur: &T, dir: i32) -> T {
    if opts.is_empty() {
        return cur.clone();
    }
    let i = opts.iter().position(|o| o == cur).unwrap_or(0) as i32;
    opts[((i + dir).rem_euclid(opts.len() as i32)) as usize].clone()
}

struct P<'a> {
    pm: &'a mut Pixmap,
    s: f32,
    fonts: &'a Fonts,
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
            self.pm.fill_path(&p, &Self::paint(fill), FillRule::Winding, Transform::identity(), None);
            if let Some((c, w)) = edge {
                self.pm.stroke_path(&p, &Self::paint(c), &sk::Stroke { width: w * s, ..Default::default() }, Transform::identity(), None);
            }
        }
    }
    fn text(&mut self, x: f32, baseline: f32, t: &str, px: f32, c: [u8; 4], weight: u8) {
        self.fonts.draw(self.pm, x * self.s, baseline * self.s, t, px * self.s, c, weight);
    }
    fn width(&self, t: &str, px: f32, bold: bool) -> f32 {
        self.fonts.measure(t, px, bold)
    }
    fn centered(&mut self, r: R, t: &str, px: f32, c: [u8; 4], weight: u8) {
        let w = self.width(t, px, weight >= 2);
        self.text(r.x + (r.w - w) / 2.0, r.y + r.h / 2.0 + px * 0.35, t, px, c, weight);
    }
    fn pixmap(&mut self, pm: &Pixmap, x: f32, y: f32) {
        self.pm.draw_pixmap((x * self.s) as i32, (y * self.s) as i32, pm.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
}

impl Ui {
    pub fn new(fonts: Rc<Fonts>, cfg: &Config) -> Ui {
        Ui { fonts, anim: CompanionAnim::new(&cfg.companion), screen: Screen::Menu, before_settings: Screen::Menu, draft: cfg.clone(), choices: Choices::default(), edit: None, chat: Line::default(), t: 0.0, screen_px: (1920.0, 1080.0) }
    }

    pub fn set_companion(&mut self, id: &str) {
        if self.anim.id != id {
            self.anim = CompanionAnim::new(id);
        }
    }

    /// logical size of the window for the screen
    /// how much smaller than its natural size the window is drawn so that it fits the monitor
    fn fit(&self) -> f32 {
        let (w, h) = self.natural();
        ((self.screen_px.0 * 0.96 / w as f32).min(self.screen_px.1 * 0.94 / h as f32)).min(1.0).max(0.4)
    }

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
            Screen::Menu => (460, 560),
            Screen::Settings => (800, 958),
            Screen::Loading => (420, 340),
            Screen::Running => (176, 176),
            Screen::Panel => (420, 366),
            Screen::Error(e) => (460, 568 + 17 * self.error_lines(e).len() as u32),
        }
    }

    /// the words of an error, wrapped to the width of the menu (at most eight lines)
    fn error_lines(&self, e: &str) -> Vec<String> {
        self.fonts.wrap(e, 13.0, false, 400.0).into_iter().take(8).map(|l| l.1).collect()
    }

    pub fn wants_keyboard(&self) -> bool {
        matches!(self.screen, Screen::Panel | Screen::Settings)
    }

    pub fn open_settings(&mut self, cfg: &Config) {
        if self.screen != Screen::Settings {
            self.before_settings = self.screen.clone();
        }
        self.draft = cfg.clone();
        self.edit = None;
        self.screen = Screen::Settings;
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
        let fonts = self.fonts.clone();
        let mut p = P { pm: &mut pm, s: scale, fonts: &fonts };
        let (w, h) = (w as f32, h as f32);
        let ptr = input.pointer;
        let clicked = |r: R| input.clicks.iter().any(|c| c.2 == 0 && r.has((c.0, c.1)));
        let hover = |r: R| ptr.is_some_and(|q| r.has(q));
        let button = |p: &mut P, r: R, label: &str, look: Look| -> bool {
            let (fill, text) = match look {
                Look::Primary => (AMBER, DARK),
                Look::Plain => ([255, 241, 214, 26], CREAM),
                Look::Danger => (CRIMSON, CREAM),
            };
            let mut fill = fill;
            if hover(r) {
                for k in 0..3 {
                    fill[k] = (fill[k] as u32 + 38).min(255) as u8;
                }
                fill[3] = fill[3].saturating_add(30);
            }
            p.rrect(r, 12.0, fill, if look == Look::Plain { Some(([242, 163, 58, 170], 1.4)) } else { None });
            p.centered(r, label, 17.0, text, 2);
            clicked(r)
        };

        match self.screen.clone() {
            Screen::Menu | Screen::Error(_) => {
                p.rrect(R::new(0.0, 0.0, w, h), 24.0, BG, Some((EDGE, 2.0)));
                if let Some(c) = self.anim.render((250.0 * scale) as u32) {
                    p.pixmap(&c, (w - 250.0) / 2.0, 10.0);
                }
                let title = "Autumn Air";
                let tw = p.width(title, 34.0, true);
                p.text((w - tw) / 2.0, 296.0, title, 34.0, AMBER, 2);
                let model = match &cfg.model.path {
                    Some(m) => format!("model: {}", m.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()),
                    None => "no model chosen yet: open Settings".to_string(),
                };
                let mw = p.width(&model, 14.0, false).min(w - 40.0);
                p.text((w - mw) / 2.0, 322.0, &model, 14.0, DIM, 1);
                let mut y = 342.0;
                if let Screen::Error(e) = &self.screen {
                    let lines = self.error_lines(e);
                    for (i, line) in lines.iter().enumerate() {
                        p.text(30.0, y + 12.0 + i as f32 * 17.0, line, 13.0, WARN, 1);
                    }
                    y += 16.0 + lines.len() as f32 * 17.0;
                } else {
                    y += 8.0;
                }
                if button(&mut p, R::new(80.0, y, w - 160.0, 52.0), "Start", Look::Primary) {
                    ev.push(UiEvent::Start);
                }
                if button(&mut p, R::new(80.0, y + 64.0, w - 160.0, 46.0), "Settings", Look::Plain) {
                    self.open_settings(cfg);
                }
                if button(&mut p, R::new(80.0, y + 122.0, w - 160.0, 40.0), "Quit", Look::Plain) {
                    ev.push(UiEvent::Quit);
                }
            }
            Screen::Loading => {
                p.rrect(R::new(0.0, 0.0, w, h), 24.0, BG, Some((EDGE, 2.0)));
                if let Some(c) = self.anim.render((160.0 * scale) as u32) {
                    p.pixmap(&c, (w - 160.0) / 2.0, 12.0);
                }
                let t = "Waking up";
                let tw = p.width(t, 24.0, true);
                p.text((w - tw) / 2.0, 206.0, t, 24.0, AMBER, 2);
                let dots = ".".repeat(1 + (self.t * 2.0) as usize % 3);
                let st = format!("{}{}", info.loading_text, dots);
                for (i, l) in self.fonts.wrap(&st, 14.0, false, w - 50.0).iter().take(2).enumerate() {
                    let lw = p.width(&l.1, 14.0, false);
                    p.text((w - lw) / 2.0, 234.0 + i as f32 * 18.0, &l.1, 14.0, DIM, 1);
                }
                let secs = format!("{:.0} s", info.loading_secs);
                let sw = p.width(&secs, 13.0, false);
                p.text((w - sw) / 2.0, 276.0, &secs, 13.0, DIM, 1);
                if button(&mut p, R::new(130.0, 288.0, w - 260.0, 38.0), "Cancel", Look::Plain) {
                    ev.push(UiEvent::Stop);
                }
            }
            Screen::Running => {
                if let Some(c) = self.anim.render((168.0 * scale) as u32) {
                    p.pixmap(&c, 4.0, 2.0);
                }
                let dot = match info.state {
                    _ if !info.error.is_empty() => CRIMSON,
                    _ if info.paused => [140, 130, 120, 255],
                    Some(AgentState::Thinking) => AMBER,
                    Some(AgentState::Acting) => [79, 163, 76, 255],
                    Some(AgentState::Listening) => [90, 160, 230, 255],
                    _ => [110, 190, 110, 255],
                };
                p.rrect(R::new(w - 30.0, 10.0, 16.0, 16.0), 8.0, dot, Some(([20, 12, 8, 200], 1.5)));
                if clicked(R::new(0.0, 0.0, w, h)) {
                    ev.push(UiEvent::OpenPanel);
                }
            }
            Screen::Panel => {
                p.rrect(R::new(0.0, 0.0, w, h), 22.0, BG, Some((EDGE, 2.0)));
                if let Some(c) = self.anim.render((120.0 * scale) as u32) {
                    p.pixmap(&c, 14.0, 6.0);
                }
                let status = match info.state {
                    _ if info.paused => "paused",
                    Some(AgentState::Thinking) => "thinking",
                    Some(AgentState::Acting) => "acting",
                    Some(AgentState::Listening) => "listening",
                    _ => "watching",
                };
                p.text(146.0, 46.0, "Autumn Air", 22.0, AMBER, 2);
                p.text(146.0, 70.0, status, 15.0, CREAM, 1);
                let l1 = format!("step {:.2} s, {} tokens read", info.step_ms as f32 / 1000.0, info.prompt_tokens.saturating_sub(info.reused_tokens));
                let l2 = format!("{} of {} tokens reused, {} requests kept", info.reused_tokens, info.prompt_tokens, info.requests);
                p.text(146.0, 92.0, &l1, 12.5, DIM, 1);
                p.text(146.0, 110.0, &l2, 12.5, DIM, 1);
                let mut y = 140.0;
                if !info.error.is_empty() {
                    for (i, l) in self.fonts.wrap(&info.error, 12.5, false, w - 40.0).iter().take(2).enumerate() {
                        p.text(20.0, y + i as f32 * 16.0, &l.1, 12.5, WARN, 1);
                    }
                } else if info.no_frames {
                    p.text(20.0, y, "no screen frames yet: capture is starting", 12.5, WARN, 1);
                }
                y = 158.0;
                p.text(20.0, y + 6.0, "Tell Autumn something", 13.0, DIM, 1);
                let field = R::new(20.0, y + 16.0, w - 120.0, 42.0);
                p.rrect(field, 10.0, [20, 12, 8, 235], Some((EDGE, 1.4)));
                let submit = self.chat.apply(input);
                let shown = if self.chat.text.is_empty() { "type here and press Enter".to_string() } else { self.chat.text.clone() };
                let col = if self.chat.text.is_empty() { [150, 128, 104, 255] } else { CREAM };
                let tail: String = shown.chars().rev().take(34).collect::<Vec<_>>().into_iter().rev().collect();
                p.text(field.x + 12.0, field.y + 27.0, &tail, 16.0, col, 1);
                if (self.t * 1.6) as i32 % 2 == 0 {
                    let head: String = self.chat.text.chars().take(self.chat.at).collect();
                    let head: String = head.chars().rev().take(34).collect::<Vec<_>>().into_iter().rev().collect();
                    let cx = field.x + 12.0 + p.width(&head, 16.0, false);
                    p.rrect(R::new(cx, field.y + 10.0, 2.0, 22.0), 1.0, AMBER, None);
                }
                if button(&mut p, R::new(w - 88.0, y + 16.0, 68.0, 42.0), "Send", Look::Primary) || submit {
                    let text = self.chat.text.trim().to_string();
                    if !text.is_empty() {
                        ev.push(UiEvent::SendText(text));
                    }
                    self.chat = Line::default();
                }
                let by = y + 84.0;
                let bw = (w - 40.0 - 20.0) / 3.0;
                if button(&mut p, R::new(20.0, by, bw, 44.0), if info.paused { "Resume" } else { "Pause" }, Look::Plain) {
                    ev.push(UiEvent::Pause(!info.paused));
                }
                if button(&mut p, R::new(30.0 + bw, by, bw, 44.0), "Settings", Look::Plain) {
                    self.open_settings(cfg);
                }
                if button(&mut p, R::new(40.0 + 2.0 * bw, by, bw, 44.0), "Stop", Look::Danger) {
                    ev.push(UiEvent::Stop);
                }
                if button(&mut p, R::new(20.0, by + 56.0, w - 40.0, 40.0), "Hide this panel", Look::Plain) || input.keys.contains(&Key::Escape) {
                    ev.push(UiEvent::ClosePanel);
                }
            }
            Screen::Settings => {
                p.rrect(R::new(0.0, 0.0, w, h), 24.0, BG, Some((EDGE, 2.0)));
                p.text(32.0, 52.0, "Settings", 28.0, AMBER, 2);
                p.text(w - 330.0, 50.0, "changes apply to the next Start", 13.0, DIM, 1);
                let d = &mut self.draft;
                let ch = &self.choices;
                let mut y = 76.0;
                let rowh = 40.0;
                let label_x = 34.0;
                let val_x = 300.0;
                let val_w = w - val_x - 34.0;
                let row = |p: &mut P, y: &mut f32, label: &str| -> R {
                    p.text(label_x, *y + 26.0, label, 16.0, CREAM, 1);
                    let r = R::new(val_x, *y + 2.0, val_w, rowh - 6.0);
                    *y += rowh;
                    r
                };
                // a stepper: arrows left and right of the value, returns -1, 0 or 1
                let stepper = |p: &mut P, r: R, value: &str| -> i32 {
                    p.rrect(r, 10.0, [20, 12, 8, 210], Some(([242, 163, 58, 120], 1.2)));
                    let (l, rr) = (R::new(r.x, r.y, 38.0, r.h), R::new(r.x + r.w - 38.0, r.y, 38.0, r.h));
                    p.centered(l, "<", 18.0, if hover(l) { AMBER } else { DIM }, 2);
                    p.centered(rr, ">", 18.0, if hover(rr) { AMBER } else { DIM }, 2);
                    let shown: String = if value.chars().count() > 42 { format!("{}...", value.chars().take(39).collect::<String>()) } else { value.to_string() };
                    p.centered(R::new(r.x + 38.0, r.y, r.w - 76.0, r.h), &shown, 15.0, CREAM, 1);
                    if clicked(l) { -1 } else if clicked(rr) { 1 } else { 0 }
                };
                let toggle = |p: &mut P, r: R, on: bool| -> bool {
                    let sw = R::new(r.x, r.y + 3.0, 62.0, r.h - 6.0);
                    p.rrect(sw, (r.h - 6.0) / 2.0, if on { AMBER } else { [90, 74, 62, 255] }, None);
                    let kx = if on { sw.x + sw.w - sw.h + 3.0 } else { sw.x + 3.0 };
                    p.rrect(R::new(kx, sw.y + 3.0, sw.h - 6.0, sw.h - 6.0), (sw.h - 6.0) / 2.0, CREAM, None);
                    p.text(sw.x + 74.0, sw.y + sw.h / 2.0 + 5.0, if on { "on" } else { "off" }, 15.0, DIM, 1);
                    clicked(R::new(r.x, r.y, 150.0, r.h))
                };

                let r = row(&mut p, &mut y, "Companion");
                let k = stepper(&mut p, r, &d.companion);
                if k != 0 {
                    let owned: Vec<String> = COMPANION_IDS.iter().map(|s| s.to_string()).collect();
                    d.companion = cycle(&owned, &d.companion, k);
                    self.anim = CompanionAnim::new(&d.companion);
                }
                let r = row(&mut p, &mut y, "Cursor");
                let k = stepper(&mut p, r, &d.cursor);
                if k != 0 {
                    let owned: Vec<String> = CURSOR_IDS.iter().map(|s| s.to_string()).collect();
                    d.cursor = cycle(&owned, &d.cursor, k);
                }
                let r = row(&mut p, &mut y, "AI model");
                let names: Vec<String> = ch.models.iter().map(|m| m.label()).collect();
                let cur = d.model.path.as_ref().and_then(|pth| ch.models.iter().position(|m| &m.path == pth));
                let label = cur.map(|i| names[i].clone()).unwrap_or_else(|| if names.is_empty() { "none found: set a model folder below".into() } else { "choose a model".into() });
                let k = stepper(&mut p, r, &label);
                if k != 0 && !ch.models.is_empty() {
                    let i = cur.map(|i| (i as i32 + k).rem_euclid(ch.models.len() as i32) as usize).unwrap_or(0);
                    d.model.path = Some(ch.models[i].path.clone());
                }
                let r = row(&mut p, &mut y, "Screen");
                let cur = if !d.monitor.is_empty() { d.monitor.clone() } else if !ch.current_output.is_empty() { ch.current_output.clone() } else { ch.outputs.first().cloned().unwrap_or_else(|| "first".into()) };
                let k = stepper(&mut p, r, &cur);
                if k != 0 && !ch.outputs.is_empty() {
                    d.monitor = cycle(&ch.outputs, &cur, k);
                }
                let r = row(&mut p, &mut y, "Video frames per second");
                let k = stepper(&mut p, r, &d.video.fps.to_string());
                if k != 0 {
                    d.video.fps = cycle(&[6u32, 8, 12, 15, 20, 24, 30, 48, 60], &d.video.fps, k);
                }
                let r = row(&mut p, &mut y, "Video size");
                let k = stepper(&mut p, r, &if d.video.max_side == 0 { "same as the screen".to_string() } else { format!("{} px (longest side)", d.video.max_side) });
                if k != 0 {
                    d.video.max_side = cycle(&[0u32, 1280, 960, 768, 640, 512, 384], &d.video.max_side, k);
                }
                let r = row(&mut p, &mut y, "Make the video on the GPU");
                if toggle(&mut p, r, d.video.gpu) {
                    d.video.gpu = !d.video.gpu;
                }
                let r = row(&mut p, &mut y, "Context size");
                let k = stepper(&mut p, r, &format!("{} tokens", d.strata.context));
                if k != 0 {
                    d.strata.context = cycle(&[16384u32, 24576, 32768, 49152, 65536, 98304, 131072], &d.strata.context, k);
                }
                let r = row(&mut p, &mut y, "KV cache type");
                let k = stepper(&mut p, r, &d.strata.kv);
                if k != 0 {
                    let owned: Vec<String> = ["fp4", "fp8", "fp16"].iter().map(|s| s.to_string()).collect();
                    d.strata.kv = cycle(&owned, &d.strata.kv, k);
                }
                let r = row(&mut p, &mut y, "Requests kept in memory");
                let k = stepper(&mut p, r, &d.agent.history_requests.to_string());
                if k != 0 {
                    d.agent.history_requests = cycle(&[25usize, 50, 100, 200], &d.agent.history_requests, k);
                }
                let r = row(&mut p, &mut y, "Speech to text (Whisper, CPU)");
                if toggle(&mut p, r, d.speech.enabled) {
                    d.speech.enabled = !d.speech.enabled;
                }
                let r = row(&mut p, &mut y, "Whisper model");
                let k = stepper(&mut p, r, &d.speech.model);
                if k != 0 {
                    let owned: Vec<String> = ["tiny.en", "base.en", "small.en", "tiny", "base", "small"].iter().map(|s| s.to_string()).collect();
                    d.speech.model = cycle(&owned, &d.speech.model, k);
                }
                let r = row(&mut p, &mut y, "Microphone");
                let mut mics = vec!["default".to_string()];
                mics.extend(ch.mics.iter().cloned());
                let cur = if d.speech.microphone.is_empty() { "default".to_string() } else { d.speech.microphone.clone() };
                let k = stepper(&mut p, r, &cur);
                if k != 0 {
                    let n = cycle(&mics, &cur, k);
                    d.speech.microphone = if n == "default" { String::new() } else { n };
                }
                let r = row(&mut p, &mut y, "Let Autumn click and type");
                if toggle(&mut p, r, d.agent.allow_input) {
                    d.agent.allow_input = !d.agent.allow_input;
                }
                let r = row(&mut p, &mut y, "Box behind the agent's text");
                if toggle(&mut p, r, d.agent.text_frame) {
                    d.agent.text_frame = !d.agent.text_frame;
                }
                // text fields
                let field = |p: &mut P, y: &mut f32, label: &str, f: Field, value: String, edit: &mut Option<Edit>, tint: [u8; 4]| -> Option<String> {
                    let r = row(p, y, label);
                    let editing = edit.as_ref().is_some_and(|e| e.field == f);
                    p.rrect(r, 10.0, [20, 12, 8, 235], Some((if editing { AMBER } else { [242, 163, 58, 120] }, 1.4)));
                    let mut done = None;
                    if editing {
                        let e = edit.as_mut().unwrap();
                        let mut l = Line { text: std::mem::take(&mut e.text), at: e.at };
                        let enter = l.apply(input);
                        e.text = l.text;
                        e.at = l.at;
                        let shown: String = e.text.chars().rev().take(52).collect::<Vec<_>>().into_iter().rev().collect();
                        p.text(r.x + 10.0, r.y + r.h / 2.0 + 5.0, &shown, 14.0, CREAM, 1);
                        if (self.t * 1.6) as i32 % 2 == 0 {
                            let head: String = e.text.chars().take(e.at).collect::<Vec<_>>().into_iter().rev().take(52).collect::<Vec<_>>().into_iter().rev().collect();
                            p.rrect(R::new(r.x + 10.0 + p.width(&head, 14.0, false), r.y + 6.0, 1.5, r.h - 12.0), 0.7, AMBER, None);
                        }
                        if enter || clicked_outside(input, r) {
                            done = Some(e.text.trim().to_string());
                        } else if input.keys.contains(&Key::Escape) {
                            *edit = None;
                        }
                    } else {
                        let shown: String = value.chars().rev().take(52).collect::<Vec<_>>().into_iter().rev().collect();
                        p.text(r.x + 10.0, r.y + r.h / 2.0 + 5.0, if value.is_empty() { "click to set" } else { &shown }, 14.0, if value.is_empty() { [150, 128, 104, 255] } else { tint }, 1);
                        if clicked(r) {
                            *edit = Some(Edit { field: f, text: value.clone(), at: value.chars().count() });
                        }
                    }
                    if done.is_some() {
                        *edit = None;
                    }
                    done
                };
                let dir = d.model.dirs.first().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
                if let Some(v) = field(&mut p, &mut y, "Model folder", Field::ModelDir, dir, &mut self.edit, CREAM) {
                    d.model.dirs = if v.is_empty() { vec![] } else { vec![v.into()] };
                    ev.push(UiEvent::Rescan(Box::new(d.clone())));
                }
                let root = d.strata.root.as_ref().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
                if let Some(v) = field(&mut p, &mut y, "strata-autumn-edition folder", Field::StrataRoot, root, &mut self.edit, CREAM) {
                    d.strata.root = if v.is_empty() { None } else { Some(v.into()) };
                }
                // strata-autumn-edition: install, check for updates, update
                let st = &ch.strata;
                let r = row(&mut p, &mut y, "Backend (Strata)");
                let working = matches!(st.state, SetupState::Working(_));
                let (status, tint, label, op, look): (String, [u8; 4], &str, Option<SetupOp>, Look) = match &st.state {
                    SetupState::NotInstalled => ("not installed".into(), WARN, "Install", Some(SetupOp::Install), Look::Primary),
                    SetupState::NotBuilt => ("not built yet".into(), WARN, "Build it", Some(SetupOp::Install), Look::Primary),
                    SetupState::Installed => (format!("installed, {}", st.version), CREAM, "Check for updates", Some(SetupOp::Check), Look::Plain),
                    SetupState::Checking => ("asking GitHub...".into(), DIM, "", None, Look::Plain),
                    SetupState::UpToDate => (format!("up to date, {}", st.version), [140, 205, 130, 255], "Check again", Some(SetupOp::Check), Look::Plain),
                    SetupState::UpdateAvailable(n) => (format!("{n} new change{} available", if *n == 1 { "" } else { "s" }), AMBER, "Update", Some(SetupOp::Update), Look::Primary),
                    SetupState::Working(o) => (if *o == SetupOp::Update { "updating..." } else { "installing..." }.into(), AMBER, if *o == SetupOp::Update { "Stop updating" } else { "Stop installing" }, Some(SetupOp::Cancel), Look::Danger),
                    SetupState::Failed(o) => ("did not work".into(), WARN, "Try again", Some(*o), Look::Plain),
                };
                p.text(r.x, r.y + r.h / 2.0 + 5.0, &status, 15.0, tint, 1);
                if let Some(o) = op {
                    if button(&mut p, R::new(r.x + r.w - 190.0, r.y - 1.0, 190.0, r.h + 2.0), label, look) {
                        ev.push(UiEvent::Strata(o));
                    }
                }
                // the line below: progress while it works, the reason when it did not, else where it is
                let top = y;
                if working {
                    let secs = st.secs as u32;
                    p.text(label_x, top + 12.0, &st.step, 13.0, CREAM, 1);
                    let clock = format!("{}:{:02}", secs / 60, secs % 60);
                    let cw = p.width(&clock, 13.0, false);
                    p.text(w - 34.0 - cw, top + 12.0, &clock, 13.0, DIM, 1);
                    let bar = R::new(label_x, top + 19.0, w - 68.0, 6.0);
                    p.rrect(bar, 3.0, [90, 74, 62, 255], None);
                    p.rrect(R::new(bar.x, bar.y, (bar.w * st.progress).max(6.0), bar.h), 3.0, AMBER, None);
                    let tail: String = st.detail.chars().take(110).collect();
                    p.text(label_x, top + 40.0, &tail, 12.0, DIM, 1);
                } else {
                    let (text, col) = match &st.state {
                        SetupState::Failed(_) => (st.detail.clone(), WARN),
                        SetupState::NotInstalled => ("Downloads strata-autumn-edition (about 230 MB) into the Autumn Air folder and compiles it for your graphics card. Needs git, the CUDA toolkit, g++ and Python 3.10 or newer; takes 5 to 30 minutes.".to_string(), DIM),
                        _ if !st.detail.is_empty() => (st.detail.clone(), DIM),
                        _ => (st.root.as_ref().map(|r| format!("in {}", r.display())).unwrap_or_default(), DIM),
                    };
                    for (i, l) in self.fonts.wrap(&text, 12.5, false, w - 68.0).iter().take(3).enumerate() {
                        p.text(label_x, top + 12.0 + i as f32 * 15.0, &l.1, 12.5, col, 1);
                    }
                }
                let by = h - 66.0;
                if button(&mut p, R::new(w - 34.0 - 150.0 - 14.0 - 130.0, by, 130.0, 44.0), "Cancel", Look::Plain) {
                    self.screen = self.before_settings.clone();
                    self.edit = None;
                    self.anim = CompanionAnim::new(&cfg.companion);
                }
                if button(&mut p, R::new(w - 34.0 - 150.0, by, 150.0, 44.0), "Save", Look::Primary) {
                    ev.push(UiEvent::SaveSettings(Box::new(self.draft.clone())));
                    // a message about the old settings (no model, ...) does not stay on the menu
                    self.screen = if matches!(self.before_settings, Screen::Error(_)) { Screen::Menu } else { self.before_settings.clone() };
                    self.edit = None;
                }
            }
        }
        (pm, ev)
    }
}

fn clicked_outside(input: &UiInput, r: R) -> bool {
    input.clicks.iter().any(|c| !r.has((c.0, c.1)))
}
