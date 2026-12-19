//! Renders the stage to PNG files: `cargo run -p air-stage --example preview -- OUTDIR`
use air_core::director::{Director, Geometry, Host};
use air_core::tools::{Button, parse_call};
use air_core::world::{P, World};
use air_stage::art::{CompanionAnim, Mood};
use air_stage::font::{FontMetrics, Fonts};
use air_stage::render::{IRect, Stage};
use resvg::tiny_skia::{Color, Pixmap};
use serde_json::json;

struct Nop;
impl Host for Nop {
    fn pointer_down(&mut self, _: P, _: Button) {}
    fn pointer_move(&mut self, _: P) {}
    fn pointer_up(&mut self, _: P, _: Button) {}
    fn type_text(&mut self, _: &str) -> Result<(), String> { Ok(()) }
    fn press_enter(&mut self) -> Result<(), String> { Ok(()) }
    fn screenshot(&mut self, _: (f32, f32, f32, f32), _: &str) -> Result<String, String> { Ok("x.png".into()) }
}

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let fonts = Fonts::load().unwrap();
    let (w, h) = (1280.0, 720.0);
    let geo = Geometry { origin: (0.0, 0.0), size: (w, h) };
    let mut d = Director::new(geo, Box::new(FontMetrics(fonts.clone())));
    let mut world = World::default();
    let mut stage = Stage::new(fonts.clone(), "leaflet", (w, h));
    stage.text_frame = std::env::var("PREVIEW_FRAME").is_ok();
    stage.blue = std::env::var("PREVIEW_BLUE").is_ok();
    d.park((900.0, 500.0));
    let calls = vec![
        ("draw", json!({"drawing": "ring", "points": [{"x": 520, "y": 380}, {"x": 700, "y": 380}, {"x": 700, "y": 520}, {"x": 520, "y": 520}], "closed": true, "color": "red", "thickness": 6})),
        ("draw", json!({"drawing": "arrow", "points": [{"x": 300, "y": 300}, {"x": 480, "y": 420}, {"x": 440, "y": 380}, {"x": 480, "y": 420}, {"x": 430, "y": 440}], "color": "#ffcc33", "thickness": 7, "duration_ms": 900})),
        ("text_write", json!({"name": "main", "x": 330, "y": 40, "text": "Hello! I can see your screen.\nShall I open the browser?", "size": 30})),
        ("click", json!({"x": 700, "y": 700})),
    ];
    d.cursor.thinking = false;
    d.submit(1, calls.iter().map(|(n, a)| parse_call(n, a).unwrap()).collect());
    let mut host = Nop;
    let mut t = 0.0;
    let mut saved = 0;
    let mut bg = Pixmap::new(w as u32, h as u32).unwrap();
    for y in 0..h as u32 {
        for x in 0..w as u32 {
            let i = ((y * w as u32 + x) * 4) as usize;
            let g = 40 + (y * 40 / h as u32) as u8;
            bg.data_mut()[i..i + 4].copy_from_slice(&[g, g + 8, g + 22, 255]);
        }
    }
    let mut max_ms: f32 = 0.0;
    while t < 9.0 {
        d.tick(1.0 / 60.0, &mut world, &mut host);
        t += 1.0 / 60.0;
        let dmg = stage.damage(&d, &world);
        let t0 = std::time::Instant::now();
        for r in &dmg {
            let mut px = Pixmap::new(r.w as u32, r.h as u32).unwrap();
            stage.render(&d, &world, *r, 1.0, &mut px);
            max_ms = max_ms.max(t0.elapsed().as_secs_f32() * 1000.0);
        }
        if (saved == 0 && t > 1.2) || (saved == 1 && t > 3.6) || (saved == 2 && t > 6.5) {
            let mut full = bg.clone();
            let mut layer = Pixmap::new(w as u32, h as u32).unwrap();
            stage.render(&d, &world, IRect::new(0, 0, w as i32, h as i32), 1.0, &mut layer);
            full.draw_pixmap(0, 0, layer.as_ref(), &resvg::tiny_skia::PixmapPaint::default(), resvg::tiny_skia::Transform::identity(), None);
            full.save_png(format!("{out}/stage{saved}.png")).unwrap();
            saved += 1;
        }
    }
    println!("max region render {max_ms:.2} ms, busy={}", d.busy());
    // companions
    let mut sheet = Pixmap::new(1100, 300).unwrap();
    sheet.fill(Color::from_rgba8(36, 24, 18, 255));
    for (i, (id, mood)) in [("mistral", Mood::Idle), ("mistral", Mood::Listening), ("mistral", Mood::Thinking), ("mistral", Mood::Speaking), ("drift", Mood::Idle)].iter().enumerate() {
        let mut c = CompanionAnim::new(id);
        c.set_mood(*mood);
        for _ in 0..90 { c.advance(1.0 / 30.0); }
        let t0 = std::time::Instant::now();
        let pm = c.render(210).unwrap();
        if i == 0 { println!("companion render {:.2} ms", t0.elapsed().as_secs_f32() * 1000.0); }
        sheet.draw_pixmap(i as i32 * 215, 20, pm.as_ref(), &resvg::tiny_skia::PixmapPaint::default(), resvg::tiny_skia::Transform::identity(), None);
    }
    sheet.save_png(format!("{out}/companions.png")).unwrap();

    // ui screens
    use air_core::config::Config;
    use air_stage::ui::{Choices, RunInfo, Screen, Ui, UiInput};
    let mut cfg = Config::default();
    cfg.model.path = Some("/models/Qwen3.5-4B/Qwen3.5-4B-UD-Q8_K_XL.gguf".into());
    cfg.model.dirs = vec!["/mnt/terrabyte/ai/models".into()];
    let mut ui = Ui::new(fonts.clone(), &cfg);
    ui.choices = Choices { models: air_core::gguf::scan(&["/mnt/terrabyte/ai/models/Qwen3.5-4B".into()]), loras: air_core::gguf::scan_loras(&["/home/barnabas/Desktop/computer_use_training/35b-swift-q4-steps".into()]), current_output: "DP-1".into(), outputs: vec!["DP-1".into(), "HDMI-A-1".into()], mics: vec!["Built-in".into()], ..Default::default() };
    let info = RunInfo { loading_text: "Loading the model into the GPU".into(), loading_secs: 14.0, state: Some(air_core::agent::AgentState::Thinking), step_ms: 410, prompt_tokens: 1650, reused_tokens: 1230, requests: 12, ..Default::default() };
    for (name, scr) in [("menu", Screen::Menu), ("loading", Screen::Loading), ("running", Screen::Running), ("panel", Screen::Panel), ("settings", Screen::Settings), ("error", Screen::Error("The Strata engine is not built: build it in the strata-autumn-edition folder.".into()))] {
        ui.screen = scr;
        if name == "settings" { ui.open_settings(&cfg); }
        let mut pm = None;
        for _ in 0..40 { let (p, _) = ui.render(1.0 / 30.0, &UiInput::default(), &info, &cfg, 1.0); pm = Some(p); }
        let pm = pm.unwrap();
        let mut bgp = Pixmap::new(pm.width() + 40, pm.height() + 40).unwrap();
        bgp.fill(Color::from_rgba8(70, 80, 100, 255));
        bgp.draw_pixmap(20, 20, pm.as_ref(), &resvg::tiny_skia::PixmapPaint::default(), resvg::tiny_skia::Transform::identity(), None);
        bgp.save_png(format!("{out}/ui_{name}.png")).unwrap();
    }
    // the error screens: the message decides the height of the window
    for (name, msg) in [
        ("error_nomodel", "No model is chosen: open Settings and pick one, or put a Qwen3.5 GGUF with its mmproj in the models folder of the Autumn Air folder."),
        ("error_long", "/mnt/models/Some-Model-Q4.gguf cannot be used: the agent needs a Qwen3.5 family model with a vision projector (mmproj file) next to it, because it watches the screen as video. Put the matching mmproj file next to the model, or choose another model in Settings, then press Start again."),
    ] {
        ui.screen = Screen::Error(msg.into());
        let mut pm = None;
        for _ in 0..40 { let (p, _) = ui.render(1.0 / 30.0, &UiInput::default(), &info, &cfg, 1.0); pm = Some(p); }
        let pm = pm.unwrap();
        println!("{name}: window {}x{}", pm.width(), pm.height());
        let mut bgp = Pixmap::new(pm.width() + 40, pm.height() + 40).unwrap();
        bgp.fill(Color::from_rgba8(70, 80, 100, 255));
        bgp.draw_pixmap(20, 20, pm.as_ref(), &resvg::tiny_skia::PixmapPaint::default(), resvg::tiny_skia::Transform::identity(), None);
        bgp.save_png(format!("{out}/ui_{name}.png")).unwrap();
    }
    // every tab of the settings, and a drop-down that is open
    ui.choices.strata = Snapshot { state: State::UpdateAvailable(3), root: Some("/home/user/.config/autumn_air/strata-autumn-edition".into()), version: "ecc1fdc, 2026-12-18".into(), ..Default::default() };
    for tab in 0..6 {
        ui.screen = Screen::Settings;
        ui.open_settings(&cfg);
        ui.show_tab(tab);
        let mut pm = None;
        for _ in 0..10 { let (p, _) = ui.render(1.0 / 30.0, &UiInput::default(), &info, &cfg, 1.0); pm = Some(p); }
        pm.unwrap().save_png(format!("{out}/ui_tab{tab}.png")).unwrap();
    }
    ui.show_tab(1);
    let click = UiInput { clicks: vec![(740.0, 208.0, 0)], pointer: Some((740.0, 208.0)), ..Default::default() };
    ui.render(1.0 / 30.0, &click, &info, &cfg, 1.0);
    let (pm, _) = ui.render(1.0 / 30.0, &UiInput { pointer: Some((740.0, 290.0)), ..Default::default() }, &info, &cfg, 1.0);
    pm.save_png(format!("{out}/ui_lora_dropdown.png")).unwrap();
    ui.show_tab(2);
    let click = UiInput { clicks: vec![(700.0, 120.0, 0)], pointer: Some((700.0, 120.0)), ..Default::default() };
    ui.render(1.0 / 30.0, &click, &info, &cfg, 1.0);
    let hover = UiInput { pointer: Some((700.0, 190.0)), ..Default::default() };
    let (pm, _) = ui.render(1.0 / 30.0, &hover, &info, &cfg, 1.0);
    pm.save_png(format!("{out}/ui_dropdown.png")).unwrap();
    // the blue colours, and the colour switch clicked in the settings
    let mut blue = cfg.clone();
    blue.theme = "blue".into();
    for (name, scr) in [("menu", Screen::Menu), ("panel", Screen::Panel), ("running", Screen::Running)] {
        ui.screen = scr;
        let mut pm = None;
        for _ in 0..10 { let (p, _) = ui.render(1.0 / 30.0, &UiInput::default(), &info, &blue, 1.0); pm = Some(p); }
        pm.unwrap().save_png(format!("{out}/ui_blue_{name}.png")).unwrap();
    }
    ui.screen = Screen::Settings;
    ui.open_settings(&cfg);
    ui.show_tab(0);
    let click = UiInput { clicks: vec![(875.0, 282.0, 0)], pointer: Some((875.0, 282.0)), ..Default::default() };
    let (pm, _) = ui.render(1.0 / 30.0, &click, &info, &cfg, 1.0);
    println!("theme after the click: {}", ui.draft.theme);
    pm.save_png(format!("{out}/ui_blue_look.png")).unwrap();
    // loading at each step, and the menu with each backend state
    ui.screen = Screen::Loading;
    for (i, text) in ["connecting to the backend", "starting strata-autumn-edition", "loading Qwen3.5-4B onto the GPU"].iter().enumerate() {
        let inf = RunInfo { loading_text: text.to_string(), loading_secs: 14.0 + i as f32 * 40.0, ..Default::default() };
        let mut pm = None;
        for _ in 0..10 { let (p, _) = ui.render(1.0 / 30.0, &UiInput::default(), &inf, &cfg, 1.0); pm = Some(p); }
        pm.unwrap().save_png(format!("{out}/ui_loading{i}.png")).unwrap();
    }
    let mut nocfg = cfg.clone();
    nocfg.model.path = None;
    ui.screen = Screen::Menu;
    let mut pm = None;
    for _ in 0..10 { let (p, _) = ui.render(1.0 / 30.0, &UiInput::default(), &info, &nocfg, 1.0); pm = Some(p); }
    pm.unwrap().save_png(format!("{out}/ui_menu_nomodel.png")).unwrap();
    // settings with the backend in each state
    use air_core::strata_setup::{Op, Snapshot, State};
    let root = Some(std::path::PathBuf::from("/home/user/.config/autumn_air/strata-autumn-edition"));
    for (name, snap) in [
        ("none", Snapshot::default()),
        ("installed", Snapshot { state: State::Installed, root: root.clone(), version: "ecc1fdc, 2026-12-18".into(), ..Default::default() }),
        ("update", Snapshot { state: State::UpdateAvailable(3), root: root.clone(), version: "ecc1fdc, 2026-12-18".into(), ..Default::default() }),
        ("working", Snapshot { state: State::Working(Op::Install), root: None, step: "3 of 4: compiling the engine".into(), progress: 0.42, secs: 187.0, detail: "[103/229] Building CUDA object engine/CMakeFiles/strata_kernels.dir/src/q36/attention.cu.o".into(), ..Default::default() }),
        ("failed", Snapshot { state: State::Failed(Op::Install), root: None, detail: "install the CUDA toolkit (nvcc), a C++ compiler (g++) and press the button again".into(), ..Default::default() }),
    ] {
        ui.choices.strata = snap;
        ui.screen = Screen::Settings;
        ui.open_settings(&cfg);
        ui.show_tab(5);
        let mut pm = None;
        for _ in 0..10 { let (p, _) = ui.render(1.0 / 30.0, &UiInput::default(), &info, &cfg, 1.0); pm = Some(p); }
        pm.unwrap().save_png(format!("{out}/ui_settings_{name}.png")).unwrap();
    }
    // connected to a server: its settings in the Model and Server tabs
    {
        use air_core::lan::{ServerCard, ServerChoice, ServerSettings, ServerView};
        use air_stage::ui::ServerPane;
        let sd = ServerSettings { model: "/mnt/servers/ai_models/unsloth_ud/Gemma-4-E4B-it/gemma-4-E4B-it-UD-Q8_K_XL.gguf".into(), lora: "/mnt/servers/ai/runs/gemma-e4b/lora/adapter.gguf".into(), context: 32768, kv: "fp16".into(), gpus: "0,1,2".into(), prefill: "auto".into(), draft: 3, layer_split: "auto".into(), frames: 4 };
        let mut view = ServerView {
            settings: sd.clone(),
            running: sd.clone(),
            models: vec![ServerChoice { path: sd.model.clone(), label: "gemma-4-E4B-it-UD-Q8_K_XL".into() }, ServerChoice { path: "/m/q.gguf".into(), label: "Qwen3.5-9B-UD-Q8_K_XL".into() }],
            loras: vec![ServerChoice { path: sd.lora.clone(), label: "gemma-e4b / adapter".into() }],
            cards: vec![ServerCard { index: 0, name: "NVIDIA GeForce RTX 3060".into(), mib: 12288 }, ServerCard { index: 1, name: "NVIDIA GeForce RTX 3060".into(), mib: 12288 }],
            status: "ready".into(),
            ..Default::default()
        };
        for (name, status, detail, changed) in [("ready", "ready", "", false), ("changed", "ready", "", true), ("restarting", "restarting", "loading the model onto the GPU", true), ("failed", "failed", "/m/missing.gguf is not a readable GGUF model on the server.", false)] {
            view.status = status.into();
            view.detail = detail.into();
            view.secs = if status == "restarting" { 17 } else { 0 };
            ui.choices.server = Some(ServerPane { address: "192.168.1.176:18766".into(), view: Some(view.clone()), error: String::new(), busy: false });
            ui.screen = Screen::Settings;
            ui.open_settings(&cfg);
            for tab in [1usize, 5] {
                ui.show_tab(tab);
                let mut pm = None;
                for _ in 0..4 { let (p, _) = ui.render(1.0 / 30.0, &UiInput::default(), &info, &cfg, 1.0); pm = Some(p); }
                if changed && tab == 1 {
                    // the draft differs from what runs: press a KV segment
                }
                pm.unwrap().save_png(format!("{out}/ui_server_{name}_tab{tab}.png")).unwrap();
            }
        }
        ui.choices.server = None;
    }
}
