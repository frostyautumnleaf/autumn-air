//! `autumn-air --check FILE`: try the model without a desktop.
//!
//! Every line of the file is one step of the agent: a picture of a screen, what the user says, and what a good answer does. The step is
//! put together by the agent's own functions (the prompt, the tools, the frames, the request) and answered by the same backend, and the
//! answer goes through the same parser, so what is measured is what the program would do. Nothing is clicked.
//!
//! ```json
//! {"image": "desk.png", "say": "open the terminal", "expect": [{"tool": "click", "box": [12, 960, 40, 1000]}], "group": "kde"}
//! ```
//!
//! `box` is where a click counts as right, in the tools' 0..1000 units. The other keys: `voice` (it was said, not typed), `mode` (`video` or
//! `screenshots`, else the setting), `pairs` (how many pairs of frames show the screen, default 1), `cursor`, `history` (messages before this step),
//! and in `expect`: `button`, `count`, `boxes` (for `highlight`), and any other argument, which must be the same. `tool` can name several that are
//! all right, with `|` between them.
use crate::Opts;
use crate::server::start_backend;
use air_core::agent;
use air_core::config::{Config, VideoMode};
use air_core::feed::{Frame, Source, UserEvent};
use air_core::paths::Paths;
use air_core::strata::Client;
use air_core::tools::{self, Area, Button, Op};
use air_core::world::{P, World};
use air_desktop::frames::{EncodeCfg, encode};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// The prompt and the tools for one screen and for two, in both modes, as the agent sends them.
pub fn write_prompt(file: &Path) -> Result<(), String> {
    let of = |screens: &[&str]| {
        let names: Vec<String> = screens.iter().map(|s| s.to_string()).collect();
        json!({"screens": names, "video": agent::system_prompt(&names, false), "screenshots": agent::system_prompt(&names, true), "tools": tools::schemas(&names)})
    };
    let all = json!([of(&["DP-1"]), of(&["DP-1", "HDMI-A-1"]), of(&["eDP-1", "DP-2"]), of(&["DP-1", "DP-2", "HDMI-A-1"])]);
    std::fs::write(file, serde_json::to_string_pretty(&all).unwrap()).map_err(|e| format!("cannot write {}: {e}", file.display()))
}

/// width and height of a JPEG, from its frame header
fn jpeg_size(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 9 < b.len() {
        if b[i] != 0xFF {
            return None;
        }
        let (m, len) = (b[i + 1], u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize);
        if (0xC0..=0xCF).contains(&m) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
            return Some((u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32, u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32));
        }
        i += 2 + len;
    }
    None
}

/// The screen as the capture would hand it over: a PNG is compressed the way the program does it, a JPEG is taken for a frame as it is.
fn frame_of(path: &Path, cfg: &Config, shots: bool) -> Result<(Vec<u8>, u32, u32), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if let Some((w, h)) = bytes.starts_with(&[0xFF, 0xD8]).then(|| jpeg_size(&bytes)).flatten() {
        return Ok((bytes, w, h));
    }
    let pm = resvg::tiny_skia::Pixmap::decode_png(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let quality = if shots { crate::app::SHOT_QUALITY } else { cfg.video.jpeg_quality };
    let enc = EncodeCfg { max_side: cfg.video.max_side, quality, token_budget: 0, reader: cfg.video.reader(), shots, fps: 24, gpu: cfg.video.gpu };
    encode(pm.data(), pm.width(), pm.height(), pm.width() * 4, true, enc).ok_or_else(|| format!("{} could not be compressed", path.display()))
}

/// The prompt with pixels in place of 0..1000, for comparing the two (`--pixels`). The program itself always works in 0..1000.
fn in_pixels(text: &str, w: u32, h: u32) -> String {
    let (x, y) = (|n: u32| w * n / 1000, |n: u32| h * n / 1000);
    [
        (
            "Coordinates are 0 to 1000 across the width and 0 to 1000 down the height of the screen: (0,0) is the top-left corner, (1000,1000) the bottom-right.",
            format!("Coordinates are pixels. The screen is {w} wide and {h} high: (0,0) is the top-left corner, ({},{}) the bottom-right.", w - 1, h - 1),
        ),
        ("(about x 430 to 570, y 0 to 250)", format!("(about x {} to {}, y 0 to {})", x(430), x(570), y(250))),
        ("(around x 300 to 700, y 280 to 380)", format!("(around x {} to {}, y {} to {})", x(300), x(700), y(280), y(380))),
        ("0 (left edge) to 1000 (right edge)", format!("0 (left edge) to {} (right edge)", w - 1)),
        ("0 (top edge) to 1000 (bottom edge)", format!("0 (top edge) to {} (bottom edge)", h - 1)),
        ("1000 is the whole screen", format!("{w} is the whole screen")),
        ("(in the 0..1000 units)", "(in pixels)".to_string()),
    ]
    .into_iter()
    .fold(text.to_string(), |t, (a, b)| t.replace(a, &b))
}

/// an answer in pixels, in 0..1000
fn to_units(v: &mut Value, w: u32, h: u32) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(|v| to_units(v, w, h)),
        Value::Object(o) => {
            for (k, v) in o.iter_mut() {
                let side = match k.as_str() {
                    "x" | "x1" | "x2" | "w" => w,
                    "y" | "y1" | "y2" | "h" => h,
                    _ => {
                        to_units(v, w, h);
                        continue;
                    }
                };
                if let Some(n) = v.as_f64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok())) {
                    *v = json!(n * 1000.0 / side as f64);
                }
            }
        }
        _ => {}
    }
}

fn overlap(a: &Area, b: &Area) -> f32 {
    let side = |am: f32, aw: f32, bm: f32, bw: f32| ((am + aw / 2.0).min(bm + bw / 2.0) - (am - aw / 2.0).max(bm - bw / 2.0)).max(0.0);
    let both = side(a.mid.0, a.size.0, b.mid.0, b.size.0) * side(a.mid.1, a.size.1, b.mid.1, b.size.1);
    both / (a.size.0 * a.size.1 + b.size.0 * b.size.1 - both).max(1e-6)
}

/// four numbers: left, top, right, bottom
fn corners(v: &Value) -> Option<[f32; 4]> {
    let v: Vec<f32> = v.as_array()?.iter().filter_map(|n| n.as_f64().map(|n| n as f32)).collect();
    v.try_into().ok()
}

/// What came of one expected call
#[derive(Default)]
struct Verdict {
    right: bool,
    /// how far a point is from the middle of its box, in units
    off: Option<f32>,
    why: String,
}

fn judge(want: &Value, got: Option<&(String, String)>) -> Verdict {
    let no = |why: String, off: Option<f32>| Verdict { right: false, off, why };
    let Some((name, args)) = got else { return no("no call".into(), None) };
    let tool = want["tool"].as_str().unwrap_or("");
    if !tool.split('|').any(|t| t == name) {
        return no(format!("{name} instead of {tool}"), None);
    }
    let args: Value = serde_json::from_str(args).unwrap_or(Value::Null);
    let step = match tools::parse_call(name, &args) {
        Ok(s) => s,
        Err(e) => return no(e, None),
    };
    let point = match &step.op {
        Op::Click { p, .. } | Op::ClickHold { p, .. } | Op::Scroll { p, .. } => Some(*p),
        Op::Drag { pts, .. } => pts.first().map(|p| p.0),
        _ => None,
    };
    let near = |p: P, b: [f32; 4]| {
        let off = ((p.0 - (b[0] + b[2]) / 2.0).powi(2) + (p.1 - (b[1] + b[3]) / 2.0).powi(2)).sqrt();
        ((b[0]..=b[2]).contains(&p.0) && (b[1]..=b[3]).contains(&p.1), off)
    };
    let mut off = None;
    if let (Some(p), Some(b)) = (point, corners(&want["box"])) {
        let (inside, d) = near(p, b);
        off = Some(d);
        if !inside {
            return no(format!("({:.0},{:.0}) is outside {b:?}", p.0, p.1), off);
        }
    }
    if let (Op::Drag { pts, .. }, Some(b)) = (&step.op, corners(&want["to"])) {
        let p = pts.last().unwrap().0;
        if !near(p, b).0 {
            return no(format!("the drag ends at ({:.0},{:.0}), outside {b:?}", p.0, p.1), off);
        }
    }
    if let (Op::Highlight { boxes, .. }, Some(list)) = (&step.op, want["boxes"].as_array()) {
        let mut left: Vec<Area> = list.iter().filter_map(corners).map(|b| Area { mid: ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0), size: (b[2] - b[0], b[3] - b[1]) }).collect();
        let total = left.len().max(boxes.len());
        let mut found = 0;
        for b in boxes {
            if let Some(i) = (0..left.len()).filter(|&i| overlap(b, &left[i]) >= 0.5).max_by(|&i, &j| overlap(b, &left[i]).total_cmp(&overlap(b, &left[j]))) {
                left.remove(i);
                found += 1;
            }
        }
        if found < total {
            return no(format!("{found} of {total} boxes"), None);
        }
    }
    if let Op::Click { button, count, .. } = &step.op {
        let right = want["button"].as_str() == Some("right");
        if right != (*button == Button::Right) || want["count"].as_u64().unwrap_or(1) != *count as u64 {
            return no("the wrong button or number of clicks".into(), off);
        }
    }
    // every other argument that is named has to be the same
    for (k, v) in want.as_object().into_iter().flatten().filter(|(k, _)| !matches!(k.as_str(), "tool" | "box" | "to" | "boxes" | "button" | "count")) {
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), |s| s.trim().to_lowercase());
        if text(v) != text(&args[k.as_str()]) {
            return no(format!("{k} is {} instead of {v}", args[k.as_str()]), off);
        }
    }
    Verdict { right: true, off, why: String::new() }
}

#[derive(Default)]
struct Score {
    steps: u32,
    right_steps: u32,
    calls: u32,
    right_calls: u32,
    off: Vec<f32>,
    ms: Vec<u32>,
}

fn middle<T: Copy + PartialOrd>(v: &[T]) -> Option<T> {
    let mut v = v.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v.get(v.len() / 2).copied()
}

pub fn run(opts: Opts, paths: Paths, mut cfg: Config, signalled: &'static AtomicBool) -> Result<(), String> {
    let file = opts.check.clone().unwrap();
    if let Some(m) = &opts.model {
        cfg.model.path = Some(m.clone());
    }
    if let Some(l) = &opts.lora {
        cfg.model.lora = Some(l.clone());
    }
    if let Some(g) = &opts.gpus {
        cfg.strata.gpu = g.clone();
    }
    if let Some(p) = opts.port {
        cfg.strata.port = p;
    }
    let text = std::fs::read_to_string(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let tasks: Vec<Value> = text.lines().filter(|l| !l.trim().is_empty()).enumerate().map(|(i, l)| serde_json::from_str(l).map_err(|e| format!("line {} of {}: {e}", i + 1, file.display()))).collect::<Result<_, _>>()?;
    let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut out = match &opts.out {
        Some(f) => Some(std::fs::File::create(f).map_err(|e| format!("cannot write {}: {e}", f.display()))?),
        None => None,
    };
    let Some(started) = start_backend(&mut cfg, &paths, opts.backend.as_deref(), signalled, &|_| {})? else { return Ok(()) };
    let _backend = started.backend; // stops the model when the check is over
    let client = Client::new(&started.base);
    let screens = vec!["DP-1".to_string()];
    let schemas = tools::schemas(&screens);
    log::info!("check: {} steps with {}", tasks.len(), started.label);

    let mut scores: BTreeMap<String, Score> = BTreeMap::new();
    let t_all = Instant::now();
    for (n, task) in tasks.iter().enumerate() {
        if signalled.load(Ordering::Relaxed) {
            break;
        }
        let shots = match task["mode"].as_str() {
            Some(m) => m == "screenshots",
            None => cfg.video.mode == VideoMode::Screenshots,
        };
        let (jpeg, w, h) = frame_of(&dir.join(task["image"].as_str().ok_or("a task needs an image")?), &cfg, shots)?;
        let now = task["now"].as_f64().unwrap_or(12.0);
        let pairs = if shots { 1 } else { task["pairs"].as_u64().unwrap_or(1).clamp(1, 48) };
        // a video of a still screen, about five frames a second (what the capture makes of a big one)
        let count = if shots { 1 } else { pairs * 2 };
        let frames: Vec<Arc<Frame>> = (0..count).map(|i| Arc::new(Frame { t: now - 0.1 - (count - 1 - i) as f64 * 0.2, w, h, jpeg: jpeg.clone() })).collect();
        let frames = if shots { frames } else { agent::pick_frames_for(cfg.video.reader(), frames, agent::group_tokens_for(cfg.video.reader(), w, h) * pairs as u32) };
        let events: Vec<UserEvent> = task["say"].as_str().map(|say| {
            let voice = task["voice"].as_bool().unwrap_or(false);
            UserEvent { source: if voice { Source::Voice } else { Source::Text }, t0: now - 1.6, t1: now - 0.4, text: say.to_string() }
        }).into_iter().collect();
        let cursor = task["cursor"].as_array().and_then(|c| Some((c.first()?.as_f64()? as f32, c.get(1)?.as_f64()? as f32))).unwrap_or((500.0, 500.0));
        let cursor = if opts.pixels { (cursor.0 * w as f32 / 1000.0, cursor.1 * h as f32 / 1000.0) } else { cursor };
        let tail = agent::compose_tail(now, frames[0].t, frames[frames.len() - 1].t, frames.len(), shots, &events, None, false, cursor, &World::default(), None);
        let content = agent::step_content(&tail, &frames, shots);
        let history = task["history"].as_array().cloned().unwrap_or_default();
        let mut system = agent::system_prompt(&screens, shots);
        let mut schemas = schemas.clone();
        if opts.pixels {
            system = in_pixels(&system, w, h);
            schemas = serde_json::from_str(&in_pixels(&Value::from(schemas).to_string(), w, h)).map_err(|e| e.to_string())?;
        }
        let body = agent::request(&cfg, &started.name, &system, &schemas, history, &content);
        let t = Instant::now();
        let reply = client.chat(&body).map_err(|e| format!("step {}: the backend did not answer: {e:?}", n + 1))?;
        let ms = t.elapsed().as_millis() as u32;
        let mut ans = agent::parse_answer(&reply);
        let raw = ans.calls.clone();
        if opts.pixels {
            for (_, args) in &mut ans.calls {
                let mut v: Value = serde_json::from_str(args).unwrap_or(Value::Null);
                to_units(&mut v, w, h);
                *args = v.to_string();
            }
        }

        let want = task["expect"].as_array().cloned().unwrap_or_default();
        let verdicts: Vec<Verdict> = want.iter().enumerate().map(|(i, w)| judge(w, ans.calls.get(i))).collect();
        let right = verdicts.iter().all(|v| v.right) && (ans.calls.len() == want.len() || want.is_empty());
        for group in [task["group"].as_str().unwrap_or("all").to_string(), "TOTAL".to_string()] {
            let s = scores.entry(group).or_default();
            s.steps += 1;
            s.right_steps += right as u32;
            s.calls += want.len() as u32;
            s.right_calls += verdicts.iter().filter(|v| v.right).count() as u32;
            s.off.extend(verdicts.iter().filter_map(|v| v.off));
            s.ms.push(ms);
        }
        if let Some(f) = out.as_mut() {
            let line = json!({"step": n, "id": task["id"], "group": task["group"], "right": right, "calls": raw, "text": ans.text, "why": verdicts.iter().map(|v| v.why.clone()).collect::<Vec<_>>(), "off": verdicts.iter().map(|v| v.off).collect::<Vec<_>>(), "prompt_tokens": ans.prompt_tokens, "cached_tokens": ans.cached_tokens, "ms": ms});
            writeln!(f, "{line}").map_err(|e| e.to_string())?;
        }
        if (n + 1) % 25 == 0 {
            log::info!("check: {} of {} steps in {:.0} s", n + 1, tasks.len(), t_all.elapsed().as_secs_f32());
        }
    }
    println!("{:<34} {:>6} {:>12} {:>12} {:>14} {:>10}", "group", "steps", "steps right", "calls right", "off by (units)", "ms a step");
    for (name, s) in &scores {
        let pct = |a: u32, b: u32| if b == 0 { "-".to_string() } else { format!("{:.1}%", 100.0 * a as f32 / b as f32) };
        println!("{:<34} {:>6} {:>12} {:>12} {:>14} {:>10}", name, s.steps, pct(s.right_steps, s.steps), pct(s.right_calls, s.calls), middle(&s.off).map_or("-".into(), |v| format!("{v:.1}")), middle(&s.ms).unwrap_or(0));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Value) -> (String, String) {
        (name.to_string(), args.to_string())
    }

    #[test]
    fn a_click_is_right_inside_its_box() {
        let want = json!({"tool": "click", "box": [100, 200, 140, 220]});
        let v = judge(&want, Some(&call("click", json!({"x": 120, "y": 213}))));
        assert!(v.right && v.off == Some(3.0));
        assert!(!judge(&want, Some(&call("click", json!({"x": 141, "y": 210})))).right);
        assert!(!judge(&want, Some(&call("click", json!({"x": 120, "y": 210, "button": "right"})))).right);
        assert!(!judge(&want, Some(&call("wait", json!({"ms": 100})))).right);
        assert!(!judge(&want, None).right);
        let twice = json!({"tool": "click", "box": [100, 200, 140, 220], "count": 2});
        assert!(judge(&twice, Some(&call("click", json!({"x": 120, "y": 210, "count": 2})))).right);
        assert!(judge(&json!({"tool": "type_text", "text": "Hello"}), Some(&call("type_text", json!({"text": "hello "})))).right);
        assert!(!judge(&json!({"tool": "type_text", "text": "Hello", "submit": true}), Some(&call("type_text", json!({"text": "hello"})))).right);
    }

    #[test]
    fn one_of_several_tools_can_be_right() {
        let want = json!({"tool": "wait|text_write"});
        assert!(judge(&want, Some(&call("wait", json!({"ms": 2000})))).right);
        assert!(judge(&want, Some(&call("text_write", json!({"name": "main", "text": "Done."})))).right);
        assert!(!judge(&want, Some(&call("click", json!({"x": 5, "y": 5})))).right);
    }

    #[test]
    fn boxes_have_to_overlap_and_all_be_there() {
        let want = json!({"tool": "highlight", "boxes": [[0, 0, 100, 100], [200, 200, 220, 220]]});
        let two = json!({"boxes": [{"x": 210, "y": 210, "w": 18, "h": 20}, {"x": 50, "y": 50, "w": 90, "h": 100}]});
        assert!(judge(&want, Some(&call("highlight", two))).right);
        assert!(!judge(&want, Some(&call("highlight", json!({"boxes": [{"x": 50, "y": 50, "w": 90, "h": 100}]})))).right);
    }
}
