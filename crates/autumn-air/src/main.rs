//! Autumn Air: an AI companion that watches the desktop as live video, listens, and acts with its own cursor.
#[cfg(feature = "desktop")]
mod app;
#[cfg(feature = "desktop")]
mod check;
#[cfg(feature = "desktop")]
mod desk;
mod launch;
mod server;
#[cfg(feature = "desktop")]
mod speech;

use air_core::config::Config;
use air_core::paths::Paths;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

#[derive(Default, Clone)]
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub struct Opts {
    /// start the backend at once instead of waiting for the Start button
    pub auto_start: bool,
    /// connect to this server (`host` or `host:port`) at once instead of waiting for the menu (testing)
    pub connect: Option<String>,
    pub model: Option<PathBuf>,
    pub lora: Option<PathBuf>,
    pub monitor: Option<String>,
    pub no_speech: bool,
    pub no_input: bool,
    /// a WAV file played as if it were the microphone (testing)
    pub wav: Option<PathBuf>,
    /// the URL of a Strata server that is already running (testing)
    pub backend: Option<String>,
    /// no window: share this PC's model with the local network
    pub server: bool,
    /// no window: try the model on the tasks of this file (testing)
    pub check: Option<PathBuf>,
    /// with `check`: the model is asked for pixels in place of 0..1000
    pub pixels: bool,
    /// with `check`: where the answers go
    pub out: Option<PathBuf>,
    /// write the prompt and the tools the model gets to this file, then end
    pub prompt: Option<PathBuf>,
    /// no window: install or rebuild strata-autumn-edition, then end
    pub setup: bool,
    /// with `server` (or `setup`): autumn-engine in place of strata-autumn-edition
    pub autumn_engine: bool,
    pub port: Option<u16>,
    /// the graphics cards for Strata (`all`, `0,1`, ...); the settings say otherwise
    pub gpus: Option<air_core::config::Gpus>,
}

const HELP: &str = "Autumn Air - an AI companion for the desktop

usage: autumn-air [options]

  --auto-start         start the inference backend right away
  --connect ADDRESS    connect to a server at once (a PC running autumn-air --server)
  --model FILE         use this GGUF model this time
  --lora FILE          load this LoRA adapter (a llama.cpp adapter GGUF) with the model this time (Qwen4 models)
  --monitor NAME       work on this monitor (e.g. DP-1)
  --no-speech          do not listen to the microphone
  --no-input           the agent may draw and write, but never click or type
  --home DIR           use DIR as the Autumn Air folder (default: the config folder of the system, in autumn_air)
  --backend URL        use a Strata server that is already running instead of starting one
  --setup              no window: install strata-autumn-edition (or build what changed in the copy that is there), then end
  --server             no window: run the model of this PC for other PCs on the local network (they press Connect)
  --autumnengine       with --server: run the model on autumn-engine instead of strata-autumn-edition; it is installed by itself the first time
                       (with --setup: install autumn-engine, or bring the installed one up to date, then end)
  --gpus LIST          the graphics cards for the model: all, or numbers like 0,1 (with --server the default is every usable card, split with Strata's layer split)
  --port N             with --server: the port to listen on (default 18766)
  --check FILE         no window: try the model on the tasks of FILE (JSON lines: a picture of a screen, what the user says, what is
                       expected) and say how many it got right; nothing is clicked (testing)
  --out FILE           with --check: write every answer to FILE
  --pixels             with --check: ask the model for pixels in place of 0 to 1000 (to compare the two)
  --prompt FILE        write the system prompt and the tools the model gets to FILE as JSON (to make training data with)
  --speech-wav FILE    play a WAV file as the microphone (testing)
  --version, --help

Everything Autumn Air keeps (settings, models, speech models, screenshots, logs, history) is in its
folder, so deleting the program loses nothing.";

static SIGNALLED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    SIGNALLED.store(true, std::sync::atomic::Ordering::Relaxed);
}

struct Tee(Option<std::fs::File>);
impl std::io::Write for Tee {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(b);
        if let Some(f) = self.0.as_mut() {
            let _ = f.write_all(b);
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn parse() -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut a = std::env::args().skip(1);
    while let Some(x) = a.next() {
        let mut val = |n: &str| a.next().ok_or(format!("{n} needs a value"));
        match x.as_str() {
            "--auto-start" => o.auto_start = true,
            "--connect" => o.connect = Some(val("--connect")?),
            "--no-speech" => o.no_speech = true,
            "--no-input" => o.no_input = true,
            "--server" => o.server = true,
            "--setup" => o.setup = true,
            "--autumnengine" | "--autumn-engine" => o.autumn_engine = true,
            "--check" => o.check = Some(val("--check")?.into()),
            "--pixels" => o.pixels = true,
            "--out" => o.out = Some(val("--out")?.into()),
            "--prompt" => o.prompt = Some(val("--prompt")?.into()),
            "--gpus" => o.gpus = Some(air_core::config::Gpus::parse(&val("--gpus")?)?),
            "--port" => o.port = Some(val("--port")?.parse().map_err(|_| "--port needs a number".to_string())?),
            "--model" => o.model = Some(val("--model")?.into()),
            "--lora" => o.lora = Some(val("--lora")?.into()),
            "--monitor" => o.monitor = Some(val("--monitor")?),
            "--speech-wav" => o.wav = Some(val("--speech-wav")?.into()),
            "--backend" => o.backend = Some(val("--backend")?.trim_end_matches('/').to_string()),
            "--home" => unsafe { std::env::set_var("AUTUMN_AIR_HOME", val("--home")?) },
            "--version" => {
                println!("autumn-air {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--help" | "-h" => {
                println!("{HELP}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown option {other}; see --help")),
        }
    }
    if o.autumn_engine && !(o.server || o.setup) {
        return Err("--autumnengine goes with --server: only the server mode can run the model on autumn-engine".into());
    }
    if o.autumn_engine && o.backend.is_some() {
        return Err("--backend names a server that is already running, so --autumnengine has nothing to start: leave one of them out".into());
    }
    Ok(o)
}

fn main() {
    let opts = match parse() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("autumn-air: {e}");
            std::process::exit(2);
        }
    };
    let paths = Paths::discover();
    if let Err(e) = paths.ensure() {
        eprintln!("autumn-air: cannot create {}: {e}", paths.root.display());
        std::process::exit(1);
    }
    let log_file = std::fs::OpenOptions::new().create(true).append(true).open(paths.logs().join("autumn-air.log")).ok();
    env_logger::Builder::new().filter_level(log::LevelFilter::Info).parse_default_env().target(env_logger::Target::Pipe(Box::new(Tee(log_file)))).format_timestamp_millis().init();
    unsafe {
        for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::signal(s, on_signal as *const () as usize);
        }
    }
    let cfg = Config::load(&paths);
    log::info!("Autumn Air {} in {}", env!("CARGO_PKG_VERSION"), paths.root.display());
    let result = if opts.setup {
        server::setup(&cfg, &paths, opts.autumn_engine, &SIGNALLED)
    } else if opts.check.is_some() || opts.prompt.is_some() {
        try_out(opts, paths, cfg)
    } else if opts.server {
        server::run(opts, paths, cfg, &SIGNALLED)
    } else {
        run(opts, paths, cfg)
    };
    if let Err(e) = result {
        eprintln!("autumn-air: {e}");
        std::process::exit(1);
    }
}

#[cfg(all(target_os = "linux", feature = "desktop"))]
fn run(opts: Opts, paths: Paths, cfg: Config) -> Result<(), String> {
    let monitor = cfg.monitor.clone();
    let monitor = opts.monitor.clone().unwrap_or(monitor);
    let front = app::App::new(paths, cfg, opts, &SIGNALLED)?;
    air_desktop::wayland::host::run(Box::new(front), &monitor)
}

#[cfg(all(not(target_os = "linux"), feature = "desktop"))]
fn run(_: Opts, _: Paths, _: Config) -> Result<(), String> {
    Err("this build has the Wayland overlay only; the Windows and macOS overlays are not wired into the program yet".into())
}

#[cfg(not(feature = "desktop"))]
fn run(_: Opts, _: Paths, _: Config) -> Result<(), String> {
    Err("this build is a server only (built without the desktop feature): start it with --server".into())
}

#[cfg(feature = "desktop")]
fn try_out(opts: Opts, paths: Paths, cfg: Config) -> Result<(), String> {
    match &opts.prompt {
        Some(file) => check::write_prompt(file),
        None => check::run(opts, paths, cfg, &SIGNALLED),
    }
}

#[cfg(not(feature = "desktop"))]
fn try_out(_: Opts, _: Paths, _: Config) -> Result<(), String> {
    Err("--check and --prompt need a build with the desktop feature".into())
}
