//! The director plays the agent's calls on the stage.
//!
//! It owns the agent's cursor (its tweened position, trail, press and ripples), runs the steps of a
//! batch strictly in order (each after its own delay), changes the `World` as the pen and the quill
//! go, and passes the real input (click, drag, typing, screenshot) to the `Host`, the platform.
//! It knows nothing about pixels or windows: the stage draws what it leaves behind, so all of it
//! can be tested without a display.
use crate::tools::{Button, Chord, Op, Step};
use crate::world::{P, Rgba, Stroke, TextBox, World};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug)]
pub struct Geometry {
    /// where the monitor's top-left corner is on the desktop (logical pixels)
    pub origin: P,
    pub size: P,
}

impl Geometry {
    pub fn px(&self, u: P) -> P {
        (u.0 / 1000.0 * self.size.0, u.1 / 1000.0 * self.size.1)
    }
    pub fn unit(&self, local: P) -> P {
        (local.0 / self.size.0 * 1000.0, local.1 / self.size.1 * 1000.0)
    }
    pub fn global(&self, local: P) -> P {
        (self.origin.0 + local.0, self.origin.1 + local.1)
    }
    /// sizes in the tools are pixels on a 1080-pixel-high screen
    pub fn scale(&self) -> f32 {
        (self.size.1 / 1080.0).max(0.25)
    }
}

/// How far a change of the working screen has come
#[derive(Clone, Debug, PartialEq)]
pub enum Switch {
    /// the overlay is still being moved
    Busy,
    /// the overlay is on the new screen; `message` says so for the agent, `picture`: the first frame of that screen arrived
    Done { message: String, picture: bool },
    Failed(String),
}

/// How the platform acts on the desktop. Positions are desktop pixels.
pub trait Host {
    fn input_allowed(&self) -> bool {
        true
    }
    /// false: the right button cannot be pressed (touch input); the director holds the left one for long
    fn right_button_native(&self) -> bool {
        true
    }
    fn pointer_down(&mut self, p: P, b: Button);
    fn pointer_move(&mut self, p: P);
    fn pointer_up(&mut self, p: P, b: Button);
    fn type_text(&mut self, s: &str) -> Result<(), String>;
    fn press_enter(&mut self) -> Result<(), String>;
    /// turn the wheel at a place by one notch or more (right and down are positive)
    fn scroll(&mut self, _p: P, _dx: i32, _dy: i32) -> Result<(), String> {
        Err("this desktop gives no way to scroll".into())
    }
    fn press_keys(&mut self, _chord: &Chord) -> Result<(), String> {
        Err("this desktop gives no way to press keys".into())
    }
    /// save `rect` (x, y, w, h in desktop pixels) as a picture; the path of the file
    fn screenshot(&mut self, rect: (f32, f32, f32, f32), stem: &str) -> Result<String, String>;
    /// hide (true) or show (false) everything Autumn Air draws on the desktop; used around a screenshot
    fn clean_view(&mut self, _hidden: bool) {}
    /// Start moving the agent (the overlay, the companion, the video) to another screen. `target` is a name, a number
    /// counted from 1 or "next". Ok(None): already there; Ok(Some(name)): on its way, see `switch_status`.
    fn switch_monitor(&mut self, _target: &str) -> Result<Option<String>, String> {
        Err("there is only one screen".into())
    }
    fn switch_status(&mut self) -> Switch {
        Switch::Failed("there is only one screen".into())
    }
}

/// Where the next character of a text box goes, in pixels from the box's top-left corner.
pub trait TextMetrics {
    fn caret(&self, t: &TextBox, shown: usize, geo: &Geometry) -> P;
}

/// Used when no font is at hand (tests).
pub struct EstimatedMetrics;
impl TextMetrics for EstimatedMetrics {
    fn caret(&self, t: &TextBox, shown: usize, geo: &Geometry) -> P {
        let sz = t.size * geo.scale();
        let (mut col, mut line) = (0usize, 0usize);
        for c in t.text.chars().take(shown) {
            if c == '\n' { col = 0; line += 1 } else { col += 1 }
        }
        (col as f32 * sz * 0.55, line as f32 * sz * 1.3 + sz * 0.6)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorMode {
    Pointer,
    Quill,
}

#[derive(Clone, Debug)]
pub struct Ripple {
    pub pos: P,
    pub age: f32,
    pub right: bool,
}

#[derive(Clone, Debug)]
pub struct Cursor {
    /// local pixels on the agent's monitor
    pub pos: P,
    pub mode: CursorMode,
    pub pressed: bool,
    pub right: bool,
    pub visible: bool,
    /// the agent is waiting for the model
    pub thinking: bool,
    pub trail: VecDeque<(P, f32)>,
    pub ripples: Vec<Ripple>,
    pub clock: f32,
    pub vel: P,
    /// the quill is writing right now
    pub writing: bool,
}

impl Cursor {
    fn new() -> Cursor {
        Cursor { pos: (0.0, 0.0), mode: CursorMode::Pointer, pressed: false, right: false, visible: false, thinking: false,
                 trail: VecDeque::new(), ripples: vec![], clock: 0.0, vel: (0.0, 0.0), writing: false }
    }
}

/// the rectangle shown while a screenshot is taken (local pixels)
#[derive(Clone, Debug)]
pub struct ShotView {
    pub a: P,
    pub b: P,
    pub flash: f32,
}

pub const TRAIL_SECONDS: f32 = 0.38;

#[derive(Clone, Debug)]
enum Fx {
    EraseStroke { drawing: String, stroke: u32 },
    ClearDrawing(Option<String>),
    TextClear(Option<String>),
}

#[derive(Clone, Debug)]
enum Act {
    Move { to: P, ms: Option<f32> },
    Press(Button),
    Release(Button),
    Sleep(f32),
    Follow(Vec<(P, f32)>),
    Trace { drawing: String, stroke: u32, pts: Vec<P>, ms: f32 },
    Write { name: String },
    Type { text: Vec<char>, submit: bool },
    Wheel { dx: i32, dy: i32 },
    Keys(Chord),
    Mode(CursorMode),
    Fx(Fx),
    GlideDrawing { name: String, to: P },
    GlideText { name: String, to: P },
    ShotGrow { a: P, b: P, ms: f32 },
    ShotSave { rect: (f32, f32, f32, f32), stem: String },
    ShotClear,
    /// hide or show everything Autumn Air draws, so a screenshot shows only the desktop
    Clean(bool),
    /// an input action the user switched off in the settings was skipped
    Blocked,
    /// move to another screen and wait until it is done (and its first picture is there, for a while)
    Switch { target: String },
}

#[derive(Default)]
struct St {
    t: f32,
    from: P,
    idx: usize,
    started: bool,
    aux: f32,
}

struct Run {
    acts: VecDeque<Act>,
    st: St,
    result: Option<String>,
    blocked: bool,
}

struct Batch {
    id: u64,
    steps: VecDeque<Step>,
    results: Vec<String>,
    delay_left: Option<f32>,
    cur: Option<Run>,
}

pub struct Director {
    pub geo: Geometry,
    pub cursor: Cursor,
    pub shot: Option<ShotView>,
    pub text_cps: f32,
    pub type_cps: f32,
    metrics: Box<dyn TextMetrics>,
    batch: Option<Batch>,
    queued: VecDeque<(u64, Vec<Step>)>,
    done: Vec<(u64, Vec<String>)>,
}

fn lerp(a: P, b: P, u: f32) -> P {
    (a.0 + (b.0 - a.0) * u, a.1 + (b.1 - a.1) * u)
}
fn dist(a: P, b: P) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}
/// ease in and out, no overshoot
pub fn ease(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    u * u * u * (u * (u * 6.0 - 15.0) + 10.0)
}
/// how long the cursor takes for a distance: quick, never instant
pub fn move_ms(d: f32, unit: f32) -> f32 {
    (120.0 + (d / unit.max(0.3)) * 0.2).clamp(120.0, 480.0)
}

impl Director {
    pub fn new(geo: Geometry, metrics: Box<dyn TextMetrics>) -> Director {
        Director { geo, cursor: Cursor::new(), shot: None, text_cps: 38.0, type_cps: 28.0, metrics, batch: None, queued: VecDeque::new(), done: vec![] }
    }
    pub fn set_geometry(&mut self, geo: Geometry) {
        self.geo = geo;
    }
    pub fn park(&mut self, local: P) {
        self.cursor.pos = local;
        self.cursor.trail.clear();
    }
    pub fn busy(&self) -> bool {
        self.batch.is_some() || !self.queued.is_empty()
    }
    /// the step that is carried out now still has to press, let go of a button or turn the wheel
    pub fn pointing(&self) -> bool {
        self.batch.as_ref().and_then(|b| b.cur.as_ref()).is_some_and(|r| r.acts.iter().any(|a| matches!(a, Act::Press(_) | Act::Release(_) | Act::Wheel { .. })))
    }
    pub fn submit(&mut self, id: u64, steps: Vec<Step>) {
        self.queued.push_back((id, steps));
    }
    pub fn take_done(&mut self) -> Vec<(u64, Vec<String>)> {
        std::mem::take(&mut self.done)
    }

    /// stop everything now: the button goes up, the pen and the quill are put down, every batch ends
    pub fn cancel(&mut self, host: &mut dyn Host) {
        if self.cursor.pressed {
            let b = if self.cursor.right { Button::Right } else { Button::Left };
            host.pointer_up(self.geo.global(self.cursor.pos), b);
            self.cursor.pressed = false;
        }
        self.cursor.mode = CursorMode::Pointer;
        self.cursor.writing = false;
        self.shot = None;
        if let Some(b) = self.batch.take() {
            let n = b.results.len();
            let mut r = b.results;
            r.push("cancelled".into());
            let _ = n;
            self.done.push((b.id, r));
        }
        for (id, steps) in self.queued.drain(..) {
            self.done.push((id, steps.iter().map(|_| "cancelled".to_string()).collect()));
        }
    }

    /// the user spoke or typed: a running `wait` ends now
    pub fn skip_wait(&mut self) {
        if let Some(b) = self.batch.as_mut() {
            if let Some(run) = b.cur.as_mut() {
                if matches!(run.acts.front(), Some(Act::Sleep(_))) && run.acts.len() == 1 {
                    run.acts.clear();
                }
            }
            if let Some(Step { op: Op::Wait { .. }, .. }) = b.steps.front() {
                b.delay_left = None;
            }
        }
    }

    pub fn tick(&mut self, dt: f32, world: &mut World, host: &mut dyn Host) {
        let dt = dt.min(0.1);
        self.cursor.clock += dt;
        let c = &mut self.cursor;
        for r in c.ripples.iter_mut() {
            r.age += dt;
        }
        c.ripples.retain(|r| r.age < 0.7);
        let now = c.clock;
        while c.trail.front().is_some_and(|(_, t)| now - t > TRAIL_SECONDS) {
            c.trail.pop_front();
        }
        if let Some(s) = self.shot.as_mut() {
            s.flash = (s.flash - dt * 4.0).max(0.0);
        }
        if self.batch.is_none() {
            if let Some((id, steps)) = self.queued.pop_front() {
                self.batch = Some(Batch { id, steps: steps.into(), results: vec![], delay_left: None, cur: None });
            }
        }
        let mut left = dt;
        let mut guard = 0;
        while self.batch.is_some() && guard < 64 {
            guard += 1;
            let mut batch = self.batch.take().unwrap();
            let finished = self.advance_batch(&mut batch, &mut left, world, host);
            if finished {
                self.done.push((batch.id, batch.results));
                if let Some((id, steps)) = self.queued.pop_front() {
                    self.batch = Some(Batch { id, steps: steps.into(), results: vec![], delay_left: None, cur: None });
                    continue;
                }
                break;
            }
            self.batch = Some(batch);
            if left <= 1e-5 {
                break;
            }
        }
        // a settled cursor still trails a point now and then so the ribbon can fade out
        self.cursor.vel = (0.0, 0.0);
    }

    /// returns true when the whole batch is over
    fn advance_batch(&mut self, b: &mut Batch, left: &mut f32, world: &mut World, host: &mut dyn Host) -> bool {
        loop {
            if b.cur.is_none() {
                let Some(next) = b.steps.front() else { return true };
                let d = b.delay_left.get_or_insert(next.delay_ms as f32 / 1000.0);
                if *d > 0.0 {
                    if *left < *d {
                        *d -= *left;
                        *left = 0.0;
                        return false;
                    }
                    *left -= *d;
                    *d = 0.0;
                }
                let step = b.steps.pop_front().unwrap();
                b.delay_left = None;
                b.cur = Some(self.compile(&step, world, host));
            }
            let run = b.cur.as_mut().unwrap();
            loop {
                let Some(mut act) = run.acts.pop_front() else { break };
                match self.run_act(&mut act, &mut run.st, *left, world, host, &mut run.result, &mut run.blocked) {
                    None => {
                        run.acts.push_front(act);
                        *left = 0.0;
                        return false;
                    }
                    Some(rem) => {
                        *left = rem;
                        run.st = St::default();
                    }
                }
            }
            let run = b.cur.take().unwrap();
            let mut r = run.result.unwrap_or_else(|| "ok".into());
            if run.blocked {
                r.push_str(" (the clicks and typing of the agent are switched off in the settings: only shown, nothing was sent to the desktop)");
            }
            b.results.push(r);
        }
    }

    fn compile(&mut self, step: &Step, world: &mut World, host: &mut dyn Host) -> Run {
        let g = self.geo;
        let unit = g.scale();
        let mut acts: VecDeque<Act> = VecDeque::new();
        let mut result: Option<String> = None;
        let err = |s: String| Some(format!("error: {s}"));
        match &step.op {
            Op::Wait { ms } => acts.push_back(Act::Sleep(*ms as f32)),
            Op::Click { p, button, count } => {
                let to = g.px(*p);
                acts.push_back(Act::Move { to, ms: None });
                if *button == Button::Right && !host.right_button_native() {
                    acts.extend([Act::Press(Button::Left), Act::Sleep(720.0), Act::Release(Button::Left)]);
                } else {
                    for n in 0..*count {
                        if n > 0 {
                            acts.push_back(Act::Sleep(70.0));
                        }
                        acts.extend([Act::Press(*button), Act::Sleep(70.0), Act::Release(*button)]);
                    }
                }
                acts.push_back(Act::Sleep(90.0));
            }
            Op::ClickHold { p, button, ms } => {
                acts.push_back(Act::Move { to: g.px(*p), ms: None });
                let hold = if *button == Button::Right && !host.right_button_native() { (*ms as f32).max(720.0) } else { *ms as f32 };
                let b = if *button == Button::Right && !host.right_button_native() { Button::Left } else { *button };
                acts.extend([Act::Press(b), Act::Sleep(hold), Act::Release(b)]);
            }
            Op::Drag { pts, button } => {
                acts.push_back(Act::Move { to: g.px(pts[0].0), ms: None });
                let b = if *button == Button::Right && !host.right_button_native() { Button::Left } else { *button };
                acts.extend([Act::Press(b), Act::Sleep(90.0)]);
                acts.push_back(Act::Follow(pts[1..].iter().map(|(p, ms)| (g.px(*p), (*ms).max(30) as f32)).collect()));
                acts.extend([Act::Sleep(90.0), Act::Release(b)]);
            }
            Op::Scroll { p, dx, dy } => {
                acts.push_back(Act::Move { to: g.px(*p), ms: None });
                // one notch after the other, the way a hand turns the wheel: a page follows, and no app takes it for one huge jump
                for _ in 0..dx.abs().max(dy.abs()) {
                    acts.extend([Act::Wheel { dx: dx.signum(), dy: dy.signum() }, Act::Sleep(35.0)]);
                }
                acts.push_back(Act::Sleep(120.0));
            }
            Op::Key { chord, times } => {
                for _ in 0..*times {
                    acts.extend([Act::Keys(chord.clone()), Act::Sleep(45.0)]);
                }
            }
            Op::Highlight { drawing, boxes, color } => {
                for b in boxes {
                    // a little wider than the thing, so the line does not cover its edge
                    let pad = (4.0 / g.size.0 * 1000.0, 4.0 / g.size.1 * 1000.0);
                    let half = (b.size.0 / 2.0 + pad.0, b.size.1 / 2.0 + pad.1);
                    let (x0, x1) = ((b.mid.0 - half.0).max(0.0), (b.mid.0 + half.0).min(1000.0));
                    let (y0, y1) = ((b.mid.1 - half.1).max(0.0), (b.mid.1 + half.1).min(1000.0));
                    let pts = vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
                    let mut path: Vec<P> = pts.iter().map(|p| g.px(*p)).collect();
                    path.push(path[0]);
                    let id = world.add_stroke(drawing, Stroke { id: 0, pts, color: *color, thickness: 3.0, closed: true, fill: None, shown: 0.0 });
                    acts.push_back(Act::Move { to: path[0], ms: None });
                    acts.push_back(Act::Trace { drawing: drawing.clone(), stroke: id, pts: path, ms: 260.0 });
                }
                result = Some(format!("{} box{} drawn in drawing \"{drawing}\"", boxes.len(), if boxes.len() == 1 { "" } else { "es" }));
            }
            Op::Draw { drawing, pts, color, thickness, ms, closed, fill } => {
                let id = world.add_stroke(drawing, Stroke { id: 0, pts: pts.clone(), color: *color, thickness: *thickness, closed: *closed, fill: *fill, shown: 0.0 });
                let mut path: Vec<P> = pts.iter().map(|p| g.px(*p)).collect();
                if *closed {
                    path.push(path[0]);
                }
                let off = world.drawings.get(drawing).map(|d| d.offset).unwrap_or((0.0, 0.0));
                let _ = off;
                acts.push_back(Act::Move { to: path[0], ms: None });
                acts.push_back(Act::Trace { drawing: drawing.clone(), stroke: id, pts: path, ms: *ms as f32 });
                result = Some(format!("stroke {id} added to drawing \"{drawing}\""));
            }
            Op::EraseStroke { drawing, stroke } => {
                let exists = world.drawings.get(drawing).is_some_and(|d| d.strokes.iter().any(|s| s.id == *stroke));
                if exists {
                    acts.push_back(Act::Fx(Fx::EraseStroke { drawing: drawing.clone(), stroke: *stroke }));
                } else {
                    result = err(format!("drawing \"{drawing}\" has no stroke {stroke}"));
                }
            }
            Op::ClearDrawing { drawing } => {
                if let Some(d) = drawing {
                    if !world.drawings.contains_key(d) {
                        result = err(format!("there is no drawing called \"{d}\""));
                    }
                }
                if result.is_none() {
                    acts.push_back(Act::Fx(Fx::ClearDrawing(drawing.clone())));
                }
            }
            Op::MoveDrawing { drawing, d } => {
                if let Some(cur) = world.drawings.get(drawing) {
                    acts.push_back(Act::GlideDrawing { name: drawing.clone(), to: (cur.offset.0 + d.0, cur.offset.1 + d.1) });
                } else {
                    result = err(format!("there is no drawing called \"{drawing}\""));
                }
            }
            Op::Screenshot { a, b, name } => {
                let (pa, pb) = (g.px(*a), g.px(*b));
                let x0 = pa.0.min(pb.0).clamp(0.0, g.size.0);
                let y0 = pa.1.min(pb.1).clamp(0.0, g.size.1);
                let (w, h) = ((pa.0 - pb.0).abs().min(g.size.0 - x0), (pa.1 - pb.1).abs().min(g.size.1 - y0));
                if w < 4.0 || h < 4.0 {
                    result = err("the rectangle is too small".into());
                } else {
                    let stem = name.clone().unwrap_or_else(|| "screenshot".into());
                    acts.push_back(Act::Move { to: pa, ms: None });
                    acts.push_back(Act::ShotGrow { a: pa, b: pb, ms: 520.0 });
                    let gx = g.global((x0, y0));
                    acts.push_back(Act::Clean(true));
                    acts.push_back(Act::Sleep(380.0));
                    acts.push_back(Act::ShotSave { rect: (gx.0, gx.1, w, h), stem });
                    acts.push_back(Act::Clean(false));
                    acts.push_back(Act::Sleep(260.0));
                    acts.push_back(Act::ShotClear);
                }
            }
            Op::TextWrite { name, p, text, color, size, thickness, append } => {
                let existing = world.texts.contains_key(name);
                let pos = p.or_else(|| world.texts.get(name).map(|t| t.pos)).unwrap_or((60.0, 60.0));
                let (old, shown) = match (existing, *append) {
                    (true, true) => {
                        let t = &world.texts[name];
                        (t.text.clone(), t.text.chars().count())
                    }
                    _ => (String::new(), 0),
                };
                let prev = world.texts.get(name).cloned();
                let tb = TextBox {
                    name: name.clone(),
                    pos,
                    text: format!("{old}{text}"),
                    shown,
                    color: color.or(prev.as_ref().map(|t| t.color)).unwrap_or(Rgba::PARCHMENT),
                    size: size.or(prev.as_ref().map(|t| t.size)).unwrap_or(26.0),
                    thickness: thickness.or(prev.as_ref().map(|t| t.thickness)).unwrap_or(1),
                    wrap: prev.as_ref().map(|t| t.wrap).unwrap_or(460.0),
                    rev: 0,
                };
                world.texts.insert(name.clone(), tb);
                world.touch_text(name);
                // the quill goes to where the writing starts
                let origin = g.px(pos);
                let off = self.metrics.caret(&world.texts[name], shown, &g);
                acts.push_back(Act::Mode(CursorMode::Quill));
                acts.push_back(Act::Move { to: (origin.0 + off.0, origin.1 + off.1), ms: None });
                acts.push_back(Act::Write { name: name.clone() });
                acts.push_back(Act::Mode(CursorMode::Pointer));
                result = Some(format!("text box \"{name}\" written"));
            }
            Op::TextMove { name, p } => {
                if world.texts.contains_key(name) {
                    acts.push_back(Act::GlideText { name: name.clone(), to: *p });
                } else {
                    result = err(format!("there is no text box called \"{name}\""));
                }
            }
            Op::TextClear { name } => {
                if let Some(n) = name {
                    if !world.texts.contains_key(n) {
                        result = err(format!("there is no text box called \"{n}\""));
                    }
                }
                if result.is_none() {
                    acts.push_back(Act::Fx(Fx::TextClear(name.clone())));
                }
            }
            Op::SwitchMonitor { target } => acts.push_back(Act::Switch { target: target.clone() }),
            Op::TypeText { text, submit } => {
                if !host.input_allowed() {
                    acts.push_back(Act::Blocked);
                } else {
                    acts.push_back(Act::Type { text: text.chars().collect(), submit: *submit });
                }
            }
        }
        let _ = unit;
        Run { acts, st: St::default(), result, blocked: false }
    }

    fn set_pos(&mut self, p: P) {
        let c = &mut self.cursor;
        c.vel = (p.0 - c.pos.0, p.1 - c.pos.1);
        if dist(p, c.pos) > 0.4 {
            c.trail.push_back((p, c.clock));
            if c.trail.len() > 160 {
                c.trail.pop_front();
            }
        }
        c.pos = p;
    }

    /// Some(left over time) when the act is done
    #[allow(clippy::too_many_arguments)]
    fn run_act(&mut self, act: &mut Act, st: &mut St, dt: f32, world: &mut World, host: &mut dyn Host, result: &mut Option<String>, blocked: &mut bool) -> Option<f32> {
        let g = self.geo;
        match act {
            Act::Move { to, ms } => {
                if !st.started {
                    st.started = true;
                    st.from = self.cursor.pos;
                    if ms.is_none() {
                        *ms = Some(move_ms(dist(st.from, *to), g.scale()));
                    }
                    self.cursor.visible = true;
                }
                let total = ms.unwrap() / 1000.0;
                st.t += dt;
                let u = if total <= 0.0 { 1.0 } else { st.t / total };
                let p = lerp(st.from, *to, ease(u));
                self.set_pos(p);
                if self.cursor.pressed && host.input_allowed() {
                    host.pointer_move(g.global(p));
                }
                if u >= 1.0 { Some(st.t - total) } else { None }
            }
            Act::Press(b) => {
                self.cursor.pressed = true;
                self.cursor.right = *b == Button::Right;
                self.cursor.ripples.push(Ripple { pos: self.cursor.pos, age: 0.0, right: self.cursor.right });
                if host.input_allowed() {
                    host.pointer_down(g.global(self.cursor.pos), *b);
                } else {
                    *blocked = true;
                }
                Some(dt)
            }
            Act::Release(b) => {
                self.cursor.pressed = false;
                if host.input_allowed() {
                    host.pointer_up(g.global(self.cursor.pos), *b);
                }
                Some(dt)
            }
            Act::Sleep(ms) => {
                st.t += dt;
                let total = *ms / 1000.0;
                if st.t >= total { Some(st.t - total) } else { None }
            }
            Act::Follow(segs) => {
                let mut left = dt;
                loop {
                    if st.idx >= segs.len() {
                        return Some(left);
                    }
                    if !st.started {
                        st.started = true;
                        st.from = self.cursor.pos;
                        st.t = 0.0;
                    }
                    let (to, ms) = segs[st.idx];
                    let total = ms / 1000.0;
                    st.t += left;
                    let u = (st.t / total).min(1.0);
                    let p = lerp(st.from, to, u);
                    self.set_pos(p);
                    if self.cursor.pressed && host.input_allowed() {
                        host.pointer_move(g.global(p));
                    }
                    if st.t >= total {
                        left = st.t - total;
                        st.idx += 1;
                        st.started = false;
                    } else {
                        return None;
                    }
                }
            }
            Act::Trace { drawing, stroke, pts, ms } => {
                if !st.started {
                    st.started = true;
                    st.aux = pts.windows(2).map(|w| dist(w[0], w[1])).sum::<f32>();
                    self.cursor.pressed = false;
                }
                st.t += dt;
                let total = *ms / 1000.0;
                let u = if total <= 0.0 { 1.0 } else { (st.t / total).min(1.0) };
                // the pen tip at arc length u
                let target = u * st.aux;
                let mut acc = 0.0;
                let mut tip = pts[0];
                for w in pts.windows(2) {
                    let l = dist(w[0], w[1]);
                    if acc + l >= target {
                        tip = lerp(w[0], w[1], if l > 0.0 { (target - acc) / l } else { 0.0 });
                        break;
                    }
                    acc += l;
                    tip = w[1];
                }
                self.set_pos(tip);
                if let Some(d) = world.drawings.get_mut(drawing.as_str()) {
                    if let Some(s) = d.strokes.iter_mut().find(|s| s.id == *stroke) {
                        s.shown = u;
                    }
                }
                world.touch_drawing(drawing);
                if u >= 1.0 { Some(st.t - total) } else { None }
            }
            Act::Write { name } => {
                let Some(tb) = world.texts.get_mut(name.as_str()) else { return Some(dt) };
                let total_chars = tb.text.chars().count();
                if !st.started {
                    st.started = true;
                    st.aux = tb.shown as f32;
                }
                st.t += dt;
                self.cursor.writing = true;
                st.aux += dt * self.text_cps;
                let shown = (st.aux as usize).min(total_chars);
                let changed = shown != tb.shown;
                tb.shown = shown;
                let pos = tb.pos;
                let snapshot = tb.clone();
                if changed {
                    world.touch_text(name);
                }
                let off = self.metrics.caret(&snapshot, shown, &g);
                let origin = g.px(pos);
                let target = (origin.0 + off.0, origin.1 + off.1);
                // the quill follows the caret closely but smoothly
                let k = 1.0 - (-dt * 30.0).exp();
                let p = lerp(self.cursor.pos, target, k);
                self.set_pos(p);
                if shown >= total_chars {
                    st.t = 0.0;
                    if dist(self.cursor.pos, target) < 1.5 {
                        self.cursor.writing = false;
                        return Some(0.0);
                    }
                }
                None
            }
            Act::Type { text, submit } => {
                if !st.started {
                    st.started = true;
                    st.aux = 0.0;
                }
                st.aux += dt * self.type_cps;
                while (st.idx as f32) < st.aux && st.idx < text.len() {
                    let ch = text[st.idx];
                    let r = if ch == '\n' { host.press_enter() } else { host.type_text(&ch.to_string()) };
                    if let Err(e) = r {
                        *result = Some(format!("error: typing failed: {e}"));
                        return Some(0.0);
                    }
                    st.idx += 1;
                }
                if st.idx >= text.len() {
                    if *submit {
                        if let Err(e) = host.press_enter() {
                            *result = Some(format!("error: Enter failed: {e}"));
                        }
                    }
                    if result.is_none() {
                        *result = Some(format!("typed {} characters", text.len()));
                    }
                    Some(0.0)
                } else {
                    None
                }
            }
            Act::Wheel { dx, dy } => {
                if !host.input_allowed() {
                    *blocked = true;
                } else if let Err(e) = host.scroll(g.global(self.cursor.pos), *dx, *dy) {
                    *result = Some(format!("error: scrolling failed: {e}"));
                }
                Some(dt)
            }
            Act::Keys(chord) => {
                if !host.input_allowed() {
                    *blocked = true;
                } else if let Err(e) = host.press_keys(chord) {
                    *result = Some(format!("error: the key was not pressed: {e}"));
                }
                Some(dt)
            }
            Act::Mode(m) => {
                self.cursor.mode = *m;
                if *m == CursorMode::Pointer {
                    self.cursor.writing = false;
                }
                Some(dt)
            }
            Act::Fx(fx) => {
                match fx {
                    Fx::EraseStroke { drawing, stroke } => {
                        if let Some(d) = world.drawings.get_mut(drawing.as_str()) {
                            d.strokes.retain(|s| s.id != *stroke);
                            if d.strokes.is_empty() {
                                world.drawings.remove(drawing.as_str());
                            }
                        }
                        world.bump();
                    }
                    Fx::ClearDrawing(None) => {
                        world.drawings.clear();
                        world.bump();
                    }
                    Fx::ClearDrawing(Some(n)) => {
                        world.drawings.remove(n.as_str());
                        world.bump();
                    }
                    Fx::TextClear(None) => {
                        world.texts.clear();
                        world.bump();
                    }
                    Fx::TextClear(Some(n)) => {
                        world.texts.remove(n.as_str());
                        world.bump();
                    }
                }
                Some(dt)
            }
            Act::GlideDrawing { name, to } => {
                let Some(d) = world.drawings.get_mut(name.as_str()) else { return Some(dt) };
                if !st.started {
                    st.started = true;
                    st.from = d.offset;
                }
                st.t += dt;
                let total = 0.45;
                d.offset = lerp(st.from, *to, ease(st.t / total));
                world.touch_drawing(name);
                if st.t >= total { Some(st.t - total) } else { None }
            }
            Act::GlideText { name, to } => {
                let Some(t) = world.texts.get_mut(name.as_str()) else { return Some(dt) };
                if !st.started {
                    st.started = true;
                    st.from = t.pos;
                }
                st.t += dt;
                let total = 0.45;
                t.pos = lerp(st.from, *to, ease(st.t / total));
                world.touch_text(name);
                if st.t >= total { Some(st.t - total) } else { None }
            }
            Act::ShotGrow { a, b, ms } => {
                st.t += dt;
                let total = *ms / 1000.0;
                let u = ease(st.t / total);
                let corner = lerp(*a, *b, u);
                self.set_pos(corner);
                self.shot = Some(ShotView { a: *a, b: corner, flash: 0.0 });
                if st.t >= total { Some(st.t - total) } else { None }
            }
            Act::ShotSave { rect, stem } => {
                if let Some(s) = self.shot.as_mut() {
                    s.flash = 1.0;
                }
                match host.screenshot(*rect, stem) {
                    Ok(path) => *result = Some(format!("saved {path}")),
                    Err(e) => *result = Some(format!("error: {e}")),
                }
                Some(dt)
            }
            Act::ShotClear => {
                self.shot = None;
                Some(dt)
            }
            Act::Clean(on) => {
                host.clean_view(*on);
                Some(dt)
            }
            Act::Blocked => {
                *blocked = true;
                Some(dt)
            }
            Act::Switch { target } => {
                if !st.started {
                    st.started = true;
                    match host.switch_monitor(target) {
                        Err(e) => {
                            *result = Some(format!("error: {e}"));
                            return Some(dt);
                        }
                        Ok(None) => {
                            *result = Some("you are already on that screen".into());
                            return Some(dt);
                        }
                        Ok(Some(_)) => {}
                    }
                }
                st.t += dt;
                match host.switch_status() {
                    Switch::Busy if st.t < 8.0 => None,
                    Switch::Busy => {
                        *result = Some("error: the desktop did not move Autumn Air to the other screen in time".into());
                        Some(0.0)
                    }
                    Switch::Failed(e) => {
                        *result = Some(format!("error: {e}"));
                        Some(dt)
                    }
                    // the video of the new screen should have started: give a picture a few seconds
                    Switch::Done { message, picture } if picture || st.t >= 8.0 => {
                        *result = Some(if picture { message } else { format!("{message} Its picture has not arrived yet: the desktop may be asking the user to allow screen sharing for this screen.") });
                        Some(0.0)
                    }
                    Switch::Done { .. } => None,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::parse_call;
    use serde_json::json;

    #[derive(Default)]
    struct Rec {
        log: Vec<String>,
    }
    impl Host for Rec {
        fn pointer_down(&mut self, p: P, b: Button) {
            self.log.push(format!("down {:.0},{:.0} {:?}", p.0, p.1, b));
        }
        fn pointer_move(&mut self, _p: P) {}
        fn pointer_up(&mut self, p: P, b: Button) {
            self.log.push(format!("up {:.0},{:.0} {:?}", p.0, p.1, b));
        }
        fn type_text(&mut self, s: &str) -> Result<(), String> {
            self.log.push(format!("type {s}"));
            Ok(())
        }
        fn press_enter(&mut self) -> Result<(), String> {
            self.log.push("enter".into());
            Ok(())
        }
        fn scroll(&mut self, p: P, dx: i32, dy: i32) -> Result<(), String> {
            self.log.push(format!("wheel {:.0},{:.0} {dx},{dy}", p.0, p.1));
            Ok(())
        }
        fn press_keys(&mut self, c: &Chord) -> Result<(), String> {
            self.log.push(format!("keys {}{}", if c.ctrl { "ctrl+" } else { "" }, c.key));
            Ok(())
        }
        fn screenshot(&mut self, r: (f32, f32, f32, f32), stem: &str) -> Result<String, String> {
            self.log.push(format!("shot {stem} {:.0}x{:.0}", r.2, r.3));
            Ok(format!("/tmp/{stem}.png"))
        }
    }

    #[test]
    fn pointing_covers_every_press_and_nothing_else() {
        let calls = [("text_write", json!({"name": "main", "text": "hi", "x": 10, "y": 10}), false), ("click", json!({"x": 500, "y": 60}), true), ("scroll", json!({"x": 500, "y": 60, "direction": "down"}), true)];
        for (name, args, points) in calls {
            let mut d = Director::new(Geometry { origin: (0.0, 0.0), size: (1000.0, 500.0) }, Box::new(EstimatedMetrics));
            let (mut w, mut h) = (World::default(), Rec::default());
            d.submit(1, vec![parse_call(name, &args).unwrap()]);
            // ticks it said so before the first event reached the desktop
            let mut ahead = 0;
            while d.busy() {
                let before = d.pointing();
                let sent = h.log.len();
                d.tick(1.0 / 60.0, &mut w, &mut h);
                assert!(before || h.log.len() == sent, "{name}: an event nobody was told about");
                ahead += (before && h.log.is_empty()) as u32;
            }
            assert_eq!(ahead > 3, points, "{name}: {ahead}");
            assert!(!d.pointing());
        }
    }

    fn run(calls: Vec<(&str, serde_json::Value)>) -> (Vec<String>, Vec<String>, World) {
        let geo = Geometry { origin: (100.0, 50.0), size: (1000.0, 500.0) };
        let mut d = Director::new(geo, Box::new(EstimatedMetrics));
        let mut w = World::default();
        let mut h = Rec::default();
        let steps = calls.iter().map(|(n, a)| parse_call(n, a).unwrap()).collect();
        d.submit(7, steps);
        let mut guard = 0;
        while d.busy() && guard < 20000 {
            d.tick(0.016, &mut w, &mut h);
            guard += 1;
        }
        let done = d.take_done();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].0, 7);
        (done.into_iter().next().unwrap().1, h.log, w)
    }

    #[test]
    fn click_goes_to_the_mapped_place() {
        let (res, log, _) = run(vec![("click", json!({"x": 500, "y": 500}))]);
        assert_eq!(res, vec!["ok"]);
        assert_eq!(log, vec!["down 600,300 Left", "up 600,300 Left"]);
    }

    #[test]
    fn a_double_click_the_wheel_and_keys() {
        let (res, log, _) = run(vec![
            ("click", json!({"x": 500, "y": 500, "count": 2})),
            ("scroll", json!({"x": 100, "y": 200, "direction": "down", "steps": 2})),
            ("key", json!({"keys": "ctrl+t"})),
            ("key", json!({"keys": "Down", "times": 2})),
        ]);
        assert_eq!(res, vec!["ok"; 4]);
        assert_eq!(log, vec!["down 600,300 Left", "up 600,300 Left", "down 600,300 Left", "up 600,300 Left", "wheel 200,150 0,1", "wheel 200,150 0,1", "keys ctrl+t", "keys down", "keys down"]);
    }

    #[test]
    fn highlight_draws_a_box_around_each_thing() {
        let (res, log, w) = run(vec![("highlight", json!({"boxes": [{"x": 500, "y": 500, "w": 100, "h": 40}, {"x": 995, "y": 5, "w": 10, "h": 10}]}))]);
        assert_eq!(res, vec!["2 boxes drawn in drawing \"highlight\""]);
        assert!(log.is_empty(), "nothing is clicked");
        let d = &w.drawings["highlight"];
        // 100 x 40 units around the middle and 4 pixels more on every side (the screen is 1000 x 500 pixels)
        assert_eq!((d.strokes[0].pts[0], d.strokes[0].pts[2]), ((446.0, 472.0), (554.0, 528.0)));
        assert!(d.strokes[0].closed && d.strokes[0].shown >= 1.0);
        assert_eq!(d.strokes[1].pts[1], (1000.0, 0.0), "it stays on the screen");
    }

    #[test]
    fn chain_with_delay_and_drawing_and_text() {
        let (res, log, w) = run(vec![
            ("draw", json!({"drawing": "box", "points": [{"x": 100, "y": 100}, {"x": 300, "y": 100}, {"x": 300, "y": 300}], "color": "red"})),
            ("text_write", json!({"name": "main", "x": 400, "y": 50, "text": "Hello\nworld"})),
            ("click", json!({"x": 10, "y": 10, "delay_ms": 300})),
            ("draw_erase_stroke", json!({"drawing": "box", "stroke": 1})),
            ("type_text", json!({"text": "hi", "submit": true})),
            ("screenshot", json!({"x1": 100, "y1": 100, "x2": 400, "y2": 300})),
            ("text_clear", json!({"name": "nothing"})),
        ]);
        assert!(res[0].starts_with("stroke 1 added"), "{res:?}");
        assert_eq!(res[1], "text box \"main\" written");
        assert!(res[3] == "ok" && w.drawings.is_empty());
        assert!(res[4].starts_with("typed 2"));
        assert!(res[5].starts_with("saved"));
        assert!(res[6].starts_with("error:"));
        assert!(w.texts["main"].shown == 11);
        assert_eq!(log, vec!["down 110,55 Left", "up 110,55 Left", "type h", "type i", "enter", "shot screenshot 300x100"]);
    }

    /// two screens, the second takes a moment to arrive
    struct Two {
        on: usize,
        polls: u32,
        asked: Option<String>,
    }
    impl Host for Two {
        fn pointer_down(&mut self, _: P, _: Button) {}
        fn pointer_move(&mut self, _: P) {}
        fn pointer_up(&mut self, _: P, _: Button) {}
        fn type_text(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn press_enter(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn screenshot(&mut self, _: (f32, f32, f32, f32), _: &str) -> Result<String, String> {
            Err("no".into())
        }
        fn switch_monitor(&mut self, t: &str) -> Result<Option<String>, String> {
            let names = ["DP-1", "HDMI-A-1"];
            let to = match t {
                "next" => (self.on + 1) % 2,
                "1" | "DP-1" => 0,
                "2" | "HDMI-A-1" => 1,
                _ => return Err(format!("there is no screen \"{t}\"")),
            };
            if to == self.on {
                return Ok(None);
            }
            self.on = to;
            self.polls = 0;
            self.asked = Some(names[to].into());
            Ok(Some(names[to].into()))
        }
        fn switch_status(&mut self) -> Switch {
            self.polls += 1;
            if self.polls < 5 {
                Switch::Busy
            } else {
                Switch::Done { message: format!("now on {}", self.asked.clone().unwrap()), picture: self.polls > 30 }
            }
        }
    }

    #[test]
    fn switching_screens_waits_for_the_move_and_the_picture() {
        let geo = Geometry { origin: (0.0, 0.0), size: (1000.0, 500.0) };
        let mut d = Director::new(geo, Box::new(EstimatedMetrics));
        let mut w = World::default();
        let mut h = Two { on: 0, polls: 0, asked: None };
        let calls = [("switch_monitor", json!({"monitor": "2"})), ("switch_monitor", json!({"screen": "HDMI-A-1"})), ("switch_monitor", json!({"monitor": 7})), ("switch_monitor", json!({"monitor": "next"}))];
        d.submit(1, calls.iter().map(|(n, a)| parse_call(n, a).unwrap()).collect());
        let mut guard = 0;
        while d.busy() && guard < 20000 {
            d.tick(0.016, &mut w, &mut h);
            guard += 1;
        }
        let res = d.take_done().remove(0).1;
        assert_eq!(res[0], "now on HDMI-A-1", "{res:?}");
        assert_eq!(res[1], "you are already on that screen");
        assert!(res[2].starts_with("error: there is no screen \"7\""), "{res:?}");
        assert_eq!(res[3], "now on DP-1");
        assert!(parse_call("switch_monitor", &json!({})).is_err());
    }

    #[test]
    fn drag_follows_the_points() {
        let (res, log, _) = run(vec![("drag", json!({"points": [{"x": 0, "y": 0}, {"x": 1000, "y": 1000, "ms": 200}]}))]);
        assert_eq!(res, vec!["ok"]);
        assert_eq!(log, vec!["down 100,50 Left", "up 1100,550 Left"]);
    }
}
