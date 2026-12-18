//! The part of the conversation that is kept: the latest user requests (typed or heard) with what the
//! agent did about each. No video is kept. It is a sliding window: when the 101st request arrives the
//! oldest one (with its answers) leaves.
use crate::feed::Source;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub source: Source,
    /// wall-clock time of day, e.g. "14:03:22"
    pub at: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Call {
    pub name: String,
    /// the arguments as a JSON text
    pub args: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Turn {
    pub at: String,
    pub calls: Vec<Call>,
    pub results: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Exchange {
    pub requests: Vec<Request>,
    pub turns: Vec<Turn>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct History {
    pub exchanges: VecDeque<Exchange>,
    pub limit: usize,
    /// rough token budget of the whole history; the oldest goes first when it is exceeded
    pub max_tokens: usize,
}

pub fn request_line(r: &Request) -> String {
    match r.source {
        Source::Voice => format!("[{}] The user said (voice): {}", r.at, r.text),
        Source::Text => format!("[{}] The user typed: {}", r.at, r.text),
    }
}

impl History {
    pub fn new(limit: usize, max_tokens: usize) -> History {
        History { exchanges: VecDeque::new(), limit: limit.max(1), max_tokens }
    }
    pub fn load(path: &Path, limit: usize, max_tokens: usize) -> History {
        let mut h: History = std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_else(|| History::new(limit, max_tokens));
        h.limit = limit.max(1);
        h.max_tokens = max_tokens;
        h.trim();
        h
    }
    pub fn save(&self, path: &Path) {
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(s) = serde_json::to_string(self) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }
    pub fn request_count(&self) -> usize {
        self.exchanges.iter().map(|e| e.requests.len()).sum()
    }

    /// Record one step of the agent. New requests open a new exchange; a step without any continues the
    /// last one (the agent acting on its own after an answer).
    pub fn record(&mut self, requests: Vec<Request>, turn: Turn) {
        if !requests.is_empty() || self.exchanges.is_empty() {
            self.exchanges.push_back(Exchange { requests, turns: vec![turn] });
        } else {
            self.exchanges.back_mut().unwrap().turns.push(turn);
        }
        self.trim();
    }

    /// A user request that the agent did not act on (it waited): kept so the agent knows what was said.
    pub fn record_request_only(&mut self, requests: Vec<Request>) {
        if !requests.is_empty() {
            self.exchanges.push_back(Exchange { requests, turns: vec![] });
            self.trim();
        }
    }

    pub fn trim(&mut self) {
        while self.request_count() > self.limit && self.exchanges.len() > 1 {
            self.exchanges.pop_front();
        }
        // a first exchange that was never closed by a request is only worth keeping while it fits
        while self.tokens() > self.max_tokens && !self.exchanges.is_empty() {
            let first = self.exchanges.front_mut().unwrap();
            if first.turns.len() > 1 {
                first.turns.remove(0);
            } else if self.exchanges.len() > 1 {
                self.exchanges.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn drop_oldest(&mut self, n: usize) {
        for _ in 0..n {
            if self.exchanges.len() > 1 {
                self.exchanges.pop_front();
            }
        }
    }

    pub fn tokens(&self) -> usize {
        let mut chars = 0usize;
        for e in &self.exchanges {
            for r in &e.requests {
                chars += r.text.len() + 48;
            }
            for t in &e.turns {
                for c in &t.calls {
                    chars += c.name.len() + c.args.len() + 24;
                }
                for r in &t.results {
                    chars += r.len() + 16;
                }
            }
        }
        chars / 3 + 1
    }

    /// OpenAI-style messages (without the system prompt)
    pub fn messages(&self) -> Vec<Value> {
        let mut out = vec![];
        let mut n = 0u64;
        for e in &self.exchanges {
            for r in &e.requests {
                out.push(json!({"role": "user", "content": request_line(r)}));
            }
            for t in &e.turns {
                let mut calls = vec![];
                let mut ids = vec![];
                for c in &t.calls {
                    n += 1;
                    let id = format!("call_{n}");
                    calls.push(json!({"id": id, "type": "function", "function": {"name": c.name, "arguments": c.args}}));
                    ids.push(id);
                }
                // an answer that is not directly after a request or a result says when it happened
                if e.requests.is_empty() && std::ptr::eq(t, &e.turns[0]) {
                    out.push(json!({"role": "user", "content": format!("[{}] (the screen video of this moment is not kept)", t.at)}));
                }
                out.push(json!({"role": "assistant", "content": "", "tool_calls": calls}));
                for (i, id) in ids.iter().enumerate() {
                    out.push(json!({"role": "tool", "tool_call_id": id, "content": t.results.get(i).cloned().unwrap_or_else(|| "ok".into())}));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req(i: usize) -> Request {
        Request { source: Source::Text, at: "10:00:00".into(), text: format!("request {i}") }
    }
    fn turn() -> Turn {
        Turn { at: "10:00:01".into(), calls: vec![Call { name: "click".into(), args: "{\"x\":1,\"y\":2}".into() }], results: vec!["ok".into()] }
    }
    #[test]
    fn keeps_the_latest_hundred_requests() {
        let mut h = History::new(100, 10_000_000);
        for i in 0..130 {
            h.record(vec![req(i)], turn());
        }
        assert_eq!(h.request_count(), 100);
        assert_eq!(h.exchanges.front().unwrap().requests[0].text, "request 30");
        assert_eq!(h.exchanges.back().unwrap().requests[0].text, "request 129");
        let m = h.messages();
        assert_eq!(m.len(), 100 * 3);
        assert_eq!(m[0]["role"], "user");
        assert_eq!(m[1]["role"], "assistant");
        assert_eq!(m[2]["role"], "tool");
    }
    #[test]
    fn autonomous_steps_continue_the_last_exchange() {
        let mut h = History::new(100, 10_000_000);
        h.record(vec![req(0)], turn());
        h.record(vec![], turn());
        assert_eq!(h.exchanges.len(), 1);
        assert_eq!(h.exchanges[0].turns.len(), 2);
        assert_eq!(h.messages().len(), 1 + 2 + 2);
    }
}
