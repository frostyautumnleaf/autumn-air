//! Starting the inference backend (strata-autumn-edition) without blocking the overlay.
use air_core::config::Config;
use air_core::gguf::ModelInfo;
use air_core::paths::Paths;
use air_core::strata::{self, Backend};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub enum Launch {
    Progress(String),
    Ready { backend: Option<Backend>, base: String, model: String },
    Failed(String),
}

fn http_ok(url: &str) -> bool {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_millis(900))).http_status_as_error(false).build().into();
    agent.get(url).call().map(|r| r.status().as_u16() == 200).unwrap_or(false)
}

pub fn run(cfg: Config, paths: Paths, model: ModelInfo, external: Option<String>, cancel: Arc<AtomicBool>, prior: Vec<JoinHandle<()>>, tx: Sender<Launch>) {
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
        return send(Launch::Ready { backend: None, base, model: name });
    }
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
    let mut be = match Backend::start(&cfg.strata, &ins, &run, &name, &paths) {
        Ok(b) => b,
        Err(e) => return send(Launch::Failed(e)),
    };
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
        if t0.elapsed() > Duration::from_secs(240) {
            be.stop();
            return send(Launch::Failed("the model needed more than four minutes to load; see logs/strata.log in the Autumn Air folder".into()));
        }
        send(Launch::Progress(format!("loading {label} onto the GPU")));
        std::thread::sleep(Duration::from_millis(400));
    }
    let base = be.base.clone();
    send(Launch::Ready { backend: Some(be), base, model: name });
}
