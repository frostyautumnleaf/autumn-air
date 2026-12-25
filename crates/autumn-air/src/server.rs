//! `autumn-air --server`: no window, no screen. The program starts Strata with the chosen model
//! and shares it with the other PCs of the local network, so a PC with a weak graphics card can
//! borrow this one's.
//!
//! What it shares is only the model. The screen, the keyboard and the pointer stay on the client:
//! it captures its own video, sends it with each request and does what the model's tool calls say.
//!
//! The server listens on the local addresses of this PC only (never on a public one), refuses every
//! peer that is not a local address, and lets one PC use the model at a time (the Strata engine
//! keeps one conversation's cache, and two agents would keep throwing each other's away).
//! Between them sits a plain HTTP forwarder to Strata, which stays on 127.0.0.1.
//!
//! `--autumnengine` puts autumn-engine in Strata's place: installed the first time like Strata is, started on the same
//! local port, asked the same requests. For the clients nothing changes.
use crate::Opts;
use crate::launch::{self, Launch};
use air_core::config::Config;
use air_core::gguf::{self, ModelInfo};
use air_core::lan::{self, DEFAULT_PORT, Info, PROTOCOL, ServerCard, ServerChoice, ServerSettings, ServerView, is_lan};
use air_core::paths::Paths;
use air_core::strata::Backend;
use air_core::strata_setup::{Engine, Op, Setup, State};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A client that has not sent a request for this long loses its place to the next one.
const LEASE_IDLE: Duration = Duration::from_secs(600);
/// the biggest request head (the request line and headers) that is read
const MAX_HEAD: usize = 64 * 1024;

/// what the server is running now, and what it is doing
struct Live {
    info: Info,
    upstream: SocketAddr,
    /// `ready`, `restarting` or `failed`
    status: &'static str,
    detail: String,
    since: Instant,
    /// the settings the running model was started with
    running: ServerSettings,
}

pub struct Shared {
    live: Mutex<Live>,
    /// the PC that is using the model, and when it last asked for something
    lease: Mutex<Option<(IpAddr, Instant)>>,
    /// the saved settings (what the next start uses); a client changes them over the network
    cfg: Mutex<Config>,
    paths: Paths,
    /// a client asked for a restart
    restart: AtomicBool,
}

fn plain(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v) => v.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        _ => ip,
    }
}

impl Shared {
    fn holder(&self) -> Option<IpAddr> {
        match *self.lease.lock().unwrap() {
            Some((ip, t)) if t.elapsed() < LEASE_IDLE => Some(ip),
            _ => None,
        }
    }

    /// Take the model for `ip`, or keep it. False when another PC has it.
    fn touch(&self, ip: IpAddr) -> bool {
        let ip = plain(ip);
        let mut l = self.lease.lock().unwrap();
        match *l {
            Some((h, t)) if h != ip && t.elapsed() < LEASE_IDLE => false,
            old => {
                if old.map(|o| o.0) != Some(ip) {
                    log::info!("{ip} is now using the model");
                }
                *l = Some((ip, Instant::now()));
                true
            }
        }
    }

    fn release(&self, ip: IpAddr) {
        let ip = plain(ip);
        let mut l = self.lease.lock().unwrap();
        if l.map(|o| o.0) == Some(ip) {
            log::info!("{ip} is done with the model");
            *l = None;
        }
    }

    fn info_for(&self, ip: IpAddr) -> Info {
        let holder = self.holder();
        Info { busy: holder.is_some(), you: holder == Some(plain(ip)), ..self.live.lock().unwrap().info.clone() }
    }

    /// why a request cannot be served now (the server is loading a model, or the last start failed), if so
    fn unavailable(&self) -> Option<String> {
        let l = self.live.lock().unwrap();
        match l.status {
            "ready" => None,
            "restarting" => Some(format!("the server is restarting ({})", if l.detail.is_empty() { "loading the model" } else { &l.detail })),
            _ => Some(format!("the server's model is not running: {}", l.detail)),
        }
    }

    /// the saved settings, what they can be set to, and what the server is doing
    fn view(&self) -> ServerView {
        let cfg = self.cfg.lock().unwrap().clone();
        let l = self.live.lock().unwrap();
        let mut v = options(&cfg, &self.paths);
        v.settings = settings_of(&cfg);
        v.running = l.running.clone();
        v.status = l.status.to_string();
        v.detail = l.detail.clone();
        v.secs = if l.status == "ready" { 0 } else { l.since.elapsed().as_secs() as u32 };
        v
    }

    /// Check new settings and save them as the settings of the next start. The running model is not touched.
    fn change(&self, new: &ServerSettings) -> Result<(), String> {
        new.check()?;
        let path = std::path::PathBuf::from(&new.model);
        let model = gguf::probe(&path).ok_or_else(|| format!("{} is not a readable GGUF model on the server.", new.model))?;
        if !model.usable() {
            return Err(format!("{} cannot be used: the agent needs a Qwen3.5, Qwen4 or Gemma 4 model with a vision projector (mmproj file) next to it.", model.label()));
        }
        let lora = (!new.lora.is_empty()).then(|| std::path::PathBuf::from(&new.lora));
        if let Some(l) = &lora {
            gguf::check_lora(l, &model)?;
        }
        let mut cfg = self.cfg.lock().unwrap();
        if cfg.strata.autumn_engine {
            air_core::autumn_engine::runs(&model)?;
        }
        cfg.model.path = Some(path);
        cfg.model.lora = lora;
        cfg.strata.context = new.context;
        cfg.strata.kv = new.kv.clone();
        cfg.strata.gpu = air_core::config::Gpus::parse(&new.gpus)?;
        cfg.strata.prefill = new.prefill.clone();
        cfg.strata.draft = new.draft;
        cfg.strata.layer_split = new.layer_split.trim().to_string();
        cfg.video.frames = new.frames;
        cfg.save(&self.paths)?;
        log::info!("server: settings changed (model {}, context {}, KV {}, cards {})", model.label(), new.context, new.kv, new.gpus);
        Ok(())
    }
}

fn gpus_text(g: &air_core::config::Gpus) -> String {
    match g {
        air_core::config::Gpus::One(n) => n.to_string(),
        air_core::config::Gpus::Many(v) => v.iter().map(u32::to_string).collect::<Vec<_>>().join(","),
        air_core::config::Gpus::Word(w) => w.clone(),
    }
}

fn settings_of(cfg: &Config) -> ServerSettings {
    ServerSettings {
        model: cfg.model.path.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
        lora: cfg.model.lora.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
        context: cfg.strata.context,
        kv: cfg.strata.kv.clone(),
        gpus: gpus_text(&cfg.strata.gpu),
        prefill: cfg.strata.prefill.clone(),
        draft: cfg.strata.draft,
        layer_split: cfg.strata.layer_split.clone(),
        frames: cfg.video.frames,
    }
}

/// the models, adapters and cards of this PC that the settings can name
fn options(cfg: &Config, paths: &Paths) -> ServerView {
    let mut dirs = cfg.model.dirs.clone();
    dirs.push(paths.models());
    if let Some(d) = cfg.model.path.as_ref().and_then(|p| p.parent()) {
        dirs.push(d.to_path_buf());
    }
    let models = gguf::scan(&dirs).into_iter().filter(|m| fits(cfg, m)).map(|m| ServerChoice { path: m.path.to_string_lossy().to_string(), label: m.label() }).collect();
    let mut ldirs = cfg.model.lora_dirs.clone();
    ldirs.push(paths.loras());
    ldirs.extend(dirs.iter().cloned());
    if let Some(d) = cfg.model.lora.as_ref().and_then(|p| p.parent()) {
        ldirs.push(d.to_path_buf());
    }
    let loras = gguf::scan_loras(&ldirs).into_iter().map(|m| ServerChoice { path: m.path.to_string_lossy().to_string(), label: gguf::lora_label(&m.path) }).collect();
    let cards = air_core::strata::cards().into_iter().map(|c| ServerCard { index: c.index, name: c.name, mib: c.mib }).collect();
    ServerView { models, loras, cards, ..Default::default() }
}

// ---- a little HTTP -------------------------------------------------------------------------------

struct Head {
    first: String,
    headers: Vec<(String, String)>,
}

/// Read up to the blank line that ends a message head; returns the head and the bytes read past it.
fn read_head(s: &mut impl Read) -> io::Result<(Head, Vec<u8>)> {
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "closed before the end of the head"));
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(end + 4);
            let text = String::from_utf8_lossy(&buf[..end]).to_string();
            let mut lines = text.split("\r\n");
            let first = lines.next().unwrap_or("").to_string();
            let headers = lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))).collect();
            return Ok((Head { first, headers }, rest));
        }
        if buf.len() > MAX_HEAD {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the head is too long"));
        }
    }
}

impl Head {
    /// the head again, with the headers that are about the connection replaced by `Connection: close`
    /// (every connection carries one exchange: nothing has to track where a message ends)
    fn close(&self) -> Vec<u8> {
        let mut out = format!("{}\r\n", self.first);
        for (k, v) in &self.headers {
            if !matches!(k.to_ascii_lowercase().as_str(), "connection" | "keep-alive" | "proxy-connection") {
                out.push_str(&format!("{k}: {v}\r\n"));
            }
        }
        out.push_str("Connection: close\r\n\r\n");
        out.into_bytes()
    }
}

fn reply(s: &mut TcpStream, code: u16, reason: &str, json: &serde_json::Value) {
    let body = json.to_string();
    let _ = write!(s, "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    let _ = s.flush();
}

/// the body of a small request (settings): what came with the head, and the rest up to Content-Length
fn read_body(c: &mut TcpStream, head: &Head, mut body: Vec<u8>) -> Result<Vec<u8>, String> {
    let want: usize = head.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.parse().ok()).ok_or("the request has no Content-Length")?;
    if want > MAX_HEAD {
        return Err("the request is too big".into());
    }
    let _ = c.set_read_timeout(Some(Duration::from_secs(15)));
    let mut chunk = [0u8; 4096];
    while body.len() < want {
        let n = c.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("the request ended early".into());
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let _ = c.set_read_timeout(None);
    body.truncate(want);
    Ok(body)
}

fn serve(mut c: TcpStream, peer: SocketAddr, sh: Arc<Shared>) {
    if !is_lan(peer.ip()) {
        log::warn!("refused {peer}: not a local network address");
        reply(&mut c, 403, "Forbidden", &serde_json::json!({"error": {"message": "this server only answers PCs on the local network"}}));
        return;
    }
    let _ = c.set_read_timeout(Some(Duration::from_secs(15)));
    let (head, rest) = match read_head(&mut c) {
        Ok(h) => h,
        Err(_) => return,
    };
    let _ = c.set_read_timeout(None);
    let mut parts = head.first.split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let ip = peer.ip();
    match (method, path.split('?').next().unwrap_or("")) {
        ("GET", "/autumn/info") => reply(&mut c, 200, "OK", &serde_json::to_value(sh.info_for(ip)).unwrap()),
        ("POST", "/autumn/connect") => {
            if let Some(why) = sh.unavailable() {
                reply(&mut c, 503, "Unavailable", &serde_json::json!({"error": {"message": why}}));
            } else if sh.touch(ip) {
                reply(&mut c, 200, "OK", &serde_json::to_value(sh.info_for(ip)).unwrap());
            } else {
                reply(&mut c, 423, "Locked", &serde_json::json!({"error": {"message": "another PC is using this server now"}}));
            }
        }
        ("POST", "/autumn/release") => {
            sh.release(ip);
            reply(&mut c, 200, "OK", &serde_json::json!({}));
        }
        // the server's own settings: anyone on the network may look, only the PC that uses the server may change them
        ("GET", "/autumn/settings") => reply(&mut c, 200, "OK", &serde_json::to_value(sh.view()).unwrap()),
        ("POST", "/autumn/settings") => {
            if !sh.touch(ip) {
                return reply(&mut c, 423, "Locked", &serde_json::json!({"error": {"message": "another PC is using this server now"}}));
            }
            let body = match read_body(&mut c, &head, rest) {
                Ok(b) => b,
                Err(e) => return reply(&mut c, 400, "Bad Request", &serde_json::json!({"error": {"message": e}})),
            };
            match serde_json::from_slice::<ServerSettings>(&body).map_err(|e| format!("the settings are not understood: {e}")).and_then(|n| sh.change(&n)) {
                Ok(()) => reply(&mut c, 200, "OK", &serde_json::to_value(sh.view()).unwrap()),
                Err(e) => reply(&mut c, 422, "Unprocessable", &serde_json::json!({"error": {"message": e}})),
            }
        }
        ("POST", "/autumn/restart") => {
            if !sh.touch(ip) {
                return reply(&mut c, 423, "Locked", &serde_json::json!({"error": {"message": "another PC is using this server now"}}));
            }
            log::info!("server: {ip} asked for a restart");
            {
                let mut l = sh.live.lock().unwrap();
                l.status = "restarting";
                l.detail = "stopping the model".into();
                l.since = Instant::now();
            }
            sh.restart.store(true, Ordering::Relaxed);
            reply(&mut c, 200, "OK", &serde_json::to_value(sh.view()).unwrap());
        }
        (_, p) if p.starts_with("/autumn/") => reply(&mut c, 404, "Not Found", &serde_json::json!({"error": {"message": "unknown request"}})),
        _ => forward(c, head, rest, ip, &sh),
    }
}

/// Pass a request on to Strata and its answer back, whatever it is (a chat request with video
/// frames is a few megabytes; the answer may be streamed).
fn forward(mut c: TcpStream, head: Head, rest: Vec<u8>, ip: IpAddr, sh: &Shared) {
    if let Some(why) = sh.unavailable() {
        return reply(&mut c, 503, "Unavailable", &serde_json::json!({"error": {"message": why, "type": "restarting"}}));
    }
    if !sh.touch(ip) {
        return reply(&mut c, 423, "Locked", &serde_json::json!({"error": {"message": "another PC is using this server now", "type": "busy"}}));
    }
    let upstream = sh.live.lock().unwrap().upstream;
    let mut up = match TcpStream::connect_timeout(&upstream, Duration::from_secs(5)) {
        Ok(u) => u,
        Err(e) => return reply(&mut c, 502, "Bad Gateway", &serde_json::json!({"error": {"message": format!("the backend does not answer: {e}")}})),
    };
    if up.write_all(&head.close()).is_err() || up.write_all(&rest).is_err() {
        return reply(&mut c, 502, "Bad Gateway", &serde_json::json!({"error": {"message": "the backend closed the connection"}}));
    }
    // the rest of the request body goes up on a thread while the answer comes down here
    let (mut c_in, mut up_out) = match (c.try_clone(), up.try_clone()) {
        (Ok(a), Ok(b)) => (a, b),
        _ => return,
    };
    std::thread::spawn(move || {
        let _ = io::copy(&mut c_in, &mut up_out);
        let _ = up_out.shutdown(Shutdown::Write);
    });
    match read_head(&mut up) {
        Ok((resp, body_start)) => {
            let _ = c.write_all(&resp.close());
            let _ = c.write_all(&body_start);
            let _ = io::copy(&mut up, &mut c);
        }
        Err(_) => reply(&mut c, 502, "Bad Gateway", &serde_json::json!({"error": {"message": "the backend gave no answer"}})),
    }
    let _ = c.shutdown(Shutdown::Both);
    let _ = up.shutdown(Shutdown::Both);
    sh.touch(ip);
}

fn listen(addr: SocketAddr, sh: Arc<Shared>) -> io::Result<()> {
    let l = TcpListener::bind(addr)?;
    std::thread::Builder::new().name(format!("serve-{addr}")).spawn(move || {
        for s in l.incoming().flatten() {
            if let Ok(peer) = s.peer_addr() {
                let sh = sh.clone();
                let _ = std::thread::Builder::new().name("serve-conn".into()).spawn(move || serve(s, peer, sh));
            }
        }
    })?;
    Ok(())
}

// ---- the program -----------------------------------------------------------------------------------

/// the server's engine can run this model as an agent
fn fits(cfg: &Config, m: &ModelInfo) -> bool {
    m.usable() && (!cfg.strata.autumn_engine || air_core::autumn_engine::runs(m).is_ok())
}

/// the KV cache type the backend runs with: the settings' for Strata; autumn-engine has one kind
fn kv_of(cfg: &Config) -> String {
    if cfg.strata.autumn_engine { "fp16".into() } else { cfg.strata.kv.clone() }
}

/// the model to share: the one in the settings, else the first usable one found
fn choose_model(cfg: &Config, paths: &Paths) -> Result<ModelInfo, String> {
    let mut dirs = cfg.model.dirs.clone();
    dirs.push(paths.models());
    if let Some(d) = cfg.model.path.as_ref().and_then(|p| p.parent()) {
        dirs.push(d.to_path_buf());
    }
    let found = gguf::scan(&dirs);
    let path = cfg.model.path.clone().filter(|p| p.exists()).or_else(|| found.iter().find(|m| fits(cfg, m)).map(|m| m.path.clone()));
    let path = path.ok_or("No model is chosen: start with --model FILE (a Qwen3.5 GGUF with its mmproj next to it), or choose one in the settings of the normal program (they are shared).")?;
    let info = found.iter().find(|m| m.path == path).cloned().or_else(|| gguf::probe(&path)).ok_or_else(|| format!("{} is not a readable GGUF model.", path.display()))?;
    if !info.usable() {
        return Err(format!("{} cannot be used: the agent needs a Qwen3.5 family model with a vision projector (mmproj file) next to it.", info.label()));
    }
    if cfg.strata.autumn_engine {
        air_core::autumn_engine::runs(&info)?;
    }
    Ok(info)
}

fn host_port(base: &str) -> Result<SocketAddr, String> {
    let hp = base.trim_start_matches("http://").trim_end_matches('/');
    hp.to_socket_addrs().ok().and_then(|mut a| a.next()).ok_or_else(|| format!("cannot find the backend at {base}"))
}

/// `autumn-air --setup`: install strata-autumn-edition, or build what changed in the copy that is there, and end.
/// It is Settings > Backend > Install without the window. A copy that is there keeps its source files as they are.
/// With `--autumnengine` it is about autumn-engine: installed, or brought up to date with GitHub.
pub fn setup(cfg: &Config, paths: &Paths, autumn_engine: bool, signalled: &AtomicBool) -> Result<(), String> {
    if autumn_engine {
        let setup = Setup::autumn_engine(paths);
        // (there is no Update button for it, so this is where it gets the new changes)
        let op = if setup.snapshot().root.is_some() { Op::Update } else { Op::Install };
        install(Engine::Autumn, op, &setup, cfg, paths, signalled)?;
        log::info!("ready: autumn-engine in {}; start the server with --server --autumnengine", setup.snapshot().root.unwrap_or_default().display());
        return Ok(());
    }
    install(Engine::Strata, Op::Install, &Setup::new(paths, &cfg.strata), cfg, paths, signalled)?;
    let ins = air_core::strata::locate(&cfg.strata, paths)?;
    log::info!("ready: {} with the engine {} and the picture reader {}", ins.root.display(), ins.engine.display(), ins.vision.display());
    Ok(())
}

/// The backend is installed and built, or it is made so now: downloaded into the Autumn Air folder (the default
/// config directory) and compiled, the same as Settings > Backend > Install, with the progress in the log.
fn ensure_backend(cfg: &Config, paths: &Paths, signalled: &AtomicBool) -> Result<(), String> {
    let engine = if cfg.strata.autumn_engine { Engine::Autumn } else { Engine::Strata };
    let setup = Setup::of(engine, paths, &cfg.strata);
    match setup.snapshot().state {
        State::Installed | State::UpToDate | State::UpdateAvailable(_) => Ok(()),
        _ => install(engine, Op::Install, &setup, cfg, paths, signalled),
    }
}

fn install(engine: Engine, op: Op, setup: &Setup, cfg: &Config, paths: &Paths, signalled: &AtomicBool) -> Result<(), String> {
    let name = engine.name();
    match engine.root(&cfg.strata, paths) {
        Some(root) => log::info!("building {name} in {} (the first time takes a while: it compiles the engine for your graphics card)", root.display()),
        None => log::info!("{name} is not installed yet; installing it into {} (this takes a while: it compiles the engine for your graphics card)", paths.root.join(name).display()),
    }
    setup.start(op, &cfg.strata, false);
    let (mut step, mut shown) = (String::new(), -1i32);
    let mut last_line = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        if signalled.load(Ordering::Relaxed) {
            setup.shutdown();
            return Err(format!("stopped while installing {name}"));
        }
        let snap = setup.snapshot();
        match snap.state {
            State::Working(_) | State::Checking => {
                let pct = (snap.progress * 100.0) as i32 / 5 * 5;
                if snap.step != step || pct != shown || last_line.elapsed() > Duration::from_secs(60) {
                    log::info!("server: installing {name}, {} ({pct}%, {:.0} s): {}", snap.step, snap.secs, snap.detail);
                    (step, shown, last_line) = (snap.step, pct, Instant::now());
                }
            }
            State::Failed(_) => return Err(format!("could not install {name}: {}", snap.detail)),
            _ => {
                if snap.detail == "cancelled" {
                    return Err(format!("the install of {name} was cancelled"));
                }
                log::info!("server: {name} installed ({})", snap.version);
                return Ok(());
            }
        }
    }
}

/// a model started, or why not
pub(crate) struct Started {
    pub backend: Option<Backend>,
    pub base: String,
    pub name: String,
    pub label: String,
}

/// Start the model the settings name, and wait until it answers. `Ok(None)`: the server was stopped meanwhile.
/// `progress` hears what is going on (the install, the loading).
pub(crate) fn start_backend(cfg: &mut Config, paths: &Paths, external: Option<&str>, signalled: &AtomicBool, progress: &dyn Fn(&str)) -> Result<Option<Started>, String> {
    let model = if external.is_some() { None } else { Some(choose_model(cfg, paths)?) };
    if let Some(m) = &model {
        cfg.model.path = Some(m.path.clone());
        cfg.strata.qwen4 = m.arch == air_core::gguf::QWEN4;
        cfg.strata.gemma = m.arch == air_core::gguf::GEMMA4 || m.arch == air_core::gguf::MUSE;   // both run on strata-gemma and read each frame as a picture
        cfg.video.gemma = cfg.strata.gemma;
        cfg.video.muse = m.arch == air_core::gguf::MUSE;
        if let Some(l) = &cfg.model.lora {
            gguf::check_lora(l, m)?;
        }
        cfg.strata.lora = cfg.model.lora.clone();
    }
    if external.is_none() {
        ensure_backend(cfg, paths, signalled)?;
    }
    let label = model.as_ref().map(|m| m.label()).unwrap_or_default();
    log::info!("server: starting {} (context {}, KV {})", if label.is_empty() { "the backend that is already running".into() } else { label.clone() }, cfg.strata.context, kv_of(cfg));

    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = channel();
    let (c2, cfg2, paths2, ext) = (cancel.clone(), cfg.clone(), paths.clone(), external.map(str::to_string));
    let launcher = std::thread::Builder::new().name("launcher".into()).spawn(move || launch::run(cfg2, paths2, model, ext, c2, vec![], tx)).map_err(|e| e.to_string())?;
    let mut last = String::new();
    loop {
        if signalled.load(Ordering::Relaxed) {
            cancel.store(true, Ordering::Relaxed);
            let _ = launcher.join();
            return Ok(None);
        }
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(Launch::Progress(t)) => {
                if t != last {
                    log::info!("server: {t}");
                    progress(&t);
                    last = t;
                }
            }
            Ok(Launch::Ready { backend, base, model, .. }) => {
                let _ = launcher.join();
                let label = if label.is_empty() { model.clone() } else { label };
                return Ok(Some(Started { backend, base, name: model, label }));
            }
            Ok(Launch::Failed(e)) => {
                let _ = launcher.join();
                return Err(e);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("the launcher stopped without an answer".into()),
        }
    }
}

fn info_of(cfg: &Config, name: &str, label: &str) -> Info {
    Info { program: "autumn-air".into(), protocol: PROTOCOL, version: env!("CARGO_PKG_VERSION").into(), model: name.to_string(), label: label.to_string(), context: cfg.strata.context, kv: kv_of(cfg), busy: false, you: false, gemma: cfg.strata.gemma, muse: cfg.video.muse, frames: cfg.video.frames }
}

pub fn run(opts: Opts, paths: Paths, mut cfg: Config, signalled: &'static AtomicBool) -> Result<(), String> {
    if let Some(m) = &opts.model {
        cfg.model.path = Some(m.clone());
    }
    if let Some(l) = &opts.lora {
        cfg.model.lora = Some(l.clone());
    }
    // nobody sits at this PC: every card that Strata can use is used, unless the settings or --gpus name some
    cfg.strata.headless = true;
    cfg.strata.autumn_engine = opts.autumn_engine;
    if let Some(g) = &opts.gpus {
        cfg.strata.gpu = g.clone();
    }
    let port = opts.port.unwrap_or(DEFAULT_PORT);
    let mut run_cfg = cfg.clone();
    let Some(first) = start_backend(&mut run_cfg, &paths, opts.backend.as_deref(), signalled, &|_| {})? else { return Ok(()) };
    // what the model was chosen as (the first usable one when the settings named none) is what the settings say from now on
    cfg.model.path = run_cfg.model.path.clone();
    let mut backend = first.backend;
    let sh = Arc::new(Shared {
        live: Mutex::new(Live { info: info_of(&run_cfg, &first.name, &first.label), upstream: host_port(&first.base)?, status: "ready", detail: String::new(), since: Instant::now(), running: settings_of(&cfg) }),
        lease: Mutex::new(None),
        cfg: Mutex::new(cfg),
        paths: paths.clone(),
        restart: AtomicBool::new(false),
    });
    let mut shown: Vec<Ipv4Addr> = vec![];
    for ip in lan::lan_addresses() {
        match listen(SocketAddr::new(IpAddr::V4(ip), port), sh.clone()) {
            Ok(()) => {
                if !ip.is_loopback() {
                    shown.push(ip);
                }
            }
            Err(e) => log::warn!("server: cannot listen on {ip}:{port}: {e}"),
        }
    }
    if shown.is_empty() {
        return Err(format!("no local network address is free on port {port} (a PC that is not on a local network has nothing to share with); try --port"));
    }
    for ip in &shown {
        log::info!("server: ready. On another PC, press Connect and type {ip}{}", if port == DEFAULT_PORT { String::new() } else { format!(":{port}") });
    }
    {
        let l = sh.live.lock().unwrap();
        log::info!("server: model {} with {} tokens of context. Only local network addresses are answered; one PC at a time. Stop with Ctrl-C.", l.info.label, l.info.context);
    }

    let mut last_check = Instant::now();
    while !signalled.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(250));
        if sh.restart.swap(false, Ordering::Relaxed) {
            // the saved settings take over: stop the model, start it again with them
            drop(backend.take());
            let mut next = sh.cfg.lock().unwrap().clone();
            next.strata.headless = true;
            next.strata.autumn_engine = opts.autumn_engine;
            let shp = sh.clone();
            let progress = move |t: &str| {
                shp.live.lock().unwrap().detail = t.to_string();
            };
            match start_backend(&mut next, &paths, opts.backend.as_deref(), signalled, &progress) {
                Ok(Some(st)) => {
                    let mut l = sh.live.lock().unwrap();
                    match host_port(&st.base) {
                        Ok(up) => {
                            l.info = info_of(&next, &st.name, &st.label);
                            l.upstream = up;
                            l.status = "ready";
                            l.detail = String::new();
                            l.running = settings_of(&next);
                            backend = st.backend;
                            log::info!("server: restarted with {} ({} tokens of context)", l.info.label, l.info.context);
                        }
                        Err(e) => {
                            l.status = "failed";
                            l.detail = e;
                        }
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    log::error!("server: the restart failed: {e}");
                    let mut l = sh.live.lock().unwrap();
                    l.status = "failed";
                    l.detail = e;
                }
            }
            last_check = Instant::now();
            continue;
        }
        if last_check.elapsed() > Duration::from_secs(5) {
            last_check = Instant::now();
            if let Some(b) = backend.as_mut() {
                if let Err(e) = b.poll() {
                    // the model died: the server stays up, so a client can change the settings and restart it
                    log::error!("server: {e}");
                    let mut l = sh.live.lock().unwrap();
                    l.status = "failed";
                    l.detail = e;
                    backend = None;
                }
            }
        }
    }
    log::info!("server: stopping");
    drop(backend.take());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_is_rewritten_to_close() {
        let raw = b"POST /v1/chat/completions HTTP/1.1\r\nHost: x\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\nContent-Length: 4\r\n\r\nbody";
        let (h, rest) = read_head(&mut &raw[..]).unwrap();
        assert_eq!(rest, b"body");
        assert_eq!(h.first, "POST /v1/chat/completions HTTP/1.1");
        let out = String::from_utf8(h.close()).unwrap();
        assert!(out.contains("Host: x\r\n") && out.contains("Content-Length: 4\r\n"));
        assert!(!out.contains("keep-alive") && !out.contains("Keep-Alive"));
        assert!(out.ends_with("Connection: close\r\n\r\n"));
    }

    fn test_shared() -> Shared {
        let info = Info { program: "autumn-air".into(), protocol: 1, version: "x".into(), model: "m".into(), label: "m".into(), context: 1, kv: "fp8".into(), busy: false, you: false, gemma: false, muse: false, frames: 0 };
        let paths = Paths { root: std::env::temp_dir().join("autumn-air-server-test") };
        Shared {
            live: Mutex::new(Live { info, upstream: "127.0.0.1:1".parse().unwrap(), status: "ready", detail: String::new(), since: Instant::now(), running: ServerSettings::default() }),
            lease: Mutex::new(None),
            cfg: Mutex::new(Config::default()),
            paths,
            restart: AtomicBool::new(false),
        }
    }

    #[test]
    fn a_restarting_server_refuses_requests_and_says_why() {
        let sh = test_shared();
        assert!(sh.unavailable().is_none());
        {
            let mut l = sh.live.lock().unwrap();
            l.status = "restarting";
            l.detail = "loading the model".into();
        }
        assert!(sh.unavailable().unwrap().contains("restarting (loading the model)"));
        sh.live.lock().unwrap().status = "failed";
        sh.live.lock().unwrap().detail = "no such model".into();
        assert!(sh.unavailable().unwrap().contains("no such model"));
    }

    #[test]
    fn new_settings_are_refused_when_the_model_is_not_there() {
        let sh = test_shared();
        let new = ServerSettings { model: "/nonexistent/model.gguf".into(), context: 32768, kv: "fp8".into(), gpus: "0".into(), prefill: "auto".into(), draft: 0, layer_split: "auto".into(), ..Default::default() };
        assert!(sh.change(&new).unwrap_err().contains("not a readable GGUF"));
        assert!(sh.change(&ServerSettings { kv: "fp32".into(), ..new }).is_err());
    }

    #[test]
    fn one_pc_at_a_time() {
        let sh = test_shared();
        let (a, b): (IpAddr, IpAddr) = ("192.168.1.5".parse().unwrap(), "192.168.1.6".parse().unwrap());
        assert!(sh.touch(a));
        assert!(sh.touch(a));
        assert!(!sh.touch(b));
        assert!(sh.info_for(a).you && sh.info_for(a).busy);
        assert!(!sh.info_for(b).you && sh.info_for(b).busy);
        sh.release(b);
        assert!(!sh.touch(b));
        sh.release(a);
        assert!(sh.touch(b));
        assert!(!sh.touch(a));
    }
}
