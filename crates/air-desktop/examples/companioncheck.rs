//! Is the companion left out of the agent's pictures, and is everything else in them? Runs the program's own overlay, capture and JPEG code:
//!   companioncheck TOKEN_FILE [OUT.jpg]
//! A blue box stands in for the companion (its window, at its place at the top middle of the screen) and a pink one for what the agent draws (the
//! stage). The first pictures are taken with the companion elsewhere, the next ones with it in its place: that place has to look the same in both, the
//! pink box has to be there, and pictures have to keep coming although nothing moves. Run it on a desktop where nothing else changes. On KDE the screen
//! sharing dialog asks once (TOKEN_FILE keeps the answer).
#[cfg(target_os = "linux")]
fn main() {
    use air_core::feed::{Clock, Feed};
    use air_desktop::frames::{CaptureHandle, EncodeCfg};
    use air_desktop::wayland::host::{Frontend, Tick, UiLayout, run};
    use air_desktop::wayland::{companion_hidden, start_capture};
    use air_stage::render::IRect;
    use air_stage::ui::UiInput;
    use resvg::tiny_skia::{Color, Paint, Pixmap, Rect, Transform};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const SIDE: u32 = 120;
    const BLUE: [u8; 3] = [0, 90, 255];
    const PINK: [u8; 3] = [255, 0, 160];

    struct Picture {
        w: usize,
        h: usize,
        rgb: Vec<u8>,
    }
    impl Picture {
        fn new(jpeg: &[u8]) -> Picture {
            let mut d = jpeg_decoder::Decoder::new(jpeg);
            let rgb = d.decode().expect("a JPEG");
            let i = d.info().unwrap();
            Picture { w: i.width as usize, h: i.height as usize, rgb }
        }
        fn at(&self, r: [usize; 4]) -> impl Iterator<Item = [u8; 3]> + '_ {
            (r[1]..r[1] + r[3]).flat_map(move |y| (r[0]..r[0] + r[2]).map(move |x| (y * self.w + x) * 3)).map(|o| [self.rgb[o], self.rgb[o + 1], self.rgb[o + 2]])
        }
        fn share(&self, r: [usize; 4], c: [u8; 3]) -> f32 {
            self.at(r).filter(|p| p.iter().zip(c).all(|(a, b)| a.abs_diff(b) < 40)).count() as f32 / (r[2] * r[3]) as f32
        }
    }

    struct Show {
        clock: Clock,
        feed: Arc<Feed>,
        size: (f32, f32),
        token: std::path::PathBuf,
        out: Option<String>,
        capture: Option<CaptureHandle>,
        drawn: bool,
        /// when the first picture came
        first: Option<f64>,
        before: Option<Picture>,
        ok: Arc<AtomicBool>,
    }
    impl Show {
        fn judge(&mut self, since: f64) {
            let frames = self.feed.since(since);
            let seconds = self.clock.now() - since;
            let last = self.feed.newest().expect("a picture");
            if let Some(o) = &self.out {
                std::fs::write(o, &last.jpeg).unwrap();
            }
            let (now, before) = (Picture::new(&last.jpeg), self.before.take().unwrap());
            let all = [0, 0, now.w, now.h];
            // pixels of the picture for one of the overlay (1.5 on a screen scaled to 150%); a pixel less all around, an edge may be blended
            let px = now.w as f32 / self.size.0;
            let area = |x: f32, y: f32, side: u32| [(x * px).ceil() as usize + 1, (y * px).ceil() as usize + 1, (side as f32 * px) as usize - 3, (side as f32 * px) as usize - 3];
            let place = area(self.size.0 / 2.0 - SIDE as f32 / 2.0, 12.0, SIDE);
            let differ = now.at(place).zip(before.at(place)).filter(|(a, b)| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 24)).count();
            let blue = now.share(place, BLUE).max(before.share(all, BLUE));
            let pink = now.share(area((self.size.0 / 4.0).floor(), (self.size.1 / 3.0).floor(), 90), PINK);
            let rate = frames.len() as f64 / seconds;
            let checks = [
                (format!("the picture is {}x{}, the desktop {}x{} (scale {px})", now.w, now.h, self.size.0, self.size.1), px >= 1.0 && (now.h as f32 - self.size.1 * px).abs() < 2.0),
                (format!("{:.1}% of the companion's place shows the companion", blue * 100.0), blue < 0.001),
                (format!("{differ} pixels there differ from the picture without the companion"), differ == 0),
                (format!("{:.1}% of the drawn box is there", pink * 100.0), pink > 0.99),
                (format!("{rate:.1} pictures a second of a still screen"), rate > 3.0),
            ];
            println!("companion hidden by the compositor: {}", companion_hidden());
            for (what, good) in &checks {
                println!("{} {what}", if *good { "ok  " } else { "FAIL" });
            }
            self.ok.store(checks.iter().all(|c| c.1), Ordering::Relaxed);
        }
    }
    impl Frontend for Show {
        fn output(&mut self, name: &str, origin: (f32, f32), size: (f32, f32), _: i32, _: &[String], _: (f32, f32, f32, f32)) {
            self.size = size;
            let cfg = EncodeCfg { max_side: 0, quality: 90, token_budget: 0, reader: air_core::agent::Reader::Video, shots: false, fps: 24, gpu: std::env::var_os("CPU").is_none() };
            self.capture = Some(start_capture(name, (origin.0 as i32, origin.1 as i32), 24, cfg, self.clock, self.feed.clone(), self.token.clone()).expect("no capture"));
        }
        fn tick(&mut self, _: f32) -> Tick {
            let now = self.clock.now();
            if self.first.is_none() && self.feed.newest().is_some() {
                self.first = Some(now);
            }
            let t = self.first.map_or(0.0, |f| now - f);
            if t > 2.0 && self.before.is_none() {
                self.before = self.feed.newest().map(|f| Picture::new(&f.jpeg));
            }
            let error = self.capture.as_ref().map(|c| c.shared.error.lock().unwrap().clone()).unwrap_or_default();
            if !error.is_empty() {
                println!("FAIL {error}");
            }
            let over = t > 7.0;
            if over {
                self.judge(now - 3.0);
                self.capture = None;
            }
            let pos = if self.before.is_some() { (self.size.0 / 2.0 - SIDE as f32 / 2.0, 12.0) } else { (20.0, self.size.1 / 2.0) };
            let stage_damage = if std::mem::replace(&mut self.drawn, true) { vec![] } else { vec![IRect::new(0, 0, self.size.0 as i32, self.size.1 as i32)] };
            Tick { stage_damage, ui: UiLayout { size: (SIDE, SIDE), pos, keyboard: false, click_through: false }, quit: over || !error.is_empty(), switch: None }
        }
        fn stage_render(&mut self, rect: IRect, scale: f32, out: &mut Pixmap) {
            let mut p = Paint::default();
            p.set_color_rgba8(PINK[0], PINK[1], PINK[2], 255);
            let r = Rect::from_xywh((self.size.0 / 4.0).floor(), (self.size.1 / 3.0).floor(), 90.0, 90.0).unwrap();
            out.fill_rect(r, &p, Transform::from_translate(-rect.x as f32, -rect.y as f32).post_scale(scale, scale), None);
        }
        fn ui_render(&mut self, _: f32, _: &UiInput, scale: f32) -> Pixmap {
            let mut pm = Pixmap::new((SIDE as f32 * scale) as u32, (SIDE as f32 * scale) as u32).unwrap();
            pm.fill(Color::from_rgba8(BLUE[0], BLUE[1], BLUE[2], 255));
            pm
        }
    }

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,wgpu=error,zbus=warn,tracing=warn")).init();
    let mut args = std::env::args().skip(1);
    let Some(token) = args.next() else {
        eprintln!("usage: companioncheck TOKEN_FILE [OUT.jpg]");
        std::process::exit(2);
    };
    let ok = Arc::new(AtomicBool::new(false));
    let show = Show { clock: Clock::start(), feed: Arc::new(Feed::default()), size: (0.0, 0.0), token: token.into(), out: args.next(), capture: None, drawn: false, first: None, before: None, ok: ok.clone() };
    run(Box::new(show), "").expect("the overlay");
    std::process::exit(if ok.load(Ordering::Relaxed) { 0 } else { 1 });
}

#[cfg(not(target_os = "linux"))]
fn main() {}
