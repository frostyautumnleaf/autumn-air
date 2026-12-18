//! The live inputs of the agent: screen frames (from the capture thread), what the user says or types
//! (from the speech thread and the text box) and a clock they all share.
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct Clock(Instant);
impl Clock {
    pub fn start() -> Clock {
        Clock(Instant::now())
    }
    /// seconds since the program started: the time every frame and event is stamped with
    pub fn now(&self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }
}

pub struct Frame {
    pub t: f64,
    pub w: u32,
    pub h: u32,
    pub jpeg: Vec<u8>,
}

#[derive(Default)]
pub struct Feed {
    frames: Mutex<VecDeque<Arc<Frame>>>,
}

impl Feed {
    pub fn push(&self, f: Frame) {
        let mut q = self.frames.lock().unwrap();
        let t = f.t;
        q.push_back(Arc::new(f));
        while q.front().is_some_and(|f| t - f.t > 10.0) {
            q.pop_front();
        }
    }
    /// frames newer than `t`, oldest first (they stay in the ring)
    pub fn since(&self, t: f64) -> Vec<Arc<Frame>> {
        self.frames.lock().unwrap().iter().filter(|f| f.t > t).cloned().collect()
    }
    pub fn newest(&self) -> Option<Arc<Frame>> {
        self.frames.lock().unwrap().back().cloned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Source {
    Voice,
    Text,
}

#[derive(Clone, Debug)]
pub struct UserEvent {
    pub source: Source,
    pub t0: f64,
    pub t1: f64,
    pub text: String,
}

#[derive(Default)]
struct InboxState {
    events: Vec<UserEvent>,
    speaking_since: Option<f64>,
    /// utterances heard and being turned into text
    transcribing: u32,
    generation: u64,
}

/// what the user did since the agent last looked; the agent sleeps on it
#[derive(Default)]
pub struct Inbox {
    s: Mutex<InboxState>,
    cv: Condvar,
}

impl Inbox {
    pub fn push(&self, e: UserEvent) {
        let mut s = self.s.lock().unwrap();
        s.events.push(e);
        s.generation += 1;
        self.cv.notify_all();
    }
    pub fn speaking(&self, since: Option<f64>) {
        let mut s = self.s.lock().unwrap();
        if s.speaking_since.is_some() != since.is_some() {
            s.generation += 1;
            self.cv.notify_all();
        }
        s.speaking_since = since;
    }
    pub fn transcribing(&self, delta: i32) {
        let mut s = self.s.lock().unwrap();
        s.transcribing = (s.transcribing as i32 + delta).max(0) as u32;
        s.generation += 1;
        self.cv.notify_all();
    }
    pub fn is_transcribing(&self) -> bool {
        self.s.lock().unwrap().transcribing > 0
    }
    pub fn speaking_since(&self) -> Option<f64> {
        self.s.lock().unwrap().speaking_since
    }
    pub fn take(&self) -> Vec<UserEvent> {
        std::mem::take(&mut self.s.lock().unwrap().events)
    }
    pub fn has_events(&self) -> bool {
        !self.s.lock().unwrap().events.is_empty()
    }
    pub fn generation(&self) -> u64 {
        self.s.lock().unwrap().generation
    }
    /// sleep until something happens (a request, the user starting to speak) or `d` has passed
    pub fn wait_change(&self, since_generation: u64, d: Duration) -> bool {
        let s = self.s.lock().unwrap();
        let (s, _) = self.cv.wait_timeout_while(s, d, |s| s.generation == since_generation).unwrap();
        s.generation != since_generation
    }
    pub fn wake(&self) {
        let mut s = self.s.lock().unwrap();
        s.generation += 1;
        self.cv.notify_all();
    }
}
