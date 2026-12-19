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
use crate::Opts;
use crate::launch::{self, Launch};
use air_core::config::Config;
use air_core::gguf::{self, ModelInfo};
use air_core::lan::{self, DEFAULT_PORT, Info, PROTOCOL, is_lan};
use air_core::paths::Paths;
use air_core::strata_setup::{Op, Setup, State};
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

pub struct Shared {
    info: Info,
    upstream: SocketAddr,
    /// the PC that is using the model, and when it last asked for something
    lease: Mutex<Option<(IpAddr, Instant)>>,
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
        Info { busy: holder.is_some(), you: holder == Some(plain(ip)), ..self.info.clone() }
    }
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
            if sh.touch(ip) {
                reply(&mut c, 200, "OK", &serde_json::to_value(sh.info_for(ip)).unwrap());
            } else {
                reply(&mut c, 423, "Locked", &serde_json::json!({"error": {"message": "another PC is using this server now"}}));
            }
        }
        ("POST", "/autumn/release") => {
            sh.release(ip);
            reply(&mut c, 200, "OK", &serde_json::json!({}));
        }
        (_, p) if p.starts_with("/autumn/") => reply(&mut c, 404, "Not Found", &serde_json::json!({"error": {"message": "unknown request"}})),
        _ => forward(c, head, rest, ip, &sh),
    }
}

/// Pass a request on to Strata and its answer back, whatever it is (a chat request with video
/// frames is a few megabytes; the answer may be streamed).
fn forward(mut c: TcpStream, head: Head, rest: Vec<u8>, ip: IpAddr, sh: &Shared) {
    if !sh.touch(ip) {
        return reply(&mut c, 423, "Locked", &serde_json::json!({"error": {"message": "another PC is using this server now", "type": "busy"}}));
    }
    let mut up = match TcpStream::connect_timeout(&sh.upstream, Duration::from_secs(5)) {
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

/// the model to share: the one in the settings, else the first usable one found
fn choose_model(cfg: &Config, paths: &Paths) -> Result<ModelInfo, String> {
    let mut dirs = cfg.model.dirs.clone();
    dirs.push(paths.models());
    if let Some(d) = cfg.model.path.as_ref().and_then(|p| p.parent()) {
        dirs.push(d.to_path_buf());
    }
    let found = gguf::scan(&dirs);
    let path = cfg.model.path.clone().filter(|p| p.exists()).or_else(|| found.iter().find(|m| m.usable()).map(|m| m.path.clone()));
    let path = path.ok_or("No model is chosen: start with --model FILE (a Qwen3.5 GGUF with its mmproj next to it), or choose one in the settings of the normal program (they are shared).")?;
    let info = found.iter().find(|m| m.path == path).cloned().or_else(|| gguf::probe(&path)).ok_or_else(|| format!("{} is not a readable GGUF model.", path.display()))?;
    if !info.usable() {
        return Err(format!("{} cannot be used: the agent needs a Qwen3.5 family model with a vision projector (mmproj file) next to it.", info.label()));
    }
    Ok(info)
}

fn host_port(base: &str) -> Result<SocketAddr, String> {
    let hp = base.trim_start_matches("http://").trim_end_matches('/');
    hp.to_socket_addrs().ok().and_then(|mut a| a.next()).ok_or_else(|| format!("cannot find the backend at {base}"))
}

/// Strata is installed and built, or it is made so now: downloaded into the Autumn Air folder (the default
/// config directory) and compiled, the same as Settings > Backend > Install, with the progress in the log.
fn ensure_strata(cfg: &Config, paths: &Paths, signalled: &AtomicBool) -> Result<(), String> {
    let setup = Setup::new(paths, &cfg.strata);
    if matches!(setup.snapshot().state, State::Installed | State::UpToDate | State::UpdateAvailable(_)) {
        return Ok(());
    }
    log::info!("server: strata-autumn-edition is not {} yet; installing it into {} (this takes a while: it compiles the engine for your graphics card)", if setup.snapshot().state == State::NotInstalled { "installed" } else { "built" }, paths.root.join(air_core::strata_setup::FOLDER).display());
    setup.start(Op::Install, &cfg.strata, false);
    let (mut step, mut shown) = (String::new(), -1i32);
    let mut last_line = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        if signalled.load(Ordering::Relaxed) {
            setup.shutdown();
            return Err("stopped while installing strata-autumn-edition".into());
        }
        let snap = setup.snapshot();
        match snap.state {
            State::Working(_) | State::Checking => {
                let pct = (snap.progress * 100.0) as i32 / 5 * 5;
                if snap.step != step || pct != shown || last_line.elapsed() > Duration::from_secs(60) {
                    log::info!("server: installing strata-autumn-edition, {} ({pct}%, {:.0} s): {}", snap.step, snap.secs, snap.detail);
                    (step, shown, last_line) = (snap.step, pct, Instant::now());
                }
            }
            State::Failed(_) => return Err(format!("could not install strata-autumn-edition: {}", snap.detail)),
            _ => {
                if snap.detail == "cancelled" {
                    return Err("the install of strata-autumn-edition was cancelled".into());
                }
                log::info!("server: strata-autumn-edition installed ({})", snap.version);
                return Ok(());
            }
        }
    }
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
    if let Some(g) = &opts.gpus {
        cfg.strata.gpu = g.clone();
    }
    let port = opts.port.unwrap_or(DEFAULT_PORT);
    let model = if opts.backend.is_some() { None } else { Some(choose_model(&cfg, &paths)?) };
    if let Some(m) = &model {
        cfg.strata.qwen4 = m.arch == air_core::gguf::QWEN4;
        cfg.strata.gemma = m.arch == air_core::gguf::GEMMA4;
        cfg.video.gemma = cfg.strata.gemma;
        if let Some(l) = &cfg.model.lora {
            gguf::check_lora(l, m)?;
        }
        cfg.strata.lora = cfg.model.lora.clone();
    }
    if opts.backend.is_none() {
        ensure_strata(&cfg, &paths, signalled)?;
    }
    let label = model.as_ref().map(|m| m.label()).unwrap_or_default();
    log::info!("server: starting {} (context {}, KV {})", if label.is_empty() { "the backend that is already running".into() } else { label.clone() }, cfg.strata.context, cfg.strata.kv);

    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = channel();
    let (c2, cfg2, paths2, ext) = (cancel.clone(), cfg.clone(), paths.clone(), opts.backend.clone());
    let launcher = std::thread::Builder::new().name("launcher".into()).spawn(move || launch::run(cfg2, paths2, model, ext, c2, vec![], tx)).map_err(|e| e.to_string())?;
    let (mut backend, base, name) = {
        let mut last = String::new();
        loop {
            if signalled.load(Ordering::Relaxed) {
                cancel.store(true, Ordering::Relaxed);
                let _ = launcher.join();
                return Ok(());
            }
            match rx.recv_timeout(Duration::from_millis(300)) {
                Ok(Launch::Progress(t)) => {
                    if t != last {
                        log::info!("server: {t}");
                        last = t;
                    }
                }
                Ok(Launch::Ready { backend, base, model, .. }) => {
                    let _ = launcher.join();
                    break (backend, base, model);
                }
                Ok(Launch::Failed(e)) => return Err(e),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err("the launcher stopped without an answer".into()),
            }
        }
    };

    let label = if label.is_empty() { name.clone() } else { label };
    let sh = Arc::new(Shared {
        info: Info { program: "autumn-air".into(), protocol: PROTOCOL, version: env!("CARGO_PKG_VERSION").into(), model: name, label, context: cfg.strata.context, kv: cfg.strata.kv.clone(), busy: false, you: false },
        upstream: host_port(&base)?,
        lease: Mutex::new(None),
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
    log::info!("server: model {} with {} tokens of context. Only local network addresses are answered; one PC at a time. Stop with Ctrl-C.", sh.info.label, sh.info.context);

    let mut last_check = Instant::now();
    while !signalled.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(250));
        if last_check.elapsed() > Duration::from_secs(5) {
            last_check = Instant::now();
            if let Some(b) = backend.as_mut() {
                if let Err(e) = b.poll() {
                    return Err(e);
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

    #[test]
    fn one_pc_at_a_time() {
        let sh = Shared { info: Info { program: "autumn-air".into(), protocol: 1, version: "x".into(), model: "m".into(), label: "m".into(), context: 1, kv: "fp8".into(), busy: false, you: false }, upstream: "127.0.0.1:1".parse().unwrap(), lease: Mutex::new(None) };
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
