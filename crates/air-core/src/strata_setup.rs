//! Installing and updating strata-autumn-edition (the inference backend) from inside the program.
//!
//! Settings has one button for it. Not installed: it downloads the source with git into the Autumn Air folder,
//! makes a Python environment for Strata's terminal, and compiles the engine and the video reader for the
//! graphics card with the CUDA toolkit. Installed: it asks GitHub whether there are newer commits and, when the
//! user presses Update, pulls them and compiles what changed.
//!
//! Everything runs in a thread of its own. The Settings screen reads a [`Snapshot`] every frame; the full output
//! of every command goes to `logs/strata-setup.log`.
//!
//! The same machinery installs autumn-engine for `autumn-air --server --autumnengine` ([`Setup::autumn_engine`]; what is
//! particular to that engine is in [`crate::autumn_engine`]).
use crate::autumn_engine;
use crate::config::StrataCfg;
use crate::paths::Paths;
use crate::strata;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const REPO: &str = "https://github.com/frostyautumnleaf/strata-autumn-edition.git";
/// the folder inside the Autumn Air folder that an install goes to
pub const FOLDER: &str = "strata-autumn-edition";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Install,
    Update,
    Check,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum State {
    #[default]
    NotInstalled,
    /// the folder is there, the engine or the video reader is not built
    NotBuilt,
    /// installed; GitHub has not been asked yet
    Installed,
    Checking,
    UpToDate,
    UpdateAvailable(u32),
    Working(Op),
    /// the last attempt failed (the reason is in `detail`); the same operation can be tried again
    Failed(Op),
}

/// what the Settings screen shows
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub state: State,
    pub root: Option<PathBuf>,
    /// `ecc1fdc, 2026-12-18`
    pub version: String,
    /// the last progress line while working, the reason when it failed
    pub detail: String,
    /// `2 of 4: the engine`
    pub step: String,
    /// 0..1 over the whole operation
    pub progress: f32,
    pub secs: f32,
}

/// which of the two inference backends an operation is about
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Strata,
    Autumn,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Engine::Strata => FOLDER,
            Engine::Autumn => autumn_engine::FOLDER,
        }
    }

    fn repo(self) -> &'static str {
        match self {
            Engine::Strata => REPO,
            Engine::Autumn => autumn_engine::REPO,
        }
    }

    /// the log of the installs, in the logs folder
    pub fn log(self) -> &'static str {
        match self {
            Engine::Strata => "strata-setup.log",
            Engine::Autumn => "autumn-engine-setup.log",
        }
    }

    /// the file that says "the compile of this folder did not finish"
    fn pending(self) -> &'static str {
        match self {
            Engine::Strata => "strata_build_pending",
            Engine::Autumn => "autumn_engine_build_pending",
        }
    }

    pub fn root(self, cfg: &StrataCfg, paths: &Paths) -> Option<PathBuf> {
        match self {
            Engine::Strata => strata::find_root(cfg, paths),
            Engine::Autumn => autumn_engine::find_root(paths),
        }
    }

    fn built(self, cfg: &StrataCfg, paths: &Paths, root: Option<&Path>) -> bool {
        match self {
            Engine::Strata => is_built(cfg, paths, root),
            Engine::Autumn => root.is_some_and(|r| !self.is_pending(paths, r) && autumn_engine::is_built(r)),
        }
    }

    /// The pending file is made before the compile and removed after it, so a cancelled or failed update does not look
    /// like a finished one.
    fn set_pending(self, paths: &Paths, root: &Path, on: bool) {
        let f = paths.state().join(self.pending());
        if on {
            let _ = std::fs::create_dir_all(paths.state());
            let _ = std::fs::write(&f, root.to_string_lossy().as_bytes());
        } else {
            let _ = std::fs::remove_file(&f);
        }
    }

    fn is_pending(self, paths: &Paths, root: &Path) -> bool {
        std::fs::read_to_string(paths.state().join(self.pending())).map(|t| Path::new(t.trim()) == root).unwrap_or(false)
    }
}

struct Inner {
    snap: Snapshot,
    started: Option<Instant>,
}

pub struct Setup {
    engine: Engine,
    paths: Paths,
    inner: Arc<Mutex<Inner>>,
    cancel: Arc<AtomicBool>,
}

impl Setup {
    /// the install of strata-autumn-edition
    pub fn new(paths: &Paths, cfg: &StrataCfg) -> Setup {
        Setup::of(Engine::Strata, paths, cfg)
    }

    /// the install of autumn-engine
    pub fn autumn_engine(paths: &Paths) -> Setup {
        Setup::of(Engine::Autumn, paths, &StrataCfg::default())
    }

    pub fn of(engine: Engine, paths: &Paths, cfg: &StrataCfg) -> Setup {
        let s = Setup { engine, paths: paths.clone(), inner: Arc::new(Mutex::new(Inner { snap: Snapshot::default(), started: None })), cancel: Arc::new(AtomicBool::new(false)) };
        s.refresh(cfg);
        s
    }

    pub fn snapshot(&self) -> Snapshot {
        let i = self.inner.lock().unwrap();
        let mut s = i.snap.clone();
        s.secs = i.started.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
        s
    }

    /// Look at the disk again (the folder or the settings changed). Does nothing while an operation runs.
    pub fn refresh(&self, cfg: &StrataCfg) {
        let mut i = self.inner.lock().unwrap();
        if matches!(i.snap.state, State::Working(_) | State::Checking) {
            return;
        }
        let root = self.engine.root(cfg, &self.paths);
        let built = self.engine.built(cfg, &self.paths, root.as_deref());
        let same_root = i.snap.root == root;
        i.snap.version = root.as_deref().map(version_of).unwrap_or_default();
        i.snap.root = root.clone();
        if matches!(i.snap.state, State::Failed(_)) {
            return;
        }
        i.snap.state = match (&root, built) {
            (None, _) => State::NotInstalled,
            (Some(_), false) => State::NotBuilt,
            (Some(_), true) if same_root && matches!(i.snap.state, State::UpToDate | State::UpdateAvailable(_)) => i.snap.state.clone(),
            (Some(_), true) => State::Installed,
        };
        i.snap.detail.clear();
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// The program is closing: stop what is running (the compilers are in their own process group and would
    /// otherwise go on) and wait for it for a moment.
    pub fn shutdown(&self) {
        self.cancel();
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(8) && matches!(self.inner.lock().unwrap().snap.state, State::Working(_) | State::Checking) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Start an operation in its own thread. `quiet`: a failed Check goes back to "installed" without an error (the
    /// check the program makes by itself when it starts, which must not complain when the PC is offline).
    pub fn start(&self, op: Op, cfg: &StrataCfg, quiet: bool) {
        if op == Op::Cancel {
            return self.cancel();
        }
        {
            let mut i = self.inner.lock().unwrap();
            if matches!(i.snap.state, State::Working(_) | State::Checking) {
                return;
            }
            if op == Op::Check && self.engine.root(cfg, &self.paths).is_none() {
                return;
            }
            i.snap.state = if op == Op::Check { State::Checking } else { State::Working(op) };
            i.snap.detail.clear();
            i.snap.step.clear();
            i.snap.progress = 0.0;
            i.started = Some(Instant::now());
        }
        self.cancel.store(false, Ordering::Relaxed);
        let (engine, paths, inner, cancel, cfg) = (self.engine, self.paths.clone(), self.inner.clone(), self.cancel.clone(), cfg.clone());
        let spawned = std::thread::Builder::new().name("strata-setup".into()).spawn(move || {
            let mut job = Job { engine, paths, cfg, inner: inner.clone(), cancel, log: None, weight_done: 0.0, scale: 1.0 };
            let result = match op {
                Op::Check => job.check(),
                Op::Install => job.install(),
                Op::Update => job.update(),
                Op::Cancel => Ok(State::Installed),
            };
            let mut i = inner.lock().unwrap();
            i.started = None;
            i.snap.progress = 0.0;
            i.snap.step.clear();
            match result {
                Ok(state) => {
                    let root = job.root();
                    i.snap.version = root.as_deref().map(version_of).unwrap_or_default();
                    i.snap.root = root;
                    i.snap.state = state;
                    i.snap.detail.clear();
                }
                Err(e) => {
                    let quiet_check = quiet && op == Op::Check;
                    let cancelled = e == CANCELLED;
                    // what is on the disk now decides the plain state; the error is kept for the screen
                    let root = job.root();
                    let built = engine.built(&job.cfg, &job.paths, root.as_deref());
                    i.snap.root = root.clone();
                    i.snap.version = root.as_deref().map(version_of).unwrap_or_default();
                    if cancelled || quiet_check {
                        i.snap.state = match (&root, built) {
                            (None, _) => State::NotInstalled,
                            (Some(_), false) => State::NotBuilt,
                            _ => State::Installed,
                        };
                        i.snap.detail = if cancelled { "cancelled".into() } else { String::new() };
                    } else {
                        i.snap.state = State::Failed(op);
                        i.snap.detail = e;
                    }
                }
            }
        });
        if spawned.is_err() {
            let mut i = self.inner.lock().unwrap();
            i.snap.state = State::Failed(op);
            i.snap.detail = "could not start a thread".into();
        }
    }
}

const CANCELLED: &str = "cancelled";

pub(crate) struct Job {
    engine: Engine,
    paths: Paths,
    cfg: StrataCfg,
    inner: Arc<Mutex<Inner>>,
    cancel: Arc<AtomicBool>,
    log: Option<std::fs::File>,
    /// the share of the whole operation that finished steps account for
    weight_done: f32,
    /// makes the shares add up to 1 when the first step (the download) is not part of the operation
    scale: f32,
}

/// the steps of an install and what share of the time each takes (the compiles dominate)
const WEIGHTS: [(&str, f32); 4] = [("downloading the source", 0.06), ("Python packages", 0.09), ("compiling the engine", 0.60), ("compiling the video reader", 0.25)];

impl Job {
    fn say(&self, detail: &str) {
        self.inner.lock().unwrap().snap.detail = detail.to_string();
    }

    pub(crate) fn step(&mut self, n: usize, of: usize, name: &str) {
        let mut i = self.inner.lock().unwrap();
        i.snap.step = format!("{n} of {of}: {name}");
        i.snap.progress = (self.weight_done * self.scale).min(1.0);
    }

    fn progress(&self, share: f32, within: f32) {
        self.inner.lock().unwrap().snap.progress = ((self.weight_done + share * within.clamp(0.0, 1.0)) * self.scale).min(1.0);
    }

    fn open_log(&mut self) {
        if self.log.is_none() {
            let _ = std::fs::create_dir_all(self.paths.logs());
            self.log = std::fs::OpenOptions::new().create(true).append(true).open(self.paths.logs().join(self.engine.log())).ok();
        }
    }

    fn note(&mut self, line: &str) {
        self.open_log();
        if let Some(f) = self.log.as_mut() {
            let _ = writeln!(f, "{line}");
        }
    }

    fn check_cancel(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) { Err(CANCELLED.into()) } else { Ok(()) }
    }

    /// Run a command to the end, keeping the log, showing its last line, and stopping it (and everything it started)
    /// when the user cancels. `share` is how much of the whole operation this command is, for the progress bar: lines
    /// such as `[12/229] ...` of ninja move it. On failure the error is the line that looks most like the reason.
    pub(crate) fn run(&mut self, what: &str, mut cmd: Command, share: f32) -> Result<(), String> {
        self.check_cancel()?;
        self.note(&format!("\n=== {what}\n$ {cmd:?}"));
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0); // its own group: cancelling stops the compilers it started too
            unsafe {
                cmd.pre_exec(|| {
                    libc::nice(10); // a compile must not make the desktop sluggish
                    Ok(())
                });
            }
        }
        let mut child = cmd.spawn().map_err(|e| format!("could not run {}: {e}", cmd.get_program().to_string_lossy()))?;
        let (tx, rx) = channel::<String>();
        let readers: Vec<_> = [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)]
            .into_iter()
            .flatten()
            .map(|s| {
                let tx = tx.clone();
                std::thread::spawn(move || split_lines(s, tx))
            })
            .collect();
        drop(tx);
        let mut reason: Option<String> = None;
        let mut last = String::new();
        let status = loop {
            match rx.recv_timeout(Duration::from_millis(120)) {
                Ok(line) => self.on_line(&line, share, &mut reason, &mut last),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break child.wait().map_err(|e| e.to_string())?,
            }
            if self.cancel.load(Ordering::Relaxed) {
                kill_group(&mut child);
                for r in readers {
                    let _ = r.join();
                }
                return Err(CANCELLED.into());
            }
        };
        for r in readers {
            let _ = r.join();
        }
        for line in rx.try_iter() {
            self.on_line(&line, share, &mut reason, &mut last);
        }
        if status.success() {
            return Ok(());
        }
        let why = reason.unwrap_or(last);
        Err(format!("{what} failed: {}. The whole output is in logs/{}.", why.trim(), self.engine.log()))
    }

    fn on_line(&mut self, line: &str, share: f32, reason: &mut Option<String>, last: &mut String) {
        let t = line.trim();
        if t.is_empty() {
            return;
        }
        self.note(t);
        if let Some((a, b)) = ninja_progress(t) {
            self.progress(share, a as f32 / b.max(1) as f32);
        } else if let Some(p) = git_percent(t) {
            self.progress(share, p / 100.0);
        }
        if looks_like_the_reason(t) {
            *reason = Some(t.chars().take(220).collect());
        }
        *last = t.chars().take(220).collect();
        self.say(&t.chars().take(160).collect::<String>());
    }

    pub(crate) fn finish_step(&mut self, weight: f32) {
        self.weight_done += weight;
        self.inner.lock().unwrap().snap.progress = (self.weight_done * self.scale).min(1.0);
    }

    // ---- the operations ----

    fn root(&self) -> Option<PathBuf> {
        self.engine.root(&self.cfg, &self.paths)
    }

    fn not_installed(&self) -> String {
        format!("{} is not installed", self.engine.name())
    }

    fn check(&mut self) -> Result<State, String> {
        let root = self.root().ok_or_else(|| self.not_installed())?;
        self.say("asking GitHub for new changes");
        let g = self.git_state(&root)?;
        self.inner.lock().unwrap().snap.version = version_of(&root);
        if g.behind == 0 {
            Ok(State::UpToDate)
        } else if g.ahead > 0 {
            Err(format!("there are {} new changes on GitHub, but this copy has {} changes of its own, so it cannot be updated automatically", g.behind, g.ahead))
        } else {
            Ok(State::UpdateAvailable(g.behind))
        }
    }

    fn install(&mut self) -> Result<State, String> {
        if !cfg!(target_os = "linux") {
            return Err(match self.engine {
                Engine::Strata => "installing strata-autumn-edition from here works on Linux (it needs the CUDA toolkit). On other systems follow docs/SOURCE_INSTALL.md in strata-autumn-edition, then set its folder here.",
                Engine::Autumn => "autumn-engine runs on Linux only (it needs the CUDA toolkit)",
            }.into());
        }
        let tools = Tools::find(self.engine)?;
        let root = match self.root() {
            Some(r) => r,
            None => self.clone_repo()?,
        };
        self.build(&root, &tools, 1)?;
        Ok(State::Installed)
    }

    fn update(&mut self) -> Result<State, String> {
        let root = self.root().ok_or_else(|| self.not_installed())?;
        let tools = Tools::find(self.engine)?;
        self.say("asking GitHub for new changes");
        let g = self.git_state(&root)?;
        if g.dirty {
            return Err("this copy has changes of its own that are not saved in git, so it will not be updated; save or discard them first".into());
        }
        if g.behind > 0 {
            if g.ahead > 0 {
                return Err(format!("there are {} new changes on GitHub, but this copy has {} changes of its own, so it cannot be updated automatically", g.behind, g.ahead));
            }
            self.say("applying the new changes");
            let mut c = Command::new("git");
            c.arg("-C").arg(&root).args(["merge", "--ff-only", "FETCH_HEAD"]);
            self.run("applying the new changes", c, 0.0)?;
        }
        self.weight_done = 0.0;
        self.scale = 1.0 / (1.0 - WEIGHTS[0].1);
        self.build(&root, &tools, 0)?;
        Ok(State::UpToDate)
    }

    fn clone_repo(&mut self) -> Result<PathBuf, String> {
        let name = self.engine.name();
        self.step(1, if self.engine == Engine::Strata { 4 } else { 2 }, WEIGHTS[0].0);
        let root = self.paths.root.join(name);
        let part = self.paths.root.join(format!("{name}.part"));
        let _ = std::fs::remove_dir_all(&part);
        std::fs::create_dir_all(&self.paths.root).map_err(|e| e.to_string())?;
        if root.exists() {
            // a folder with that name that is something else: do not touch it
            return Err(format!("{} exists but is not a {name} folder; move it away and try again", root.display()));
        }
        let mut c = Command::new("git");
        c.args(["clone", "--progress", self.engine.repo()]).arg(&part);
        let r = self.run(&format!("downloading {name}"), c, WEIGHTS[0].1);
        if r.is_err() {
            let _ = std::fs::remove_dir_all(&part);
        }
        r?;
        std::fs::rename(&part, &root).map_err(|e| format!("could not move the download into place: {e}"))?;
        self.finish_step(WEIGHTS[0].1);
        Ok(root)
    }

    fn build(&mut self, root: &Path, tools: &Tools, skipped: usize) -> Result<(), String> {
        self.engine.set_pending(&self.paths, root, true);
        match self.engine {
            Engine::Strata => self.build_strata(root, tools, skipped)?,
            Engine::Autumn => {
                if skipped > 0 {
                    self.weight_done = WEIGHTS[0].1;
                }
                self.step(skipped + 1, 1 + skipped.min(1), "compiling the engine");
                autumn_engine::build(self, root, &tools.nvcc)?;
                self.finish_step(1.0 - WEIGHTS[0].1);
            }
        }
        self.engine.set_pending(&self.paths, root, false);
        self.inner.lock().unwrap().snap.version = version_of(root);
        Ok(())
    }

    /// Python packages, then the engine, then the video reader. Every step skips what is already done, so this is
    /// also what an update runs.
    fn build_strata(&mut self, root: &Path, tools: &Tools, skipped: usize) -> Result<(), String> {
        let term = root.join("terminal");
        let venv = term.join(".venv");
        let vpy = venv.join("bin/python");
        let of = 3 + skipped.min(1);
        if skipped > 0 {
            self.weight_done = WEIGHTS[0].1;
        }
        // 2. the Python environment
        self.step(skipped + 1, of, WEIGHTS[1].0);
        if !pip_works(&vpy) {
            let _ = std::fs::remove_dir_all(&venv);
            let mut c = Command::new(&tools.python);
            c.arg("-m").arg("venv").arg(&venv);
            self.run("making the Python environment", c, WEIGHTS[1].1)?;
        }
        let mut c = Command::new(&vpy);
        c.args(["-m", "pip", "install", "--disable-pip-version-check", "-r"]).arg(term.join("requirements.txt")).arg("-r").arg(term.join("requirements-build.txt"));
        self.run("installing the Python packages", c, WEIGHTS[1].1)?;
        self.finish_step(WEIGHTS[1].1);

        let env_path = {
            let mut p = vec![venv.join("bin"), tools.nvcc.parent().map(Path::to_path_buf).unwrap_or_default()];
            p.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
            std::env::join_paths(p).map_err(|e| e.to_string())?
        };
        let jobs = (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) / 2).clamp(2, 16).to_string();
        let arch = cuda_arch();
        let cmake = venv.join("bin/cmake");

        // 3. the engine
        self.step(skipped + 2, of, WEIGHTS[2].0);
        let eng = root.join("build");
        if !eng.join("CMakeCache.txt").exists() {
            let mut c = Command::new(&cmake);
            c.arg("-S").arg(root.join("engine")).arg("-B").arg(&eng).args(["-G", "Ninja", "-DCMAKE_BUILD_TYPE=Release", "-DSTRATA_ENABLE_CUDA=ON", "-DSTRATA_NATIVE_EXPERTS=ON", "-DSTRATA_BUILD_TESTS=OFF"])
                .arg(format!("-DCMAKE_CUDA_ARCHITECTURES={arch}"));
            self.cmake_env(&mut c, &env_path, &tools.nvcc);
            self.run("setting up the engine build", c, 0.0)?;
        }
        let mut c = Command::new(&cmake);
        c.arg("--build").arg(&eng).args(["--target", "strata", "-j", &jobs]);
        self.cmake_env(&mut c, &env_path, &tools.nvcc);
        // Qwen4 has an engine of its own: the same sources compiled for its shape, in a second folder
        let share = if self.cfg.qwen4 { WEIGHTS[2].1 / 2.0 } else { WEIGHTS[2].1 };
        self.run("compiling the engine", c, share)?;
        if !eng.join("strata").exists() {
            return Err("the engine build finished but build/strata is not there; see logs/strata-setup.log".into());
        }
        if self.cfg.qwen4 {
            self.say("compiling the engine for Qwen4");
            let q4 = root.join("build-q4lite");
            if !q4.join("CMakeCache.txt").exists() {
                let mut c = Command::new(&cmake);
                c.arg("-S").arg(root.join("engine")).arg("-B").arg(&q4).args(["-G", "Ninja", "-DCMAKE_BUILD_TYPE=Release", "-DSTRATA_ENABLE_CUDA=ON", "-DSTRATA_NATIVE_EXPERTS=ON", "-DSTRATA_BUILD_TESTS=OFF", "-DSTRATA_GEOMETRY=q4_lite"])
                    .arg(format!("-DCMAKE_CUDA_ARCHITECTURES={arch}"));
                self.cmake_env(&mut c, &env_path, &tools.nvcc);
                self.run("setting up the Qwen4 engine build", c, 0.0)?;
            }
            let mut c = Command::new(&cmake);
            c.arg("--build").arg(&q4).args(["--target", "strata", "-j", &jobs]);
            self.cmake_env(&mut c, &env_path, &tools.nvcc);
            self.run("compiling the Qwen4 engine", c, share)?;
            if !q4.join("strata").exists() {
                return Err("the Qwen4 engine build finished but build-q4lite/strata is not there; see logs/strata-setup.log".into());
            }
        }
        // The Gemma 4 / Muse-Glimmer engine (strata-gemma, engine/src/gemma): a standalone, small build. It is not needed for the
        // agent, so a failure is written to the log and the install goes on.
        if root.join("engine/src/gemma/CMakeLists.txt").exists() {
            self.say("compiling the Gemma engine");
            let gm = root.join("build-gemma");
            let mut ok = true;
            if !gm.join("CMakeCache.txt").exists() {
                let mut c = Command::new(&cmake);
                c.arg("-S").arg(root.join("engine/src/gemma")).arg("-B").arg(&gm).args(["-G", "Ninja", "-DCMAKE_BUILD_TYPE=Release"]).arg(format!("-DGEMMA_CUDA_ARCH={arch}"));
                self.cmake_env(&mut c, &env_path, &tools.nvcc);
                if let Err(e) = self.run("setting up the Gemma engine build", c, 0.0) {
                    if e == CANCELLED {
                        return Err(e);
                    }
                    self.note(&format!("the Gemma engine could not be set up ({e}); Gemma 4 / Muse-Glimmer models will not run until it is"));
                    ok = false;
                }
            }
            if ok {
                let mut c = Command::new(&cmake);
                c.arg("--build").arg(&gm).args(["--target", "strata-gemma", "-j", &jobs]);
                self.cmake_env(&mut c, &env_path, &tools.nvcc);
                if let Err(e) = self.run("compiling the Gemma engine", c, 0.0) {
                    if e == CANCELLED {
                        return Err(e);
                    }
                    self.note(&format!("the Gemma engine did not build ({e}); Gemma 4 / Muse-Glimmer models will not run until it does"));
                }
            }
        }
        self.finish_step(WEIGHTS[2].1);

        // 4. the video reader
        self.step(skipped + 3, of, WEIGHTS[3].0);
        let vis = root.join("build-vision");
        // always configured with the card on: a reader of an earlier build that was set up without it is made again as the GPU one
        if !vision_on_gpu(root) {
            let mut c = Command::new(&cmake);
            c.arg("-S").arg(term.join("tools/vision")).arg("-B").arg(&vis).args(["-G", "Ninja", "-DCMAKE_BUILD_TYPE=Release", "-DSTRATA_PORTABLE=OFF", "-DSTRATA_VISION_CUDA=ON"]).arg(format!("-DCMAKE_CUDA_ARCHITECTURES={arch}"));
            self.cmake_env(&mut c, &env_path, &tools.nvcc);
            self.run("setting up the video reader build", c, 0.0)?;
        }
        let mut c = Command::new(&cmake);
        c.arg("--build").arg(&vis).args(["--target", "strata-vision", "-j", &jobs]);
        self.cmake_env(&mut c, &env_path, &tools.nvcc);
        self.run("compiling the video reader", c, WEIGHTS[3].1)?;
        if !vis.join("bin/strata-vision").exists() {
            return Err("the video reader build finished but build-vision/bin/strata-vision is not there; see logs/strata-setup.log".into());
        }
        if !vision_on_gpu(root) {
            return Err("the video reader was built without CUDA (it would read the pictures on the processor); see logs/strata-setup.log".into());
        }
        self.finish_step(WEIGHTS[3].1);
        Ok(())
    }

    fn cmake_env(&self, c: &mut Command, path: &std::ffi::OsStr, nvcc: &Path) {
        c.env("PATH", path).env("CUDACXX", nvcc);
    }

    /// Ask GitHub (git fetch) how this copy compares with its branch there.
    fn git_state(&mut self, root: &Path) -> Result<GitState, String> {
        if !root.join(".git").exists() {
            return Err("this folder was not downloaded with git, so it cannot be updated from here".into());
        }
        let branch = git_out(root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
        if branch == "HEAD" {
            return Err("this copy is not on a branch, so it cannot be updated from here".into());
        }
        let mut c = Command::new("git");
        c.arg("-C").arg(root).args(["-c", "http.lowSpeedLimit=1000", "-c", "http.lowSpeedTime=20", "fetch", "--quiet", "origin", &branch]);
        self.run("asking GitHub", c, 0.0).map_err(|e| {
            if e.contains("resolve host") || e.contains("unable to access") || e.contains("Could not") {
                "could not reach GitHub: is the PC online?".to_string()
            } else {
                e
            }
        })?;
        let count = |range: &str| -> Result<u32, String> { git_out(root, &["rev-list", "--count", range])?.parse::<u32>().map_err(|e| e.to_string()) };
        Ok(GitState { behind: count("HEAD..FETCH_HEAD")?, ahead: count("FETCH_HEAD..HEAD")?, dirty: !git_out(root, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() })
    }
}

struct GitState {
    behind: u32,
    ahead: u32,
    dirty: bool,
}

fn git_out(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git").arg("-C").arg(root).args(args).env("LC_ALL", "C").output().map_err(|e| format!("could not run git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git {} failed: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("").trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// built = the engine and the video reader exist and no compile was left half done
fn is_built(cfg: &StrataCfg, paths: &Paths, root: Option<&Path>) -> bool {
    root.is_some_and(|r| !Engine::Strata.is_pending(paths, r) && vision_on_gpu(r)) && strata::locate(cfg, paths).is_ok_and(|i| (!cfg.qwen4 || i.engine_q4.is_some()) && (!cfg.gemma || i.engine_gemma.is_some()))
}

/// Whether `build-vision` is the GPU reader: configured with `STRATA_VISION_CUDA=ON` and linked to the CUDA runtime.
fn vision_on_gpu(root: &Path) -> bool {
    let cache = std::fs::read_to_string(root.join("build-vision/CMakeCache.txt")).unwrap_or_default();
    if !cache.lines().any(|l| l.trim() == "STRATA_VISION_CUDA:BOOL=ON") {
        return false;
    }
    // the program itself: on Linux it names libcudart among its libraries (static CUDA builds and other systems keep to the cache)
    #[cfg(target_os = "linux")]
    if let Ok(out) = Command::new("ldd").arg(root.join("build-vision/bin/strata-vision")).output() {
        let said = String::from_utf8_lossy(&out.stdout);
        if out.status.success() && !said.contains("libcudart") && !said.contains("libcublas") {
            return false;
        }
    }
    true
}

/// `ecc1fdc, 2026-12-18` for a git checkout, empty for anything else
pub fn version_of(root: &Path) -> String {
    git_out(root, &["log", "-1", "--format=%h, %cs"]).unwrap_or_default()
}

fn pip_works(python: &Path) -> bool {
    python.exists() && Command::new(python).args(["-m", "pip", "--version"]).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}

/// the programs an install needs that the system has to provide (cmake and ninja come from pip)
struct Tools {
    /// (Strata's; autumn-engine needs none)
    python: PathBuf,
    nvcc: PathBuf,
}

impl Tools {
    fn find(engine: Engine) -> Result<Tools, String> {
        let mut missing: Vec<&str> = vec![];
        if which("git").is_none() {
            missing.push("git");
        }
        let nvcc = find_nvcc();
        if nvcc.is_none() {
            missing.push("the CUDA toolkit (nvcc)");
        }
        if ["c++", "g++", "clang++"].iter().all(|c| which(c).is_none()) {
            missing.push("a C++ compiler (g++)");
        }
        if engine == Engine::Autumn {
            autumn_engine::missing(&mut missing);
            if !missing.is_empty() {
                return Err(format!("install {} and try again", missing.join(", ")));
            }
            return Ok(Tools { python: PathBuf::new(), nvcc: nvcc.unwrap() });
        }
        let python = ["python3", "python3.14", "python3.13", "python3.12", "python3.11", "python3.10", "python"].iter().filter_map(|n| which(n)).find(|p| python_ok(p));
        if python.is_none() {
            missing.push("Python 3.10 or newer with venv (Debian and Ubuntu: python3-venv)");
        }
        if !missing.is_empty() {
            return Err(format!("install {} and press the button again", missing.join(", ")));
        }
        Ok(Tools { python: python.unwrap(), nvcc: nvcc.unwrap() })
    }
}

fn python_ok(p: &Path) -> bool {
    Command::new(p).args(["-c", "import sys, venv, ensurepip; sys.exit(0 if sys.version_info >= (3, 10) else 1)"]).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false)
}

pub(crate) fn which(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

fn find_nvcc() -> Option<PathBuf> {
    let mut c: Vec<PathBuf> = vec![];
    c.extend(which("nvcc"));
    for v in ["CUDA_HOME", "CUDA_PATH", "CUDA_ROOT"] {
        if let Some(h) = std::env::var_os(v) {
            c.push(PathBuf::from(h).join("bin/nvcc"));
        }
    }
    c.extend(["/usr/local/cuda/bin/nvcc", "/opt/cuda/bin/nvcc"].iter().map(PathBuf::from));
    c.into_iter().find(|p| p.is_file())
}

/// the compute capabilities of the graphics cards in this PC as CMake wants them (`120`, or `86;89`)
fn cuda_arch() -> String {
    let out = Command::new("nvidia-smi").args(["--query-gpu=compute_cap", "--format=csv,noheader"]).output().ok().filter(|o| o.status.success());
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    parse_arch(&text).unwrap_or_else(|| "all-major".into())
}

pub fn parse_arch(text: &str) -> Option<String> {
    let mut v: Vec<String> = vec![];
    for l in text.lines() {
        let n: String = l.trim().chars().filter(|c| c.is_ascii_digit()).collect();
        if !n.is_empty() && l.trim().chars().all(|c| c.is_ascii_digit() || c == '.') && !v.contains(&n) {
            v.push(n);
        }
    }
    (!v.is_empty()).then(|| v.join(";"))
}

/// `[12/229] Building ...` as ninja prints it
pub fn ninja_progress(line: &str) -> Option<(u32, u32)> {
    let rest = line.strip_prefix('[')?;
    let (nums, _) = rest.split_once(']')?;
    let (a, b) = nums.split_once('/')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// a line of compiler, linker, cmake, make, pip or git output that says what went wrong
pub fn looks_like_the_reason(line: &str) -> bool {
    let low = line.to_lowercase();
    !low.starts_with("ninja: build stopped")
        && (low.contains("error:") || low.contains("error #") || low.contains("cmake error") || low.starts_with("error ") || low.starts_with("fatal:") || low.contains("no space left") || low.contains("undefined reference") || low.contains("permission denied"))
}

/// `Receiving objects:  45% (258/574)` as git prints it while it downloads
pub fn git_percent(line: &str) -> Option<f32> {
    let rest = line.strip_prefix("Receiving objects:")?;
    let (p, _) = rest.split_once('%')?;
    p.trim().parse().ok()
}

/// read lines, where a carriage return also ends one (git and pip redraw one line that way)
fn split_lines(mut r: Box<dyn Read + Send>, tx: std::sync::mpsc::Sender<String>) {
    let mut buf = [0u8; 4096];
    let mut line: Vec<u8> = vec![];
    while let Ok(n) = r.read(&mut buf) {
        if n == 0 {
            break;
        }
        for &b in &buf[..n] {
            if b == b'\n' || b == b'\r' {
                if !line.is_empty() && tx.send(String::from_utf8_lossy(&line).to_string()).is_err() {
                    return;
                }
                line.clear();
            } else {
                line.push(b);
            }
        }
    }
    if !line.is_empty() {
        let _ = tx.send(String::from_utf8_lossy(&line).to_string());
    }
}

fn kill_group(child: &mut Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGTERM);
    }
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(4) {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ninja_lines() {
        assert_eq!(ninja_progress("[12/229] Building CXX object x.o"), Some((12, 229)));
        assert_eq!(ninja_progress("[ 5/40] Linking"), Some((5, 40)));
        assert_eq!(ninja_progress("-- Configuring done"), None);
        assert_eq!(ninja_progress("[notes]"), None);
    }

    #[test]
    fn failure_reasons() {
        assert!(looks_like_the_reason("/x/q36.cu(10): error: identifier \"foo\" is undefined"));
        assert!(looks_like_the_reason("CMake Error at CMakeLists.txt:12 (find_package):"));
        assert!(looks_like_the_reason("ERROR: Could not find a version that satisfies the requirement x"));
        assert!(looks_like_the_reason("fatal: unable to access 'https://github.com/': Could not resolve host"));
        assert!(!looks_like_the_reason("    cudaError_t e = cudaGetLastError();"));
        assert!(!looks_like_the_reason("ninja: build stopped: subcommand failed."));
        assert!(!looks_like_the_reason("[12/155] Building CXX object error_handling.cpp.o"));
    }

    #[test]
    fn architectures() {
        assert_eq!(parse_arch("12.0\n"), Some("120".into()));
        assert_eq!(parse_arch("8.6\n8.9\n8.6\n"), Some("86;89".into()));
        assert_eq!(parse_arch("NVIDIA-SMI has failed"), None);
        assert_eq!(parse_arch(""), None);
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    /// a "GitHub" on disk: a clone that is behind by one commit is told so, and one with a change of its own is not updated
    #[test]
    fn behind_and_ahead() {
        if which("git").is_none() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("air-setup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let origin = tmp.join("origin");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        std::fs::write(origin.join("a"), "1").unwrap();
        git(&origin, &["add", "a"]);
        git(&origin, &["commit", "-q", "-m", "one"]);
        let copy = tmp.join("copy");
        assert!(Command::new("git").args(["clone", "-q"]).arg(&origin).arg(&copy).status().unwrap().success());
        let paths = Paths::at(tmp.join("home"));
        let mut job = Job { engine: Engine::Strata, paths, cfg: StrataCfg::default(), inner: Arc::new(Mutex::new(Inner { snap: Snapshot::default(), started: None })), cancel: Arc::new(AtomicBool::new(false)), log: None, weight_done: 0.0, scale: 1.0 };
        let g = job.git_state(&copy).unwrap();
        assert_eq!((g.behind, g.ahead, g.dirty), (0, 0, false));
        std::fs::write(origin.join("a"), "2").unwrap();
        git(&origin, &["commit", "-q", "-am", "two"]);
        let g = job.git_state(&copy).unwrap();
        assert_eq!((g.behind, g.ahead, g.dirty), (1, 0, false));
        assert!(!version_of(&copy).is_empty());
        // a change of its own that is committed
        std::fs::write(copy.join("b"), "x").unwrap();
        git(&copy, &["add", "b"]);
        git(&copy, &["commit", "-q", "-m", "mine"]);
        let g = job.git_state(&copy).unwrap();
        assert_eq!((g.behind, g.ahead), (1, 1));
        // one that is not saved
        std::fs::write(copy.join("a"), "edited").unwrap();
        assert!(job.git_state(&copy).unwrap().dirty);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_command_can_be_cancelled() {
        let paths = Paths::at(std::env::temp_dir().join(format!("air-setup-cancel-{}", std::process::id())));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut job = Job { engine: Engine::Strata, paths: paths.clone(), cfg: StrataCfg::default(), inner: Arc::new(Mutex::new(Inner { snap: Snapshot::default(), started: None })), cancel: cancel.clone(), log: None, weight_done: 0.0, scale: 1.0 };
        let t = std::thread::spawn({
            let cancel = cancel.clone();
            move || {
                std::thread::sleep(Duration::from_millis(300));
                cancel.store(true, Ordering::Relaxed);
            }
        });
        let mut c = Command::new("sh");
        c.args(["-c", "sleep 30; echo done"]);
        let t0 = Instant::now();
        let r = job.run("sleeping", c, 0.0);
        t.join().unwrap();
        assert_eq!(r, Err(CANCELLED.to_string()));
        assert!(t0.elapsed() < Duration::from_secs(10));
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn a_failing_command_reports_the_reason() {
        let paths = Paths::at(std::env::temp_dir().join(format!("air-setup-fail-{}", std::process::id())));
        let mut job = Job { engine: Engine::Strata, paths: paths.clone(), cfg: StrataCfg::default(), inner: Arc::new(Mutex::new(Inner { snap: Snapshot::default(), started: None })), cancel: Arc::new(AtomicBool::new(false)), log: None, weight_done: 0.0, scale: 1.0 };
        let mut c = Command::new("sh");
        c.args(["-c", "echo compiling; echo 'x.cu:3: error: nvcc cannot find the thing' >&2; echo ninja: build stopped: subcommand failed.; exit 1"]);
        let e = job.run("compiling", c, 0.0).unwrap_err();
        assert!(e.contains("nvcc cannot find the thing"), "{e}");
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn the_video_reader_must_be_the_gpu_build() {
        let root = std::env::temp_dir().join(format!("air-vision-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("build-vision")).unwrap();
        assert!(!vision_on_gpu(&root), "nothing built yet");
        std::fs::write(root.join("build-vision/CMakeCache.txt"), "STRATA_VISION_CUDA:BOOL=OFF\n").unwrap();
        assert!(!vision_on_gpu(&root), "a build set up without CUDA is made again");
        std::fs::write(root.join("build-vision/CMakeCache.txt"), "STRATA_VISION_CUDA:BOOL=ON\n").unwrap();
        assert!(vision_on_gpu(&root), "CUDA on, and no program to look at (static or not Linux) is accepted");
        let _ = std::fs::remove_dir_all(&root);
    }
}
