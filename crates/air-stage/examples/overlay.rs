//! What the model sees on top of the desktop, for making training pictures that look like real ones.
//!
//! Every line of stdin is a JSON object: `{"w", "h", "out": FILE.png, "at": [x, y], "calls": [[name, arguments], ...], "companion": "mistral",
//! "cursor": "leaflet", "blue": false, "mood": "idle"}`. The calls are carried out by the program's own director on an empty desktop, and a
//! see-through picture of the result (drawings, text boxes, the cursor, the companion) is saved. Every line of stdout says what the model is
//! told about it: `{"cursor": [x, y], "summary": "...", "results": [...]}`, places in 0..1000 units.
use air_core::config::Config;
use air_core::director::{Director, Geometry, Host};
use air_core::tools::{Button, Chord, parse_call};
use air_core::world::{P, World};
use air_stage::font::{FontMetrics, Fonts};
use air_stage::render::{IRect, Stage};
use air_stage::ui::{RunInfo, Screen, Ui, UiInput};
use resvg::tiny_skia::{Pixmap, PixmapPaint, Transform};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::BufRead;

struct Nop;
impl Host for Nop {
    fn pointer_down(&mut self, _: P, _: Button) {}
    fn pointer_move(&mut self, _: P) {}
    fn pointer_up(&mut self, _: P, _: Button) {}
    fn type_text(&mut self, _: &str) -> Result<(), String> { Ok(()) }
    fn press_enter(&mut self) -> Result<(), String> { Ok(()) }
    fn scroll(&mut self, _: P, _: i32, _: i32) -> Result<(), String> { Ok(()) }
    fn press_keys(&mut self, _: &Chord) -> Result<(), String> { Ok(()) }
    fn screenshot(&mut self, _: (f32, f32, f32, f32), stem: &str) -> Result<String, String> { Ok(format!("/home/user/Pictures/Autumn Air/{stem}.png")) }
}

fn main() {
    let fonts = Fonts::load().unwrap();
    let mut icons: HashMap<(String, String), Pixmap> = HashMap::new();
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&line).unwrap();
        let text = |k: &str, d: &str| v[k].as_str().unwrap_or(d).to_string();
        let (w, h) = (v["w"].as_f64().unwrap() as f32, v["h"].as_f64().unwrap() as f32);
        let mut d = Director::new(Geometry { origin: (0.0, 0.0), size: (w, h) }, Box::new(FontMetrics(fonts.clone())));
        let mut world = World::default();
        let mut stage = Stage::new(fonts.clone(), &text("cursor", "leaflet"), (w, h));
        stage.blue = v["blue"].as_bool().unwrap_or(false);
        stage.text_frame = v["frame"].as_bool().unwrap_or(false);
        d.cursor.visible = true; // as app.rs does when the agent starts
        d.park((w * 0.5, h * 0.5));
        if let Some(a) = v["at"].as_array() {
            d.park((a[0].as_f64().unwrap() as f32, a[1].as_f64().unwrap() as f32));
        }
        let mut results = vec![];
        for (i, c) in v["calls"].as_array().into_iter().flatten().enumerate() {
            match parse_call(c[0].as_str().unwrap(), &c[1]) {
                Ok(step) => {
                    d.submit(i as u64, vec![step]);
                    let mut t = 0.0;
                    while d.busy() && t < 240.0 {
                        d.tick(1.0 / 30.0, &mut world, &mut Nop);
                        t += 1.0 / 30.0;
                    }
                    results.extend(d.take_done().into_iter().flat_map(|x| x.1));
                }
                Err(e) => results.push(format!("error: {e}")),
            }
        }
        for _ in 0..45 {
            d.tick(1.0 / 30.0, &mut world, &mut Nop);
        }
        d.cursor.thinking = v["mood"] == "thinking";
        let mut layer = Pixmap::new(w as u32, h as u32).unwrap();
        stage.render(&d, &world, IRect::new(0, 0, w as i32, h as i32), 1.0, &mut layer);
        let who = text("companion", "");
        if !who.is_empty() {
            let theme = if stage.blue { "blue" } else { "" }.to_string();
            let icon = icons.entry((who.clone(), theme.clone())).or_insert_with(|| {
                let mut cfg = Config::default();
                cfg.companion = who;
                if !theme.is_empty() {
                    cfg.theme = theme;
                }
                let mut ui = Ui::new(fonts.clone(), &cfg);
                ui.screen = Screen::Running;
                let mut pm = None;
                for _ in 0..40 {
                    pm = Some(ui.render(1.0 / 30.0, &UiInput::default(), &RunInfo::default(), &cfg, 1.0).0);
                }
                pm.unwrap()
            });
            // where app.rs lets it float while the agent runs: in the middle, 12 pixels below the top
            layer.draw_pixmap((w / 2.0 - icon.width() as f32 / 2.0) as i32, 12, icon.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        layer.save_png(v["out"].as_str().unwrap()).unwrap();
        let c = d.geo.unit(d.cursor.pos);
        println!("{}", json!({"out": v["out"], "cursor": [c.0, c.1], "summary": world.summary(), "results": results}));
    }
}
