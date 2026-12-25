//! Starting the inference backend (strata-autumn-edition, or autumn-engine in server mode) without blocking the overlay.
use air_core::autumn_engine;
use air_core::config::Config;
use air_core::gguf::ModelInfo;
#[cfg(feature = "desktop")]
use air_core::lan::{self, Info};
use air_core::paths::Paths;
use air_core::strata::{self, Backend};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub enum Launch {
    Progress(String),
    /// `context` and `server` are set when the backend is another PC's (the Connect button)
    Ready { backend: Option<Backend>, base: String, model: String, context: Option<u32>, server: Option<String>, gemma: Option<bool>, muse: bool, frames: u32 },
    Failed(String),
}

fn http_ok(url: &str) -> bool {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_millis(900))).http_status_as_error(false).build().into();
    agent.get(url).call().map(|r| r.status().as_u16() == 200).unwrap_or(false)
}

pub fn run(cfg: Config, paths: Paths, model: Option<ModelInfo>, external: Option<String>, cancel: Arc<AtomicBool>, prior: Vec<JoinHandle<()>>, tx: Sender<Launch>) {
    let send = |m: Launch| {
        let _ = tx.send(m);
    };
    if !prior.is_empty() {
        send(Launch::Progress("closing the last session".into()));
        for h in prior {
            let _ = h.join();
        }
    }
    if let Some(base) = external {
        // a backend that is already running (for tests)
        send(Launch::Progress("connecting to the backend".into()));
        let t0 = Instant::now();
        while !http_ok(&format!("{base}/health")) {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if t0.elapsed() > Duration::from_secs(30) {
                return send(Launch::Failed(format!("nothing answers at {base}")));
            }
            std::thread::sleep(Duration::from_millis(400));
        }
        let name = ureq::get(format!("{base}/v1/models")).call().ok().and_then(|mut r| r.body_mut().read_json::<serde_json::Value>().ok()).and_then(|v| v["data"][0]["id"].as_str().map(str::to_string)).unwrap_or_else(|| "model".into());
        return send(Launch::Ready { backend: None, base, model: name, context: None, server: None, gemma: None, muse: false, frames: 0 });
    }
    let Some(model) = model else { return send(Launch::Failed("no model is chosen".into())) };
    // how long the model may take to load, in minutes (autumn-engine reads a Qwen4 model of 40 GB whole)
    let (started, minutes, log) = if cfg.strata.autumn_engine {
        send(Launch::Progress("starting autumn-engine".into()));
        (autumn_engine::start(&cfg.strata, &model, &paths), 15, autumn_engine::LOG)
    } else {
        let ins = match strata::locate(&cfg.strata, &paths) {
            Ok(i) => i,
            Err(e) => return send(Launch::Failed(e)),
        };
        send(Launch::Progress("preparing the model for Strata".into()));
        let (run, name) = match strata::prepare(&cfg.strata, &ins, &model, &paths) {
            Ok(r) => r,
            Err(e) => return send(Launch::Failed(e)),
        };
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        send(Launch::Progress("starting strata-autumn-edition".into()));
        (Backend::start(&cfg.strata, &ins, &run, &name, &paths), 4, "strata.log")
    };
    let mut be = match started {
        Ok(b) => b,
        Err(e) => return send(Launch::Failed(e)),
    };
    let name = be.model_name.clone();
    let t0 = Instant::now();
    let label = model.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    loop {
        if cancel.load(Ordering::Relaxed) {
            be.stop();
            return;
        }
        match be.poll() {
            Ok(true) => break,
            Ok(false) => {}
            Err(e) => return send(Launch::Failed(e)),
        }
        if t0.elapsed() > Duration::from_secs(minutes * 60) {
            be.stop();
            return send(Launch::Failed(format!("the model needed more than {minutes} minutes to load; see logs/{log} in the Autumn Air folder")));
        }
        send(Launch::Progress(format!("loading {label} onto the GPU")));
        std::thread::sleep(Duration::from_millis(400));
    }
    let base = be.base.clone();
    send(Launch::Ready { backend: Some(be), base, model: name, context: None, server: None, gemma: None, muse: false, frames: 0 });
}

#[cfg(feature = "desktop")]
fn agent(secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(secs))).http_status_as_error(false).build().into()
}

#[cfg(feature = "desktop")]
/// Tell a server we are done with it (the Stop button, a closed program); it lets the next PC in.
pub fn release(server: &str) {
    let _ = agent(3).post(format!("http://{server}/autumn/release")).send_empty();
}

/// what to ask of a server's settings
#[cfg(feature = "desktop")]
pub enum ServerOp {
    Look,
    Save(air_core::lan::ServerSettings),
    Restart,
}

/// Ask a server about its settings, change them, or restart it: the operations run in order and the last answer comes back
/// (the server's view of itself, or the reason it refused).
#[cfg(feature = "desktop")]
pub fn server_call(server: &str, ops: Vec<ServerOp>) -> Result<air_core::lan::ServerView, String> {
    let a = agent(10);
    let mut last = Err("nothing to ask".to_string());
    for op in ops {
        let url = |p: &str| format!("http://{server}/autumn/{p}");
        let r = match &op {
            ServerOp::Look => a.get(url("settings")).call(),
            ServerOp::Save(sd) => a.post(url("settings")).header("Content-Type", "application/json").send(serde_json::to_string(sd).map_err(|e| e.to_string())?),
            ServerOp::Restart => a.post(url("restart")).send_empty(),
        };
        let mut r = r.map_err(|e| format!("Lost the server at {server}: {e}"))?;
        if r.status().as_u16() != 200 {
            let why = r.body_mut().read_json::<serde_json::Value>().ok().and_then(|v| v["error"]["message"].as_str().map(str::to_string)).unwrap_or_else(|| format!("the server answered {}", r.status().as_u16()));
            return Err(why);
        }
        last = r.body_mut().read_json::<air_core::lan::ServerView>().map_err(|e| format!("the server's answer is not understood: {e}"));
        if last.is_err() {
            break;
        }
    }
    last
}

#[cfg(feature = "desktop")]
/// Connect to another PC's Autumn Air server: find it, check it speaks our language, take the model.
/// The program then runs as always, with that server's Strata in place of its own.
pub fn remote(address: String, cancel: Arc<AtomicBool>, prior: Vec<JoinHandle<()>>, tx: Sender<Launch>) {
    let send = |m: Launch| {
        let _ = tx.send(m);
    };
    for h in prior {
        let _ = h.join();
    }
    send(Launch::Progress("reaching the server".into()));
    let addr = match lan::parse_server(&address) {
        Ok(a) => a,
        Err(e) => return send(Launch::Failed(e)),
    };
    let server = addr.to_string();
    let t0 = Instant::now();
    let info: Info = loop {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        match agent(4).get(format!("http://{server}/autumn/info")).call() {
            Ok(mut r) if r.status().as_u16() == 200 => match r.body_mut().read_json::<Info>() {
                Ok(i) if i.program == "autumn-air" => break i,
                _ => return send(Launch::Failed(format!("{server} answers, but it is not an Autumn Air server (start the other PC's program with --server)."))),
            },
            Ok(r) => return send(Launch::Failed(format!("{server} answers with an error ({}). It is not an Autumn Air server.", r.status().as_u16()))),
            Err(e) => {
                if t0.elapsed() > Duration::from_secs(6) {
                    return send(Launch::Failed(format!("Nothing answered at {server} ({e}). Is autumn-air --server running there, on the same network, and is its firewall open for port {}?", addr.port())));
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    };
    send(Launch::Progress("asking the server for its model".into()));
    if info.protocol != lan::PROTOCOL {
        return send(Launch::Failed(format!("The server speaks protocol {} and this program {}: update the older of the two.", info.protocol, lan::PROTOCOL)));
    }
    send(Launch::Progress("joining the server".into()));
    match agent(5).post(format!("http://{server}/autumn/connect")).send_empty() {
        Ok(r) if r.status().as_u16() == 200 => {}
        Ok(r) if r.status().as_u16() == 423 => return send(Launch::Failed(format!("The server at {server} is in use by another PC right now. Try again when that one is done."))),
        Ok(r) => return send(Launch::Failed(format!("The server refused to take us ({}).", r.status().as_u16()))),
        Err(e) => return send(Launch::Failed(format!("Lost the server at {server}: {e}"))),
    }
    if cancel.load(Ordering::Relaxed) {
        return release(&server);
    }
    send(Launch::Ready { backend: None, base: format!("http://{server}"), model: info.model, context: Some(info.context), server: Some(server), gemma: Some(info.gemma), muse: info.muse, frames: info.frames });
}

#[cfg(all(test, feature = "desktop"))]
mod tests {
    use super::*;

    /// against a real server: `AUTUMN_AIR_TEST_SERVER=192.168.1.20:18766 cargo test -p autumn-air server_call -- --ignored --nocapture`
    /// (it only looks: the settings are not changed)
    #[test]
    #[ignore]
    fn server_call_looks_at_a_server() {
        let addr = std::env::var("AUTUMN_AIR_TEST_SERVER").expect("AUTUMN_AIR_TEST_SERVER");
        let v = server_call(&addr, vec![ServerOp::Look]).unwrap();
        println!("{} model(s), {} adapter(s), {} card(s), status {}, running {:?}", v.models.len(), v.loras.len(), v.cards.len(), v.status, v.running.model);
        assert_eq!(v.status, "ready");
        assert!(!v.running.model.is_empty());
    }
}
