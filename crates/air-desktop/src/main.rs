#[cfg(any(target_os = "linux", windows))]
use air_desktop::script::Plan;

fn usage() -> ! {
    eprintln!(
"air-desktop (Wayland tested; Windows and macOS compile-checked)
  caps                         what this compositor offers and which path Autumn Air would use
  probe [--seconds N] [--windowed] [--layer X,Y,W,H]
                               test window that reports pointer vs touch events as text;
                               --layer shows it as a small overlay surface at a known position
  act DRIVER X,Y [X2,Y2]        perform one click (or a drag to X2,Y2) with an input driver, no overlay
  overlay [options]            click-through companion + agent cursor, optionally with real input
    --seconds N                run time (default: length of the script)
    --target X,Y               where the cursor goes and clicks (default 220,160)
    --start X,Y                where it starts (default 700,520)
    --drag-to X,Y              then press, drag here and release
    --input kwin-touch|kwin-pointer|wlr-pointer
                               perform the matching real action (default: draw only)
    --extent W,H               output size for wlr-pointer (default 1280,720)
    --cursor-svg FILE          cursor art (64x64 viewBox)
    --hotspot X,Y              cursor tip inside the 64x64 art (default 12,8)
    --accent R,G,B             click ripple colour
    --no-companion             only the cursor");
    std::process::exit(2)
}

fn pair(s: &str) -> (f32, f32) {
    let mut it = s.split(',').map(|v| v.trim().parse::<f32>().unwrap_or_else(|_| usage()));
    (it.next().unwrap_or_else(|| usage()), it.next().unwrap_or_else(|| usage()))
}

#[cfg(target_os = "linux")]
fn main() {
    use air_desktop::wayland::{caps, input, overlay, probe};
    let mut args = std::env::args().skip(1);
    let r: Result<(), String> = match args.next().as_deref() {
        Some("render") => render(args.collect()),
        Some("caps") => caps::report(),
        Some("probe") => {
            let mut seconds = 20.0;
            let mut fullscreen = true;
            let mut layer = None;
            while let Some(a) = args.next() {
                match a.as_str() {
                    "--seconds" => seconds = args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| usage()),
                    "--windowed" => fullscreen = false,
                    "--layer" => {
                        let v: Vec<f32> = args.next().unwrap_or_else(|| usage()).split(',').map(|s| s.trim().parse().unwrap_or_else(|_| usage())).collect();
                        if v.len() != 4 { usage() }
                        layer = Some((v[0] as i32, v[1] as i32, v[2] as u32, v[3] as u32))
                    }
                    _ => usage(),
                }
            }
            probe::run(seconds, fullscreen, layer)
        }
        Some("act") => {
            let kind = args.next().unwrap_or_else(|| usage());
            let from = pair(&args.next().unwrap_or_else(|| usage()));
            let to = args.next().map(|v| pair(&v));
            match input::connect(&kind, (1280, 720)) {
                Err(e) => Err(e),
                Ok(mut d) => {
                    let nap = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
                    d.down(from.0, from.1);
                    nap(120);
                    if let Some(to) = to {
                        for i in 1..=30 {
                            let t = i as f32 / 30.0;
                            d.motion(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
                            nap(16);
                        }
                        d.up(to.0, to.1);
                    } else {
                        d.up(from.0, from.1);
                    }
                    nap(150);
                    println!("ACT {} done", d.name());
                    Ok(())
                }
            }
        }
        Some("overlay") => {
            let mut plan = Plan { start: (700.0, 520.0), target: (220.0, 160.0), drag_to: None };
            let (mut seconds, mut kind, mut extent) = (None, None::<String>, (1280u32, 720u32));
            let (mut cursor_svg, mut hot, mut accent, mut no_comp) = (overlay::DEFAULT_CURSOR_SVG.to_string(), (12.0, 8.0), (232u8, 137u8, 43u8), false);
            while let Some(a) = args.next() {
                let mut val = || args.next().unwrap_or_else(|| usage());
                match a.as_str() {
                    "--seconds" => seconds = Some(val().parse().unwrap_or_else(|_| usage())),
                    "--target" => plan.target = pair(&val()),
                    "--start" => plan.start = pair(&val()),
                    "--drag-to" => plan.drag_to = Some(pair(&val())),
                    "--input" => kind = Some(val()),
                    "--extent" => {
                        let e = pair(&val());
                        extent = (e.0 as u32, e.1 as u32)
                    }
                    "--cursor-svg" => cursor_svg = std::fs::read_to_string(val()).unwrap_or_else(|e| { eprintln!("{e}"); usage() }),
                    "--hotspot" => hot = pair(&val()),
                    "--accent" => {
                        let v: Vec<u8> = val().split(',').map(|s| s.trim().parse().unwrap_or_else(|_| usage())).collect();
                        if v.len() != 3 { usage() }
                        accent = (v[0], v[1], v[2])
                    }
                    "--no-companion" => no_comp = true,
                    _ => usage(),
                }
            }
            let input = match kind {
                Some(k) => match input::connect(&k, extent) {
                    Ok(i) => Some(i),
                    Err(e) => {
                        eprintln!("input driver: {e}");
                        std::process::exit(1)
                    }
                },
                None => None,
            };
            overlay::run(overlay::Options { plan, seconds, cursor_svg, companion_svg: None, hotspot: hot, accent, input, no_companion: no_comp })
        }
        _ => usage(),
    };
    if let Err(e) = r {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn main() {
    use air_desktop::{input::AgentInput, windows};
    let mut args = std::env::args().skip(1);
    let r: Result<(), String> = match args.next().as_deref() {
        Some("render") => render(args.collect()),
        Some("overlay") => {
            let mut plan = Plan { start: (900.0, 600.0), target: (400.0, 300.0), drag_to: None };
            let (mut seconds, mut touch, mut svg) = (None, false, include_str!("../assets/default-cursor.svg").to_string());
            let (mut hot, mut accent) = ((12.0, 8.0), (232u8, 137u8, 43u8));
            while let Some(a) = args.next() {
                let mut val = || args.next().unwrap_or_else(|| usage());
                match a.as_str() {
                    "--seconds" => seconds = Some(val().parse().unwrap_or_else(|_| usage())),
                    "--target" => plan.target = pair(&val()),
                    "--start" => plan.start = pair(&val()),
                    "--drag-to" => plan.drag_to = Some(pair(&val())),
                    "--input" => touch = val() == "touch",
                    "--cursor-svg" => svg = std::fs::read_to_string(val()).unwrap_or_else(|_| usage()),
                    "--hotspot" => hot = pair(&val()),
                    "--accent" => {
                        let v: Vec<u8> = val().split(',').map(|s| s.trim().parse().unwrap_or_else(|_| usage())).collect();
                        if v.len() != 3 { usage() }
                        accent = (v[0], v[1], v[2])
                    }
                    _ => usage(),
                }
            }
            let input: Option<Box<dyn AgentInput>> = if touch { windows::TouchInput::new().map(|t| Box::new(t) as Box<dyn AgentInput>).ok() } else { None };
            windows::run_demo(plan, seconds, &svg, hot, accent, input)
        }
        _ => usage(),
    };
    if let Err(e) = r {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("render") => {
            if let Err(e) = render(args.collect()) {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        _ => {
            let _ = pair;
            eprintln!("this OS has no overlay runner yet: input is in src/macos, overlay flags in docs/DESKTOP_PRESENCE.md");
            usage()
        }
    }
}

/// `render IN.svg OUT.png [SIZE]` renders an SVG through the same path the overlay uses.
fn render(a: Vec<String>) -> Result<(), String> {
    use air_desktop::sprite::{Sprite, skia};
    if a.len() < 2 { usage() }
    let size: u32 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(128);
    let svg = std::fs::read_to_string(&a[0]).map_err(|e| format!("{}: {e}", a[0]))?;
    let pix = Sprite::from_svg(&svg)?.render(size, size, skia::Transform::identity());
    pix.save_png(&a[1]).map_err(|e| e.to_string())
}
