//! The agent loop.
//!
//! Each step: take the screen frames of the time since the last step (thinned to a token budget), what
//! the user said or typed, and the list of what the agent has on the screen; send them to the model as
//! the last message of a chat whose earlier part is the system prompt and the history (the latest user
//! requests and the agent's answers, no video); read the tool calls; play them on the stage in order.
//! The last message is thrown away after the answer, and the backend's cache is told where it starts
//! (`strata_anchors`), so a step costs only the new text and the new frames, however long it runs.
use crate::config::{Config, VideoMode};
use crate::feed::{Clock, Feed, Frame, Inbox, Source, UserEvent};
use crate::history::{Call, History, Request, Turn};
use crate::paths::Paths;
use crate::strata::{ChatError, Client};
use crate::tools::{self, Op, Step};
use crate::world::{P, World};
use base64::Engine as _;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// how long after the user's last request the agent may click and type on its own
pub const AUTONOMY_SECS: u64 = 600;

pub enum Cmd {
    Batch(u64, Vec<Step>),
    SkipWait,
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AgentState {
    Idle = 0,
    Listening = 1,
    Thinking = 2,
    Acting = 3,
}

#[derive(Default)]
pub struct Status {
    state: AtomicU8,
    pub step_ms: AtomicU32,
    pub prompt_tokens: AtomicU32,
    pub reused_tokens: AtomicU32,
    pub steps: AtomicU64,
    pub error: Mutex<String>,
    pub requests: AtomicU32,
}

impl Status {
    pub fn set(&self, s: AgentState) {
        self.state.store(s as u8, Ordering::Relaxed);
    }
    pub fn get(&self) -> AgentState {
        match self.state.load(Ordering::Relaxed) {
            1 => AgentState::Listening,
            2 => AgentState::Thinking,
            3 => AgentState::Acting,
            _ => AgentState::Idle,
        }
    }
    pub fn set_error(&self, e: &str) {
        *self.error.lock().unwrap() = e.to_string();
    }
}

/// The monitors, and the one the agent is on. The list is fixed for a run; the rest changes when it switches.
#[derive(Default)]
pub struct Screens {
    names: Mutex<Vec<String>>,
    current: Mutex<String>,
    /// what the agent has on the screens it is not on (kept there until it comes back)
    elsewhere: Mutex<String>,
}

impl Screens {
    pub fn new(names: Vec<String>, current: &str) -> Screens {
        Screens { names: Mutex::new(names), current: Mutex::new(current.to_string()), elsewhere: Mutex::new(String::new()) }
    }
    pub fn names(&self) -> Vec<String> {
        self.names.lock().unwrap().clone()
    }
    pub fn set(&self, current: &str, elsewhere: &str) {
        *self.current.lock().unwrap() = current.to_string();
        *self.elsewhere.lock().unwrap() = elsewhere.to_string();
    }
    /// the line of a step that says which screen this is; None with a single screen
    pub fn note(&self) -> Option<String> {
        let names = self.names.lock().unwrap();
        if names.len() < 2 {
            return None;
        }
        let cur = self.current.lock().unwrap();
        let n = names.iter().position(|x| *x == *cur).map(|i| i + 1).unwrap_or(1);
        let mut s = format!("You are on screen {} of {} ({}); the video is this screen.", n, names.len(), cur);
        let e = self.elsewhere.lock().unwrap();
        if !e.is_empty() {
            s.push_str(&format!(" Kept on the other screens: {e}."));
        }
        Some(s)
    }
}

pub struct Env {
    pub screens: Arc<Screens>,
    pub cfg: Config,
    pub paths: Paths,
    pub clock: Clock,
    pub feed: Arc<Feed>,
    pub inbox: Arc<Inbox>,
    pub world: Arc<Mutex<World>>,
    pub status: Arc<Status>,
    pub stop: Arc<AtomicBool>,
    /// the user paused the agent: nothing is sent to the model, the video is skipped
    pub paused: Arc<AtomicBool>,
    /// the agent's cursor in 0..1000 units, kept up to date by the stage
    pub cursor: Arc<Mutex<P>>,
}

/// to and from the stage (the main thread)
pub struct Link {
    pub to_stage: Sender<Cmd>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
    pub done: Receiver<(u64, Vec<String>)>,
}

impl Link {
    fn send(&self, c: Cmd) {
        let _ = self.to_stage.send(c);
        (self.wake)();
    }
}

pub fn system_prompt(screens: &[String], shot: bool) -> String {
    let mut p = "You are Autumn, a small autumn spirit that lives on the user's desktop and helps them. You have no body: you see the user's screen as a live video, you hear what they say (it reaches you as text) and you act only by calling tools. The cursor you move is your own; it is not the user's mouse.\n\
\n\
How a step works\n\
- Every step you get a piece of the live screen video (timestamped frames, about 24 a second), then anything the user said or typed, then the list of what you have put on the screen.\n\
- Coordinates are 0 to 1000 across the width and 0 to 1000 down the height of the screen: (0,0) is the top-left corner, (1000,1000) the bottom-right.\n\
- Only act for the user. Never click, drag or type unless the user has asked you to do something (by voice or text); without a request you may only wait, write, draw or take a screenshot. Speech that is not meant for you (the user talking to someone else, reading aloud, a video playing) is not a request: ignore it and wait.
- Answer every step with tool calls only, never with plain text. When there is nothing to do, call wait. Do not invent tasks: if the user asked for nothing and nothing needs you, wait 1500 to 4000 milliseconds.\n\
- Several tool calls in one answer run one after the other. Put them all in the same answer (do not squeeze two actions into one call), and use delay_ms on a call to pause before it, for example to let a page load.\n\
- Look at the video to see what your last actions did before you do more. Do not repeat an action that already worked.\n\
\n\
Talking to the user\n\
- Talk by writing on the screen with text_write, in plain words without emoji. Keep one text box (named \"main\") for what you say, and write into it again to replace the words. Keep the words short. Your companion's icon sits at the top middle of the screen (about x 430 to 570, y 0 to 250). The user sees it, but it is not in your pictures: never write over that place. Put your words just below it (around x 300 to 700, y 280 to 380) or in a quiet corner, where they do not cover what the user is working on.\n\
- A box you made only for a moment (a question, a notice) must be removed with text_clear when it is no longer needed.\n\
- When the user is speaking, wait until they have finished.\n\
\n\
Acting on the desktop\n\
- click, click_hold, drag, scroll, type_text and key act on the real desktop. Click a text field before you type into it. Never delete, buy, send, close or change anything the user did not ask for; when unsure, ask in a text box first.\n\
- To show where something is, put a box around it with highlight; use draw for other marks (circle, underline, arrow). Remove them afterwards with draw_clear. Give every drawing a name.\n\
- screenshot saves a picture of a rectangle of the screen for the user.".to_string();
    if screens.len() >= 2 {
        let list: Vec<String> = screens.iter().enumerate().map(|(i, n)| format!("{} = {}", i + 1, n)).collect();
        p.push_str(&format!("\n\nSeveral screens\n- The user has {} screens: {}. You see and work on one at a time; every step says which one you are on, and the video is that screen.\n- switch_monitor moves you to another screen: your companion, your cursor and everything you write and draw go there, and from the next step the video is the new screen's. Use it when the user asks you to look at or work on another screen, or when what you need is there; otherwise stay where you are.\n- Coordinates always mean the screen you are on. Your drawings and text boxes stay on the screen where you made them and are there again when you return.", screens.len(), list.join(", ")));
    }
    if shot {
        // the screen arrives as one picture a step, the way a computer-use tool answers: what it shows is the screen right now
        p = p
            .replace("you see the user's screen as a live video", "you see the user's screen as a screenshot at every step")
            .replace("Every step you get a piece of the live screen video (timestamped frames, about 24 a second), then", "Every step you get a screenshot of the screen as it is at that moment (you do not see what happened between two steps), then")
            .replace("Look at the video to see", "Look at the screenshot to see")
            .replace("the video is", "the screenshot is")
            .replace("the video are", "the screenshot are");
    }
    p
}

fn clock_time() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// the text of the last message of a step (the video part goes with it)
#[allow(clippy::too_many_arguments)]
pub fn compose_tail(now: f64, t0: f64, t1: f64, n_frames: usize, shot: bool, events: &[UserEvent], speaking_since: Option<f64>, transcribing: bool, cursor: P, world: &World, screen: Option<&str>) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    if shot {
        let _ = writeln!(s, "[time {} | session {:.1}s | screenshot taken at {:.1}s]", clock_time(), now, t1);
    } else {
        let _ = writeln!(s, "[time {} | session {:.1}s | video {:.1}s to {:.1}s, {} frames]", clock_time(), now, t0, t1, n_frames);
    }
    for e in events {
        match e.source {
            Source::Voice => {
                let _ = writeln!(s, "The user said (voice, {:.1}s to {:.1}s): {}", e.t0, e.t1, e.text);
            }
            Source::Text => {
                let _ = writeln!(s, "The user typed (at {:.1}s): {}", e.t0, e.text);
            }
        }
    }
    if let Some(t) = speaking_since {
        let _ = writeln!(s, "The user is speaking right now (since {:.1}s) and has not finished: wait for them.", t);
    }
    if speaking_since.is_none() && transcribing {
        let _ = writeln!(s, "The user has just spoken: the words are being turned into text and arrive in a moment.");
    }
    if let Some(n) = screen {
        let _ = writeln!(s, "{n}");
    }
    let _ = writeln!(s, "Your cursor is at ({:.0},{:.0}).", cursor.0, cursor.1);
    let _ = writeln!(s, "What you have on the screen:\n{}", world.summary());
    s
}

/// Frames for one step: at most what fits the token budget, always an even number (the model reads
/// them in pairs), thinned evenly and keeping the newest one.
/// how the model reads what it is sent of the screen
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Reader {
    /// Qwen: video, two frames to a group of 32-pixel cells
    #[default]
    Video,
    /// Gemma 4: every frame a picture of 48-pixel cells (1120 tokens at most)
    Gemma,
    /// Muse-Glimmer: every frame a picture of 28-pixel cells (1024 tokens at most)
    Muse,
}

impl Reader {
    pub fn of(gemma: bool, muse: bool) -> Reader {
        if muse {
            Reader::Muse
        } else if gemma {
            Reader::Gemma
        } else {
            Reader::Video
        }
    }
    /// each frame is read as a picture of its own
    pub fn pictures(self) -> bool {
        self != Reader::Video
    }
    /// the side of the cells the model cuts a picture into
    pub fn cell(self) -> u32 {
        match self {
            Reader::Video => 32,
            Reader::Gemma => 48,
            Reader::Muse => 28,
        }
    }
    fn most_tokens(self) -> u32 {
        match self {
            Reader::Video => u32::MAX,
            Reader::Gemma => 1120,
            Reader::Muse => 1024,
        }
    }
}

/// The size of a screenshot for Muse-Glimmer, which reads at most 1024 cells of a picture: the way Autumn Natter's computer use sizes it (`fit_size` in its
/// `screen.rs`), the longest side at most 1008 pixels (the screen is not enlarged), both sides rounded to whole cells of the model, at least one cell.
/// A 1920 x 1080 screen becomes 1008 x 560. The other models read the screen at its own size: a screen made smaller blurs small text and buttons and
/// moves the places the model points at.
pub fn shot_size(w: u32, h: u32, cell: u32) -> (u32, u32) {
    let cell = cell.max(1);
    let top = ((1008 / cell).max(1) * cell) as f64;
    let k = (top / w.max(h).max(1) as f64).min(1.0);
    let snap = |v: u32| {
        let cells = (v as f64 * k / cell as f64).round_ties_even().max(1.0) as u32;
        (cells * cell).clamp(cell, top as u32)
    };
    (snap(w), snap(h))
}

/// video tokens of one group of two frames of this size (32-pixel cells)
pub fn group_tokens(w: u32, h: u32) -> u32 {
    (w.div_ceil(32).max(1)) * (h.div_ceil(32).max(1))
}

/// what one step may spend on video: the setting, or (0) six groups of the current size and at least 3200 tokens
pub fn video_budget(setting: u32, w: u32, h: u32) -> u32 {
    video_budget_for(Reader::Video, setting, w, h)
}

/// tokens of one group of two frames for the model that reads them: Qwen reads 32-pixel cells of a frame pair, Gemma 4 reads each
/// frame as a picture of 48-pixel cells (1120 tokens at most, which is what its LoRA was trained on)
pub fn group_tokens_for(reader: Reader, w: u32, h: u32) -> u32 {
    if reader.pictures() {
        let c = reader.cell();
        2 * (w.div_ceil(c).max(1) * h.div_ceil(c).max(1)).min(reader.most_tokens())
    } else {
        group_tokens(w, h)
    }
}

/// the video budget of a step: the setting, or (0) six groups for Qwen, and for Gemma two groups (four pictures: it does not
/// keep the pictures of earlier steps, so every one is read again)
pub fn video_budget_for(reader: Reader, setting: u32, w: u32, h: u32) -> u32 {
    if setting > 0 {
        setting
    } else if reader.pictures() {
        (group_tokens_for(reader, w, h) * 2).max(2000)
    } else {
        (group_tokens(w, h) * 6).max(3200)
    }
}

/// tokens of the screen as one picture: Qwen reads it as a pair of the same frame, the others as the picture it is
pub fn picture_tokens(reader: Reader, w: u32, h: u32) -> u32 {
    if reader.pictures() { group_tokens_for(reader, w, h) / 2 } else { group_tokens(w, h) }
}

/// What the system prompt and the tools take, and the least that is kept for the history, in tokens
const PROMPT_ROOM: usize = 4500;
const HISTORY_ROOM: usize = 2000;

/// The video budget of a step, no more than the context has room for: at a screen's own size six pairs of a 4K screen are 48,960 tokens, more than
/// the 32,768 of the default context. One pair is always taken.
pub fn video_room(reader: Reader, setting: u32, w: u32, h: u32, context: usize, answer: usize) -> u32 {
    let room = context.saturating_sub(PROMPT_ROOM + HISTORY_ROOM + answer) as u32;
    video_budget_for(reader, setting, w, h).min(room).max(group_tokens_for(reader, w, h))
}

pub fn pick_frames(all: Vec<Arc<Frame>>, token_budget: u32) -> Vec<Arc<Frame>> {
    pick_frames_for(Reader::Video, all, token_budget)
}

pub fn pick_frames_for(reader: Reader, all: Vec<Arc<Frame>>, token_budget: u32) -> Vec<Arc<Frame>> {
    if all.is_empty() {
        return all;
    }
    let per_group = group_tokens_for(reader, all[0].w, all[0].h);
    let max_groups = (video_budget_for(reader, token_budget, all[0].w, all[0].h) / per_group.max(1)).clamp(1, 96) as usize;
    let max_frames = max_groups * 2;
    let mut out: Vec<Arc<Frame>> = if all.len() > max_frames {
        let n = max_frames;
        (0..n).map(|i| all[(i * (all.len() - 1)) / (n - 1).max(1)].clone()).collect()
    } else {
        all
    };
    if out.len() % 2 == 1 {
        out.push(out.last().unwrap().clone());
    }
    out
}

fn video_part(frames: &[Arc<Frame>]) -> Value {
    let b64 = base64::engine::general_purpose::STANDARD;
    let fr: Vec<Value> = frames.iter().map(|f| json!({"t": (f.t * 1000.0).round() / 1000.0, "jpeg": b64.encode(&f.jpeg)})).collect();
    json!({"type": "video_frames", "frames": fr})
}

/// the screen as one picture (a screenshot step)
fn picture_part(frame: &Frame) -> Value {
    let b64 = base64::engine::general_purpose::STANDARD;
    json!({"type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{}", b64.encode(&frame.jpeg))}})
}

fn to_requests(events: &[UserEvent]) -> Vec<Request> {
    events.iter().map(|e| Request { source: e.source, at: clock_time(), text: e.text.clone() }).collect()
}

pub struct Answer {
    /// name and arguments (a JSON text) of each tool call
    pub calls: Vec<(String, String)>,
    pub prompt_tokens: u32,
    pub cached_tokens: u32,
    pub text: String,
}

/// the content of a step's last message: the text, then the screen (one picture, or the frames)
pub fn step_content(tail: &str, frames: &[Arc<Frame>], shots: bool) -> Vec<Value> {
    let mut content = vec![json!({"type": "text", "text": tail})];
    if let Some(f) = frames.last().filter(|_| shots) {
        content.push(picture_part(f));
    } else if !frames.is_empty() {
        content.push(video_part(frames));
    }
    content
}

/// The request of a step: the system prompt and the tools, the history, and the last message.
pub fn request(cfg: &Config, model: &str, system: &str, tools: &[Value], history: Vec<Value>, content: &[Value]) -> Value {
    let mut messages = vec![json!({"role": "system", "content": system})];
    messages.extend(history);
    messages.push(json!({"role": "user", "content": content}));
    json!({
        "model": model, "messages": messages, "tools": tools,
        "max_tokens": cfg.agent.max_tokens, "temperature": cfg.agent.temperature, "top_p": 0.8, "top_k": 20,
        "chat_template_kwargs": {"enable_thinking": cfg.agent.thinking},
        "strata_anchors": ["system", "last_message"],
    })
}

pub fn parse_answer(v: &Value) -> Answer {
    let m = &v["choices"][0]["message"];
    let mut calls = vec![];
    if let Some(arr) = m["tool_calls"].as_array() {
        for c in arr {
            let name = c["function"]["name"].as_str().unwrap_or("").to_string();
            let args = match &c["function"]["arguments"] {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            calls.push((name, args));
        }
    }
    Answer {
        calls,
        prompt_tokens: v["usage"]["prompt_tokens"].as_u64().unwrap_or(0) as u32,
        cached_tokens: v["timings"]["cache_n"].as_u64().or(v["usage"]["prompt_tokens_details"]["cached_tokens"].as_u64()).unwrap_or(0) as u32,
        text: m["content"].as_str().unwrap_or("").to_string(),
    }
}

/// waits of the agent itself (nothing to show on the stage): sleeps until over or the user does something
fn idle_for(env: &Env, ms: u64) {
    let gen0 = env.inbox.generation();
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end && !env.stop.load(Ordering::Relaxed) {
        let left = end.saturating_duration_since(Instant::now()).min(Duration::from_millis(100));
        if env.inbox.wait_change(gen0, left) {
            break;
        }
    }
}

pub fn run(env: Env, link: Link, client: Client, model: String) {
    let system = system_prompt(&env.screens.names(), env.cfg.video.mode == VideoMode::Screenshots);
    let tools = tools::schemas(&env.screens.names());
    let ctx = env.cfg.strata.context as usize;
    let mut history = History::load(&env.paths.history_file(), env.cfg.agent.history_requests, ctx / 2);
    let mut last_end = env.clock.now() - 0.4;
    let mut pending: Vec<UserEvent> = vec![];
    let mut batch_id = 0u64;
    let mut failures = 0u32;
    // the desktop is only touched for a user who asked for something not long ago
    let mut last_request: Option<Instant> = None;
    log::info!("agent loop started with {} earlier requests", history.request_count());

    while !env.stop.load(Ordering::Relaxed) {
        if env.paused.load(Ordering::Relaxed) {
            env.status.set(AgentState::Idle);
            last_end = env.clock.now();
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        pending.extend(env.inbox.take());
        let gen0 = env.inbox.generation();
        let speaking = env.inbox.speaking_since();
        let reader = env.cfg.video.reader();
        let shots = env.cfg.video.mode == VideoMode::Screenshots;
        let fresh = env.feed.since(last_end.max(env.clock.now() - 8.0));
        // screenshots: the screen as it is now, one picture (the newest frame, also when nothing moved since the last step but the user asked for something)
        let budget = fresh.last().map_or(0, |f| video_room(reader, env.cfg.video.token_budget, f.w, f.h, ctx, env.cfg.agent.max_tokens as usize));
        let frames = if shots { fresh.last().cloned().or_else(|| if pending.is_empty() { None } else { env.feed.newest() }).into_iter().collect() } else { pick_frames_for(reader, fresh, budget) };
        if let Some(f) = frames.first() {
            // the history gets what the context has left after the video, the system prompt and the tools
            let video = if shots { picture_tokens(reader, f.w, f.h) as usize } else { budget as usize };
            history.max_tokens = ctx.saturating_sub(video + PROMPT_ROOM + env.cfg.agent.max_tokens as usize).clamp(HISTORY_ROOM, ctx / 2);
        }
        if frames.is_empty() && pending.is_empty() {
            env.status.set(AgentState::Idle);
            env.inbox.wait_change(gen0, Duration::from_millis(60));
            continue;
        }
        // the user is in the middle of a sentence: let them finish unless something is already waiting for an answer
        if (speaking.is_some() || env.inbox.is_transcribing()) && pending.is_empty() {
            env.status.set(AgentState::Listening);
            env.inbox.wait_change(gen0, Duration::from_millis(120));
            continue;
        }
        env.status.set(AgentState::Thinking);
        let (t0, t1) = (frames.first().map(|f| f.t).unwrap_or(env.clock.now()), frames.last().map(|f| f.t).unwrap_or(env.clock.now()));
        let cursor = *env.cursor.lock().unwrap();
        let tail_text = {
            let w = env.world.lock().unwrap();
            compose_tail(env.clock.now(), t0, t1, frames.len(), shots, &pending, speaking, env.inbox.is_transcribing(), cursor, &w, env.screens.note().as_deref())
        };
        let content = step_content(&tail_text, &frames, shots);
        let build = |h: &History| request(&env.cfg, &model, &system, &tools, h.messages(), &content);
        let started = Instant::now();
        let reply = loop {
            match client.chat(&build(&history)) {
                Ok(v) => break Some(v),
                Err(ChatError::Server(code, msg)) if (code == 400 || code == 413) && history.exchanges.len() > 1 && (msg.contains("context") || msg.contains("too long") || msg.contains("exceed")) => {
                    log::warn!("the prompt does not fit the context: dropping the oldest requests");
                    history.drop_oldest((history.exchanges.len() / 4).max(1));
                }
                Err(e) => {
                    failures += 1;
                    let msg = format!("{e:?}");
                    log::warn!("the backend did not answer: {msg}");
                    env.status.set_error(&msg);
                    break None;
                }
            }
        };
        let Some(reply) = reply else {
            env.status.set(AgentState::Idle);
            idle_for(&env, (500 * failures.min(8) as u64).max(800));
            continue;
        };
        failures = 0;
        env.status.set_error("");
        let ans = parse_answer(&reply);
        env.status.step_ms.store(started.elapsed().as_millis() as u32, Ordering::Relaxed);
        env.status.prompt_tokens.store(ans.prompt_tokens, Ordering::Relaxed);
        env.status.reused_tokens.store(ans.cached_tokens, Ordering::Relaxed);
        env.status.steps.fetch_add(1, Ordering::Relaxed);
        last_end = t1.max(last_end);
        log::info!("answer in {} ms: {} prompt tokens ({} reused), {} frames, {} requests kept", started.elapsed().as_millis(), ans.prompt_tokens, ans.cached_tokens, frames.len(), history.request_count());
        let events = std::mem::take(&mut pending);
        if !events.is_empty() {
            last_request = Some(Instant::now());
        }
        let may_act = last_request.is_some_and(|t| t.elapsed() < Duration::from_secs(AUTONOMY_SECS));
        env.status.requests.store(history.request_count() as u32 + events.len() as u32, Ordering::Relaxed);

        // the calls: the ones that parse become steps, the others get their error as the result
        let mut calls: Vec<Call> = vec![];
        let mut results: Vec<Option<String>> = vec![];
        let mut steps: Vec<Step> = vec![];
        let mut step_of_call: Vec<Option<usize>> = vec![];
        for (name, args) in ans.calls.iter().take(tools::MAX_STEPS) {
            let parsed = serde_json::from_str::<Value>(args).map_err(|e| format!("the arguments are not valid JSON: {e}")).and_then(|v| tools::parse_call(name, &v));
            calls.push(Call { name: name.clone(), args: args.clone() });
            let parsed = match parsed {
                Ok(s) if s.op.is_input() && !may_act => Err("the user has not asked you to do anything, so do not click, drag or type; use text_write to ask what they want".to_string()),
                other => other,
            };
            match parsed {
                Ok(s) => {
                    step_of_call.push(Some(steps.len()));
                    steps.push(s);
                    results.push(None);
                }
                Err(e) => {
                    step_of_call.push(None);
                    results.push(Some(format!("error: {e}")));
                }
            }
        }
        if calls.is_empty() {
            if !ans.text.trim().is_empty() {
                log::info!("the model answered with text instead of a tool call: {}", ans.text.trim());
            }
            // no tool call at all counts as a short wait, so a chatty model does not spin
            calls.push(Call { name: "wait".into(), args: "{\"ms\":800}".into() });
            step_of_call.push(Some(0));
            steps.push(tools::parse_call("wait", &json!({"ms": 800})).unwrap());
            results.push(None);
        }

        let only_waits = steps.iter().all(|s| s.op.is_wait());
        let mut stage_results: Vec<String> = vec![];
        if only_waits {
            let total: u64 = steps.iter().map(|s| s.delay_ms as u64 + if let Op::Wait { ms } = s.op { ms as u64 } else { 0 }).sum();
            env.status.set(AgentState::Idle);
            let spent = started.elapsed().as_millis() as u64;
            idle_for(&env, total.saturating_sub(spent / 2).min(120_000));
            stage_results = steps.iter().map(|_| "ok".to_string()).collect();
        } else {
            batch_id += 1;
            env.status.set(AgentState::Acting);
            link.send(Cmd::Batch(batch_id, steps.clone()));
            let mut skipped = false;
            loop {
                match link.done.recv_timeout(Duration::from_millis(60)) {
                    Ok((id, r)) if id == batch_id => {
                        stage_results = r;
                        break;
                    }
                    Ok(_) => {}
                    Err(RecvTimeoutError::Timeout) => {
                        if env.stop.load(Ordering::Relaxed) {
                            // the stage may already be shutting down and will not answer
                            link.send(Cmd::Cancel);
                            break;
                        }
                        if !skipped && env.inbox.has_events() {
                            skipped = true;
                            link.send(Cmd::SkipWait);
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        }
        let final_results: Vec<String> = results
            .into_iter()
            .zip(step_of_call.iter())
            .map(|(r, s)| r.unwrap_or_else(|| s.and_then(|i| stage_results.get(i).cloned()).unwrap_or_else(|| "ok".into())))
            .collect();

        for (c, r) in calls.iter().zip(final_results.iter()) {
            let a: String = c.args.chars().take(110).collect();
            log::info!("step {}: {}({}) -> {}", env.status.steps.load(Ordering::Relaxed), c.name, a, r.chars().take(90).collect::<String>());
        }
        // only what mattered is kept: an answer that did something, or any answer to a request
        let requests = to_requests(&events);
        if !only_waits || !requests.is_empty() {
            history.record(requests, Turn { at: clock_time(), calls, results: final_results });
            history.save(&env.paths.history_file());
        }
    }
    history.save(&env.paths.history_file());
    log::info!("agent loop ended");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(t: f64) -> Arc<Frame> {
        Arc::new(Frame { t, w: 512, h: 288, jpeg: vec![0xff, 0xd8, 0xff, 0xd9] })
    }

    #[test]
    fn frames_are_thinned_to_the_budget_and_even() {
        let all: Vec<_> = (0..100).map(|i| frame(i as f64 / 24.0)).collect();
        let p = pick_frames(all, 144 * 5); // 144 tokens a group, 5 groups
        assert_eq!(p.len(), 10);
        assert!(p.first().unwrap().t < 0.01);
        assert!((p.last().unwrap().t - 99.0 / 24.0).abs() < 1e-6);
        let one = pick_frames(vec![frame(1.0)], 3200);
        assert_eq!(one.len(), 2);
    }

    #[test]
    fn gemma_takes_fewer_frames_and_counts_pictures() {
        let big = |t: f64| Arc::new(Frame { t, w: 1920, h: 1088, jpeg: vec![0xff, 0xd8, 0xff, 0xd9] });
        // 1920x1088 is 40 x 23 cells of 48 pixels: 920 tokens a picture, 1840 a group
        assert_eq!(group_tokens_for(Reader::Gemma, 1920, 1088), 1840);
        assert_eq!(group_tokens_for(Reader::Gemma, 3840, 2160), 2240, "a picture stops at 1120 tokens");
        assert_eq!(group_tokens_for(Reader::Video, 1920, 1088), group_tokens(1920, 1088));
        let all: Vec<_> = (0..100).map(|i| big(i as f64 / 24.0)).collect();
        assert_eq!(pick_frames_for(Reader::Gemma, all.clone(), 0).len(), 4, "automatic: two groups");
        assert!(pick_frames_for(Reader::Video, all, 0).len() >= 12);
        assert_eq!(video_budget_for(Reader::Gemma, 5000, 1920, 1088), 5000, "the setting wins");
    }

    #[test]
    fn tail_lists_requests_and_the_screen() {
        let mut w = World::default();
        w.texts.insert("main".into(), crate::world::TextBox { name: "main".into(), pos: (10.0, 20.0), text: "hi".into(), shown: 2, color: crate::world::Rgba::PARCHMENT, size: 26.0, thickness: 1, wrap: 400.0, rev: 0 });
        let ev = vec![UserEvent { source: Source::Voice, t0: 1.0, t1: 2.5, text: "open the browser".into() }];
        let t = compose_tail(3.0, 2.0, 3.0, 24, false, &ev, Some(2.9), false, (500.0, 500.0), &w, None);
        assert!(t.contains("The user said (voice, 1.0s to 2.5s): open the browser"));
        assert!(t.contains("speaking right now"));
        assert!(t.contains("text box \"main\" at (10,20)"));
    }

    #[test]
    fn several_screens_add_a_tool_a_prompt_section_and_a_tail_line() {
        let one = vec!["DP-1".to_string()];
        let two = vec!["DP-1".to_string(), "HDMI-A-1".to_string()];
        let has = |t: &[Value]| t.iter().any(|x| x["function"]["name"] == "switch_monitor");
        assert!(!has(&tools::schemas(&one)) && has(&tools::schemas(&two)));
        assert!(!system_prompt(&one, false).contains("switch_monitor") && system_prompt(&two, false).contains("1 = DP-1, 2 = HDMI-A-1"));
        let s = Screens::new(two.clone(), "HDMI-A-1");
        assert!(s.note().unwrap().starts_with("You are on screen 2 of 2 (HDMI-A-1)"));
        s.set("DP-1", "text boxes \"main\"");
        let n = s.note().unwrap();
        assert!(n.contains("screen 1 of 2") && n.contains("Kept on the other screens: text boxes \"main\""), "{n}");
        assert!(Screens::new(one, "DP-1").note().is_none());
        let t = compose_tail(3.0, 2.0, 3.0, 24, false, &[], None, false, (1.0, 2.0), &World::default(), Some(&n));
        assert!(t.contains("screen 1 of 2"));
    }

    #[test]
    fn answer_parsing_reads_tool_calls() {
        let v = json!({"choices": [{"message": {"content": null, "tool_calls": [
            {"id": "a", "type": "function", "function": {"name": "wait", "arguments": "{\"ms\":500}"}}]}}],
            "usage": {"prompt_tokens": 900}, "timings": {"cache_n": 600}});
        let a = parse_answer(&v);
        assert_eq!(a.calls, vec![("wait".to_string(), "{\"ms\":500}".to_string())]);
        assert_eq!((a.prompt_tokens, a.cached_tokens), (900, 600));
    }

    #[test]
    fn a_screenshot_for_muse_is_sized_like_natters() {
        // Autumn Natter's fit_size: longest side 1008 at most, whole cells of 28, never enlarged, at least one cell
        assert_eq!(shot_size(1920, 1080, 28), (1008, 560));
        assert_eq!(shot_size(2560, 1440, 28), (1008, 560));
        assert_eq!(shot_size(3840, 2160, 28), (1008, 560));
        assert_eq!(shot_size(1280, 720, 28), (1008, 560));
        assert_eq!(shot_size(800, 600, 28), (812, 588), "a small screen is not enlarged, only rounded to cells");
        assert_eq!(shot_size(1080, 1920, 28), (560, 1008));
        assert_eq!(shot_size(10, 10, 28), (28, 28));
    }

    #[test]
    fn the_video_of_a_big_screen_leaves_room_in_the_context() {
        // six pairs of a 1080p screen fit the default context
        assert_eq!(video_room(Reader::Video, 0, 1920, 1080, 32768, 640), 6 * 2040);
        // a 4K screen has 8160 tokens a pair: three of them fit, not six
        let room = video_room(Reader::Video, 0, 3840, 2160, 32768, 640);
        assert_eq!(room, 32768 - 4500 - 2000 - 640);
        let big = |t: f64| Arc::new(Frame { t, w: 3840, h: 2160, jpeg: vec![0xff, 0xd8, 0xff, 0xd9] });
        assert_eq!(pick_frames((0..100).map(|i| big(i as f64 / 24.0)).collect(), room).len(), 6);
        // however small the context is, the newest pair is sent
        assert_eq!(video_room(Reader::Video, 0, 1920, 1080, 4096, 640), 2040);
        assert_eq!(picture_tokens(Reader::Video, 2560, 1440), 3600);
        assert_eq!(picture_tokens(Reader::Gemma, 1920, 1088), 920);
    }

    #[test]
    fn muse_reads_pictures_of_28_pixel_cells() {
        assert_eq!(group_tokens_for(Reader::Muse, 1008, 560), 2 * 36 * 20);
        assert_eq!(group_tokens_for(Reader::Muse, 3840, 2160), 2048, "a picture stops at 1024 tokens");
        assert!(Reader::of(true, true) == Reader::Muse && Reader::of(true, false) == Reader::Gemma && Reader::of(false, false) == Reader::Video);
    }

    #[test]
    fn the_screenshot_prompt_does_not_talk_of_video() {
        let p = system_prompt(&[], true);
        assert!(!p.contains("live video") && !p.contains("24 a second"), "{p}");
        assert!(p.contains("screenshot"));
        assert!(system_prompt(&[], false).contains("live video"));
        let t = compose_tail(3.0, 2.0, 3.0, 1, true, &[], None, false, (1.0, 2.0), &World::default(), None);
        assert!(t.contains("screenshot taken at 3.0s") && !t.contains("frames]"), "{t}");
    }
}
