//! The inference backend: strata-autumn-edition, started and stopped by Autumn Air, and its client.
//!
//! Autumn Air writes a run config for the chosen model (and the tokenizer pack Strata needs) into its
//! own config folder, starts `strata serve` on a local port and talks OpenAI chat to it. The backend
//! is the only one used; nothing here knows llama.cpp.
use crate::config::StrataCfg;
use crate::gguf::ModelInfo;
use crate::paths::Paths;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Install {
    pub root: PathBuf,
    pub bin: PathBuf,
    pub engine: PathBuf,
    pub vision: PathBuf,
    pub python: PathBuf,
}

fn first_existing(c: &[PathBuf]) -> Option<PathBuf> {
    c.iter().find(|p| p.exists()).cloned()
}

/// the folders that may hold strata-autumn-edition, best first: the setting, `STRATA_ROOT`, the copy Autumn Air
/// installs into its own folder, and the usual places
fn roots(cfg: &StrataCfg, paths: &Paths) -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut roots: Vec<PathBuf> = vec![];
    if let Some(r) = &cfg.root {
        roots.push(r.clone());
    }
    if let Some(r) = std::env::var_os("STRATA_ROOT") {
        roots.push(r.into());
    }
    roots.push(paths.root.join(crate::strata_setup::FOLDER));
    roots.extend([home.join("strata-autumn-edition"), home.join(".local/share/strata-autumn-edition"), home.join(".local/share/strata")]);
    roots
}

/// the strata-autumn-edition folder in use (built or not), if there is one
pub fn find_root(cfg: &StrataCfg, paths: &Paths) -> Option<PathBuf> {
    roots(cfg, paths).into_iter().find(|r| r.join("terminal/bin/strata").exists())
}

pub fn locate(cfg: &StrataCfg, paths: &Paths) -> Result<Install, String> {
    let home = dirs::home_dir().unwrap_or_default();
    let root = find_root(cfg, paths).ok_or_else(|| {
        "strata-autumn-edition is not installed. Open Settings and press Install (it downloads and builds it), or set the folder of a copy you have.".to_string()
    })?;
    let bin = root.join("terminal/bin/strata");
    let engine = cfg.engine.clone().filter(|p| p.exists()).or_else(|| first_existing(&[root.join("build/strata"), root.join("build/bin/strata"), root.join("bin/strata")]))
        .ok_or("the Strata engine is not built yet. Open Settings and press Install to build it, or build it by hand (see the README of strata-autumn-edition).")?;
    let vision = cfg.vision.clone().filter(|p| p.exists()).or_else(|| first_existing(&[root.join("build-vision/bin/strata-vision"), root.join("build/bin/strata-vision")]))
        .ok_or("the Strata video reader (strata-vision) is not built yet. Autumn Air feeds the model video, which needs it. Open Settings and press Install to build it.")?;
    let python = cfg.python.clone().filter(|p| p.exists()).or_else(|| {
        first_existing(&[root.join("terminal/.venv/bin/python"), home.join(".local/share/strata/terminal/current/python/bin/python3"), root.join("terminal/python/bin/python3"), PathBuf::from("/usr/bin/python3")])
    }).ok_or("no Python found for Strata's terminal: set [strata] python")?;
    Ok(Install { root, bin, engine, vision, python })
}

/// the tokenizer pack and the run config of `model`; returns the run config's path
pub fn prepare(cfg: &StrataCfg, ins: &Install, model: &ModelInfo, paths: &Paths) -> Result<(PathBuf, String), String> {
    let stem = model.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "model".into());
    let safe: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect();
    let pack_root = paths.strata().join("packs").join(&safe);
    let pack = pack_root.join("tokenizer");
    if !pack.join("vocab.json").exists() {
        std::fs::create_dir_all(&pack_root).map_err(|e| e.to_string())?;
        let tool = ins.root.join("terminal/tools/strata_tokenizer.py");
        let out = Command::new(&ins.python)
            .arg("-I").arg(&tool).arg("--gguf").arg(&model.path).arg("--out").arg(&pack_root)
            .env("STRATA_HOME", paths.strata().join("home"))
            .output()
            .map_err(|e| format!("could not run the tokenizer tool: {e}"))?;
        if !out.status.success() {
            return Err(format!("the tokenizer pack could not be made: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("")));
        }
    }
    let mmproj = model.mmproj.clone().ok_or("this model has no vision file (mmproj*.gguf) next to it: Autumn Air needs a model that reads video")?;
    let name = format!("autumn-air-{safe}").to_lowercase();
    let run = json!({
        "exe": ins.engine,
        "args": ["--native", model.path, "--max-context", cfg.context.to_string(), "--prefill", "auto", "--kv", cfg.kv, "--vision"],
        "cwd": ins.root,
        "tokenizer": pack,
        "model_name": name,
        "arch": model.arch,
        "gpu": cfg.gpu,
        "gpus_asked": true,
        "host": "127.0.0.1",
        "open_browser": false,
        "vision": {"exe": ins.vision, "mmproj": mmproj, "model": model.path, "gpu": true}
    });
    let dir = paths.strata().join("run");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("{safe}.json"));
    std::fs::write(&file, serde_json::to_string_pretty(&run).unwrap()).map_err(|e| e.to_string())?;
    Ok((file, name))
}

pub struct Backend {
    child: Child,
    pub base: String,
    pub model_name: String,
}

impl Backend {
    pub fn start(cfg: &StrataCfg, ins: &Install, run: &Path, model_name: &str, paths: &Paths) -> Result<Backend, String> {
        let log = std::fs::File::create(paths.logs().join("strata.log")).map_err(|e| e.to_string())?;
        let log2 = log.try_clone().map_err(|e| e.to_string())?;
        let mut cmd = Command::new(&ins.bin);
        cmd.args(["serve", "--profile"]).arg(run).args(["--port", &cfg.port.to_string(), "--host", "127.0.0.1"])
            .env("STRATA_PYTHON", &ins.python)
            .env("STRATA_HOME", paths.strata().join("home"))
            // the agent's cache: snapshots at named prompt positions, and few periodic ones
            .env("STRATA_Q36_ANCHORS", "4")
            .env("STRATA_Q36_CKPT_N", "2")
            .current_dir(&ins.root)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log2));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0); // own group: stopping it stops the engine and the vision reader too
        }
        let child = cmd.spawn().map_err(|e| format!("could not start {}: {e}", ins.bin.display()))?;
        Ok(Backend { child, base: format!("http://127.0.0.1:{}", cfg.port), model_name: model_name.to_string() })
    }

    /// Ok(true) ready, Ok(false) still loading, Err the backend ended
    pub fn poll(&mut self) -> Result<bool, String> {
        if let Ok(Some(st)) = self.child.try_wait() {
            return Err(format!("the Strata backend ended ({st}); see logs/strata.log"));
        }
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_millis(900))).http_status_as_error(false).build().into();
        Ok(agent.get(format!("{}/health", self.base)).call().map(|r| r.status().as_u16() == 200).unwrap_or(false))
    }

    pub fn stop(&mut self) {
        #[cfg(unix)]
        unsafe {
            let pid = self.child.id() as i32;
            libc::kill(-pid, libc::SIGTERM);
        }
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(8) {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone)]
pub struct Client {
    pub base: String,
    agent: ureq::Agent,
}

#[derive(Debug)]
pub enum ChatError {
    /// the server refused the request (status, message)
    Server(u16, String),
    Transport(String),
}

impl Client {
    pub fn new(base: &str) -> Client {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(180))).http_status_as_error(false).build().into();
        Client { base: base.to_string(), agent }
    }
    pub fn chat(&self, body: &Value) -> Result<Value, ChatError> {
        let text = serde_json::to_string(body).map_err(|e| ChatError::Transport(e.to_string()))?;
        let mut r = self.agent.post(format!("{}/v1/chat/completions", self.base)).header("content-type", "application/json").send(text.as_str()).map_err(|e| ChatError::Transport(e.to_string()))?;
        let status = r.status().as_u16();
        let body = r.body_mut().read_to_string().map_err(|e| ChatError::Transport(e.to_string()))?;
        if status != 200 {
            return Err(ChatError::Server(status, body.chars().take(400).collect()));
        }
        serde_json::from_str(&body).map_err(|e| ChatError::Transport(format!("not JSON: {e}")))
    }
}
