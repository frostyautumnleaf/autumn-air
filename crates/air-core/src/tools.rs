//! The tools the agent can call: their JSON schemas (what the model is told) and the parser from a
//! call to a `Step` the director plays. Every tool may carry `delay_ms`: how long to wait, after the
//! one before it is finished, before this one starts. The calls of one answer run in order.
use crate::world::{P, Rgba};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
}

#[derive(Clone, Debug)]
pub enum Op {
    Wait { ms: u32 },
    Click { p: P, button: Button },
    ClickHold { p: P, button: Button, ms: u32 },
    /// press at the first point, move through the others (each reached `ms` after the one before), release
    Drag { pts: Vec<(P, u32)>, button: Button },
    Draw { drawing: String, pts: Vec<P>, color: Rgba, thickness: f32, ms: u32, closed: bool, fill: Option<Rgba> },
    EraseStroke { drawing: String, stroke: u32 },
    ClearDrawing { drawing: Option<String> },
    MoveDrawing { drawing: String, d: P },
    Screenshot { a: P, b: P, name: Option<String> },
    TextWrite { name: String, p: Option<P>, text: String, color: Option<Rgba>, size: Option<f32>, thickness: Option<u8>, append: bool },
    TextMove { name: String, p: P },
    TextClear { name: Option<String> },
    TypeText { text: String, submit: bool },
    /// go and work on another screen: a name ("DP-1"), a number ("2", counted from 1) or "next"
    SwitchMonitor { target: String },
}

#[derive(Clone, Debug)]
pub struct Step {
    pub delay_ms: u32,
    pub op: Op,
    /// the call as the model wrote it (for the history)
    pub name: String,
}

impl Op {
    /// acts on the real desktop (everything else only draws on the overlay)
    pub fn is_input(&self) -> bool {
        matches!(self, Op::Click { .. } | Op::ClickHold { .. } | Op::Drag { .. } | Op::TypeText { .. })
    }
    pub fn is_wait(&self) -> bool {
        matches!(self, Op::Wait { .. })
    }
}

pub const MAX_STEPS: usize = 24;
pub const MAX_POINTS: usize = 160;
pub const MAX_TEXT: usize = 2400;

fn point(v: &Value) -> Result<P, String> {
    let clamp = |x: f64, y: f64| (x.clamp(0.0, 1000.0) as f32, y.clamp(0.0, 1000.0) as f32);
    // a small model writes [x, y] as often as {"x":..,"y":..}: both are fine
    if let Some(arr) = v.as_array() {
        if let (Some(x), Some(y)) = (arr.first().and_then(Value::as_f64), arr.get(1).and_then(Value::as_f64)) {
            return Ok(clamp(x, y));
        }
    }
    let x = v.get("x").and_then(Value::as_f64).ok_or("a point needs x and y, written like {\"x\":100,\"y\":200}")?;
    let y = v.get("y").and_then(Value::as_f64).ok_or("a point needs x and y, written like {\"x\":100,\"y\":200}")?;
    Ok(clamp(x, y))
}
/// a flat list of numbers (x, y, x, y, ...) is read as points too
fn groups(arr: &[Value], size: usize) -> Option<Vec<Value>> {
    if arr.is_empty() || arr.len() % size != 0 || !arr.iter().all(Value::is_number) {
        return None;
    }
    Some(arr.chunks(size).map(|c| Value::Array(c.to_vec())).collect())
}
/// words only: emoji and pictographs have no glyph in the stage's font
pub fn plain(s: &str) -> String {
    s.chars().filter(|&c| !matches!(c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0xFE0F | 0x200D | 0x2B00..=0x2BFF)).collect()
}
fn xy(a: &Value) -> Result<P, String> {
    point(a)
}
fn ms(a: &Value, k: &str, default: u32, max: u32) -> u32 {
    a.get(k).and_then(Value::as_f64).map(|v| v.clamp(0.0, max as f64) as u32).unwrap_or(default)
}
fn s<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty())
}
fn req<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    s(a, k).ok_or_else(|| format!("\"{k}\" is required"))
}
fn button(a: &Value) -> Button {
    match s(a, "button").map(str::to_lowercase).as_deref() {
        Some("right") => Button::Right,
        _ => Button::Left,
    }
}
fn color(a: &Value, k: &str) -> Result<Option<Rgba>, String> {
    match s(a, k) {
        None => Ok(None),
        Some(c) => Rgba::parse(c).map(Some).ok_or_else(|| format!("\"{c}\" is not a colour: use a name like red, orange, green or a hex like #ff8800")),
    }
}
fn points(a: &Value, k: &str) -> Result<Vec<P>, String> {
    let arr = a.get(k).and_then(Value::as_array).ok_or_else(|| format!("\"{k}\" must be a list of points {{x,y}}"))?;
    let arr = groups(arr, 2).unwrap_or_else(|| arr.clone());
    if arr.is_empty() || arr.len() > MAX_POINTS {
        return Err(format!("\"{k}\" needs 1..{MAX_POINTS} points"));
    }
    arr.iter().map(point).collect()
}

pub fn parse_call(name: &str, args: &Value) -> Result<Step, String> {
    let a = if args.is_object() { args.clone() } else { json!({}) };
    let delay_ms = ms(&a, "delay_ms", 0, 60_000);
    let op = match name {
        "wait" => Op::Wait { ms: ms(&a, "ms", 1000, 120_000) },
        "click" => Op::Click { p: xy(&a)?, button: button(&a) },
        "click_hold" => Op::ClickHold { p: xy(&a)?, button: button(&a), ms: ms(&a, "hold_ms", 800, 30_000) },
        "drag" => {
            let arr = a.get("points").and_then(Value::as_array).ok_or("\"points\" must be a list of {x,y,ms}: the press point first, then each point to drag to and the milliseconds it takes to get there")?;
            let arr = groups(arr, 3).or_else(|| groups(arr, 2)).unwrap_or_else(|| arr.clone());
            if arr.len() < 2 || arr.len() > MAX_POINTS {
                return Err("a drag needs at least two points (where to press, where to release)".into());
            }
            let mut pts = vec![];
            for (i, v) in arr.iter().enumerate() {
                let t = v.get("ms").and_then(Value::as_f64).or_else(|| v.get(2).and_then(Value::as_f64)).map(|t| t.clamp(0.0, 30_000.0) as u32).unwrap_or(400);
                pts.push((point(v)?, if i == 0 { 0 } else { t }));
            }
            Op::Drag { pts, button: button(&a) }
        }
        "draw" => Op::Draw {
            drawing: req(&a, "drawing")?.to_string(),
            pts: points(&a, "points")?,
            color: color(&a, "color")?.unwrap_or(Rgba::AMBER),
            thickness: a.get("thickness").and_then(Value::as_f64).unwrap_or(5.0).clamp(1.0, 60.0) as f32,
            ms: ms(&a, "duration_ms", 600, 20_000),
            closed: a.get("closed").and_then(Value::as_bool).unwrap_or(false),
            fill: color(&a, "fill")?,
        },
        "draw_erase_stroke" => Op::EraseStroke {
            drawing: req(&a, "drawing")?.to_string(),
            stroke: a.get("stroke").and_then(Value::as_u64).ok_or("\"stroke\" is the number of the stroke (see the list of your drawings)")? as u32,
        },
        "draw_clear" => Op::ClearDrawing { drawing: s(&a, "drawing").filter(|d| !d.eq_ignore_ascii_case("all")).map(String::from) },
        "draw_move" => Op::MoveDrawing {
            drawing: req(&a, "drawing")?.to_string(),
            d: (a.get("dx").and_then(Value::as_f64).unwrap_or(0.0) as f32, a.get("dy").and_then(Value::as_f64).unwrap_or(0.0) as f32),
        },
        "screenshot" => Op::Screenshot {
            a: (a.get("x1").and_then(Value::as_f64).ok_or("x1,y1,x2,y2 are required")? as f32, a.get("y1").and_then(Value::as_f64).ok_or("y1 is required")? as f32),
            b: (a.get("x2").and_then(Value::as_f64).ok_or("x2 is required")? as f32, a.get("y2").and_then(Value::as_f64).ok_or("y2 is required")? as f32),
            name: s(&a, "name").map(String::from),
        },
        "text_write" => {
            let text = plain(a.get("text").and_then(Value::as_str).ok_or("\"text\" is required")?);
            if text.chars().count() > MAX_TEXT {
                return Err(format!("the text is longer than {MAX_TEXT} characters"));
            }
            let p = if a.get("x").is_some() && a.get("y").is_some() { Some(xy(&a)?) } else { None };
            Op::TextWrite {
                name: req(&a, "name")?.to_string(),
                p,
                text,
                color: color(&a, "color")?,
                size: a.get("size").and_then(Value::as_f64).map(|v| v.clamp(10.0, 120.0) as f32),
                thickness: a.get("thickness").and_then(Value::as_u64).map(|v| v.clamp(1, 3) as u8),
                append: s(&a, "mode").map(|m| m.eq_ignore_ascii_case("append")).unwrap_or(false),
            }
        }
        "text_move" => Op::TextMove { name: req(&a, "name")?.to_string(), p: xy(&a)? },
        "text_clear" => Op::TextClear { name: s(&a, "name").filter(|d| !d.eq_ignore_ascii_case("all")).map(String::from) },
        "type_text" => {
            let text = a.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            if text.chars().count() > MAX_TEXT {
                return Err(format!("the text is longer than {MAX_TEXT} characters"));
            }
            Op::TypeText { text, submit: a.get("submit").and_then(Value::as_bool).unwrap_or(false) }
        }
        "switch_monitor" => {
            // a small model may call the argument anything and write the number as a number
            let target = ["monitor", "screen", "display", "name", "target", "to"].iter().find_map(|k| {
                a.get(*k).and_then(|v| v.as_str().map(|s| s.trim().to_string()).or_else(|| v.as_u64().map(|n| n.to_string()))).filter(|t| !t.is_empty())
            });
            Op::SwitchMonitor { target: target.ok_or("\"monitor\" is required: the name or the number of the screen")? }
        }
        other => return Err(format!("there is no tool called \"{other}\"")),
    };
    Ok(Step { delay_ms, op, name: name.to_string() })
}

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    let mut props = props;
    props["delay_ms"] = json!({"type": "integer", "description": "milliseconds to wait before this call starts, counted from when the call before it has finished (default 0)"});
    json!({"type": "function", "function": {"name": name, "description": description,
        "parameters": {"type": "object", "properties": props, "required": required}}})
}

fn pt_list(what: &str) -> Value {
    json!({"type": "array", "description": what, "items": {"type": "object", "properties": {"x": {"type": "integer"}, "y": {"type": "integer"}}, "required": ["x", "y"]}})
}

/// `screens`: the names of the monitors; with two or more the agent also gets `switch_monitor`
pub fn schemas(screens: &[String]) -> Vec<Value> {
    let xy = || json!({"x": {"type": "integer", "description": "0 (left edge) to 1000 (right edge)"}, "y": {"type": "integer", "description": "0 (top edge) to 1000 (bottom edge)"}});
    let btn = json!({"type": "string", "enum": ["left", "right"], "description": "mouse button, default left"});
    let mut click_p = xy();
    click_p["button"] = btn.clone();
    let mut hold_p = xy();
    hold_p["button"] = btn.clone();
    hold_p["hold_ms"] = json!({"type": "integer", "description": "how long to hold the button down, in milliseconds"});
    let mut tools = vec![
        tool("wait", "Do nothing for a while. Call this whenever there is nothing to do or you are waiting for something (the user to finish talking, a page to load). The next step starts after the pause, or earlier when the user speaks or types.",
            json!({"ms": {"type": "integer", "description": "how long to wait in milliseconds, 200 to 60000"}}), &["ms"]),
        tool("click", "Click once at a place on the screen with your own cursor.", click_p, &["x", "y"]),
        tool("click_hold", "Press a mouse button at a place on the screen, hold it for some milliseconds, then let go.", hold_p, &["x", "y", "hold_ms"]),
        tool("drag", "Press the mouse button at the first point, drag through the other points in order, release at the last one. Each later point says how many milliseconds the drag takes to get there from the point before it.",
            json!({"points": {"type": "array", "description": "first = where to press; then each point to drag to, with ms = time to get there", "items": {"type": "object", "properties": {"x": {"type": "integer"}, "y": {"type": "integer"}, "ms": {"type": "integer"}}, "required": ["x", "y"]}}, "button": btn}), &["points"]),
        tool("draw", "Draw a line (a stroke) on the screen with a pen, like a marker over the desktop. It is only a drawing on top: it does not click. Every drawing has a name you choose; strokes with the same name belong to the same drawing, so you can later erase one stroke, clear it or move it as a whole. A closed stroke joins the last point to the first (a rectangle is 4 points and closed).",
            json!({"drawing": {"type": "string", "description": "unique name of the drawing this stroke belongs to"}, "points": pt_list("the points of the line, in order"),
                   "color": {"type": "string", "description": "a colour name (red, orange, green...) or hex like #ff8800; default amber"},
                   "thickness": {"type": "integer", "description": "line width in pixels, 1 to 60, default 5"},
                   "duration_ms": {"type": "integer", "description": "how long drawing the line takes, default 600"},
                   "closed": {"type": "boolean"}, "fill": {"type": "string", "description": "optional fill colour of a closed stroke"}}), &["drawing", "points"]),
        tool("draw_erase_stroke", "Erase one stroke of a drawing. The strokes' numbers are in the list of your drawings.",
            json!({"drawing": {"type": "string"}, "stroke": {"type": "integer", "description": "the stroke's number"}}), &["drawing", "stroke"]),
        tool("draw_clear", "Clear a whole drawing (all its strokes), or every drawing of yours.",
            json!({"drawing": {"type": "string", "description": "name of the drawing, or \"all\""}}), &["drawing"]),
        tool("draw_move", "Move a whole drawing by an offset (in the 0..1000 units). Positive dx moves right, positive dy moves down.",
            json!({"drawing": {"type": "string"}, "dx": {"type": "integer"}, "dy": {"type": "integer"}}), &["drawing", "dx", "dy"]),
        tool("screenshot", "Take a screenshot of a rectangle of the screen: your cursor goes to the first corner, then to the opposite one, a translucent rectangle shows the area, and the picture is saved in the screenshots folder.",
            json!({"x1": {"type": "integer"}, "y1": {"type": "integer"}, "x2": {"type": "integer"}, "y2": {"type": "integer"}, "name": {"type": "string", "description": "optional short file name"}}), &["x1", "y1", "x2", "y2"]),
        tool("text_write", "Write text on the screen in a named text box at a place; it is written out one character at a time with a quill. This is how you talk to the user: keep ONE box (for example named \"main\") and write into it again with the same name to replace what it says. Delete boxes you only needed for a moment (a question, a notice) with text_clear. Use \\n for a new line.",
            json!({"name": {"type": "string", "description": "unique name of the text box"}, "text": {"type": "string"},
                   "x": {"type": "integer", "description": "left edge of the box; only needed the first time"}, "y": {"type": "integer", "description": "top edge of the box; only needed the first time"},
                   "color": {"type": "string", "description": "colour name or hex, default cream"}, "size": {"type": "integer", "description": "letter height in pixels, 10 to 120, default 26"},
                   "thickness": {"type": "integer", "description": "1 regular, 2 bold, 3 heavy"}, "mode": {"type": "string", "enum": ["replace", "append"], "description": "replace (default) writes the text anew; append adds it after what is there"}}), &["name", "text"]),
        tool("text_move", "Move a text box to another place.", {
            let mut p = xy();
            p["name"] = json!({"type": "string"});
            p
        }, &["name", "x", "y"]),
        tool("text_clear", "Remove a text box you wrote (or all of them) from the screen.",
            json!({"name": {"type": "string", "description": "name of the text box, or \"all\""}}), &["name"]),
        tool("type_text", "Type text with the keyboard into whatever has the keyboard focus right now (a text field, a document, a URL bar). Click the field first so it is active. With submit the Enter key is pressed after the text.",
            json!({"text": {"type": "string"}, "submit": {"type": "boolean", "description": "press Enter afterwards"}}), &["text"]),
    ];
    if screens.len() >= 2 {
        let list: Vec<String> = screens.iter().enumerate().map(|(i, n)| format!("{} = {}", i + 1, n)).collect();
        tools.push(tool("switch_monitor", &format!("Go and work on another screen (monitor). Your companion, your cursor and everything you write and draw move to that screen, and from your next step the video you receive is that screen's. Your drawings and text boxes stay on the screen where you made them. The screens: {}. Use it when the user asks you to look at or work on another screen, or when what you need is on another one.", list.join(", ")),
            json!({"monitor": {"type": "string", "description": "the name of the screen as in the list, or its number; \"next\" goes to the following screen"}}), &["monitor"]));
    }
    tools
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_can_be_objects_pairs_or_a_flat_list() {
        let a = parse_call("draw", &json!({"drawing": "d", "points": [{"x": 1, "y": 2}, {"x": 3, "y": 4}]})).unwrap();
        let b = parse_call("draw", &json!({"drawing": "d", "points": [[1, 2], [3, 4]]})).unwrap();
        let c = parse_call("draw", &json!({"drawing": "d", "points": [1, 2, 3, 4]})).unwrap();
        for s in [a, b, c] {
            match s.op {
                Op::Draw { pts, .. } => assert_eq!(pts, vec![(1.0, 2.0), (3.0, 4.0)]),
                _ => panic!(),
            }
        }
        let d = parse_call("drag", &json!({"points": [10, 10, 0, 20, 20, 300]})).unwrap();
        match d.op {
            Op::Drag { pts, .. } => assert_eq!(pts, vec![((10.0, 10.0), 0), ((20.0, 20.0), 300)]),
            _ => panic!(),
        }
        assert!(parse_call("draw", &json!({"drawing": "d", "points": [1, 2, 3]})).is_err());
    }

    #[test]
    fn written_text_loses_emoji() {
        assert_eq!(plain("Done! \u{1F342} ok"), "Done!  ok");
    }
}
