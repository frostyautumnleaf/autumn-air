//! The Autumn Air program: the menu, the backend, the agent and what is on the screen.
use crate::Opts;
use crate::desk::{Desk, Move};
use crate::launch::{self, Launch};
use air_core::agent::{self, AgentState, Cmd, Env, Link, Screens, Status};
use air_core::config::Config;

/// JPEG quality of a screenshot (Autumn Natter's computer use makes them at 80)
pub const SHOT_QUALITY: u8 = 80;
use air_core::director::{Director, Geometry};
use air_core::feed::{Clock, Feed, Inbox, Source, UserEvent};
use air_core::gguf::{self, ModelInfo};
use air_core::paths::Paths;
use air_core::strata::{Backend, Client};
use air_core::tools::Op;
use air_core::world::{P, World};
use air_desktop::frames::{CaptureHandle, EncodeCfg};
use air_desktop::wayland::host::{Frontend, Tick, UiLayout};
use air_desktop::wayland::inject;
use crate::speech::{self, Input, SpeechHandle};
use air_stage::font::{FontMetrics, Fonts};
use air_stage::render::{IRect, Stage};
use air_stage::tiny_skia::Pixmap;
use air_core::strata_setup::{Op as SetupOp, Setup, State as SetupState};
use air_stage::ui::{Choices, RunInfo, Screen, ServerPane, Ui, UiEvent, UiInput};
use air_core::lan::ServerView;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

/// the gap between the companion and the top edge of the screen when it floats up
const TOP_MARGIN: f32 = 12.0;

struct Mon {
    name: String,
    origin: (f32, f32),
    size: (f32, f32),
    layout: (f32, f32, f32, f32),
    known: bool,
}

struct Run {
    backend: Option<Backend>,
    /// the server PC whose model this run uses (told when the run ends)
    server: Option<String>,
    capture: Option<CaptureHandle>,
    speech: Option<SpeechHandle>,
    agent: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    status: Arc<Status>,
    cursor: Arc<Mutex<P>>,
    screens: Arc<Screens>,
    cmd_rx: Receiver<Cmd>,
    done_tx: Sender<(u64, Vec<String>)>,
    /// things that do not work on this desktop, shown in the panel
    notes: Vec<String>,
}

enum Phase {
    Menu,
    Loading { since: Instant, cancel: Arc<AtomicBool>, rx: Receiver<Launch>, text: String, thread: Option<JoinHandle<()>> },
    Running(Run),
}

fn finish(mut run: Run) {
    run.stop.store(true, Ordering::Relaxed);
    // the backend first: it ends a request the agent may be waiting for
    if let Some(mut b) = run.backend.take() {
        b.stop();
    }
    if let Some(a) = run.agent.take() {
        let _ = a.join();
    }
    if let Some(s) = run.server.take() {
        launch::release(&s);
    }
    if let Some(mut c) = run.capture.take() {
        c.stop();
    }
    if let Some(mut s) = run.speech.take() {
        s.stop();
    }
}

pub struct App {
    paths: Paths,
    cfg: Config,
    opts: Opts,
    ui: Ui,
    stage: Stage,
    director: Director,
    desk: Desk,
    world: Arc<Mutex<World>>,
    /// what the agent drew and wrote on the monitors it is not on (they come back when it does)
    worlds: HashMap<String, World>,
    clock: Clock,
    feed: Arc<Feed>,
    inbox: Arc<Inbox>,
    mon: Mon,
    phase: Phase,
    cleanups: Vec<JoinHandle<()>>,
    /// installing and updating strata-autumn-edition (Settings)
    setup: Setup,
    info: RunInfo,
    /// the server PC being connected to (the Connect button), until the run ends
    remote: Option<String>,
    /// the settings of the server this program is connected to (shown in Settings in place of this PC's model and backend)
    srv: Srv,
    /// frames a step the server asks for (0: the program's own default); only while connected to one
    remote_frames: u32,
    /// centre of the companion's window on the monitor
    center: (f32, f32),
    auto_started: bool,
    was_hidden: bool,
    quit: bool,
    signalled: &'static AtomicBool,
}

/// the server's side of Settings: what it last said, and the request on its way
#[derive(Default)]
struct Srv {
    addr: Option<String>,
    view: Option<ServerView>,
    error: String,
    rx: Option<Receiver<Result<ServerView, String>>>,
    last: Option<Instant>,
    /// the server was restarted from here while the model ran: connect again when it is back
    reconnect: bool,
    saw_restart: bool,
}

impl App {
    pub fn new(paths: Paths, mut cfg: Config, opts: Opts, signalled: &'static AtomicBool) -> Result<App, String> {
        let fonts = Fonts::load()?;
        if let Some(l) = &opts.lora {
            cfg.model.lora = Some(l.clone());
        }
        if let Some(m) = &opts.model {
            cfg.model.path = Some(m.clone());
        }
        if let Some(m) = &opts.monitor {
            cfg.monitor = m.clone();
        }
        let size = (1920.0, 1080.0);
        let geo = Geometry { origin: (0.0, 0.0), size };
        let mut ui = Ui::new(fonts.clone(), &cfg);
        let mut app_choices = Choices::default();
        app_choices.models = scan_models(&cfg, &paths);
        app_choices.loras = scan_loras(&cfg, &paths);
        app_choices.mics = speech::microphones();
        ui.choices = app_choices;
        // no model chosen (or the chosen one is gone): take the first one that can be used
        if cfg.model.path.as_ref().map(|p| !p.exists()).unwrap_or(true) {
            if let Some(m) = ui.choices.models.iter().find(|m| m.usable()) {
                cfg.model.path = Some(m.path.clone());
            }
        }
        if !paths.config_file().exists() {
            let _ = cfg.save(&paths);
        }
        let mut director = Director::new(geo, Box::new(FontMetrics(fonts.clone())));
        director.text_cps = cfg.agent.text_cps;
        director.type_cps = cfg.agent.type_cps;
        let mut stage = Stage::new(fonts.clone(), &cfg.cursor, size);
        stage.blue = cfg.theme == "blue";
        stage.text_frame = cfg.agent.text_frame;
        let setup = Setup::new(&paths, &cfg.strata);
        if opts.backend.is_none() && setup.snapshot().state == SetupState::Installed {
            // is there anything new? (quietly: offline is no error)
            setup.start(SetupOp::Check, &cfg.strata, true);
        }
        let mut desk = Desk::new(paths.screenshots());
        desk.allow = cfg.agent.allow_input && !opts.no_input;
        Ok(App {
            paths,
            cfg,
            opts,
            ui,
            stage,
            director,
            desk,
            world: Arc::new(Mutex::new(World::default())),
            worlds: HashMap::new(),
            clock: Clock::start(),
            feed: Arc::new(Feed::default()),
            inbox: Arc::new(Inbox::default()),
            mon: Mon { name: String::new(), origin: (0.0, 0.0), size, layout: (0.0, 0.0, size.0, size.1), known: false },
            phase: Phase::Menu,
            cleanups: vec![],
            setup,
            info: RunInfo::default(),
            remote: None,
            srv: Srv::default(),
            remote_frames: 0,
            center: (size.0 / 2.0, size.1 / 2.0),
            auto_started: false,
            was_hidden: false,
            quit: false,
            signalled,
        })
    }

    /// Strata needs one more build (its Qwen4 engine) when the chosen model is a Qwen4
    fn sync_qwen4(&mut self) {
        let arch = self.cfg.model.path.as_ref().and_then(|p| self.ui.choices.models.iter().find(|m| &m.path == p).cloned().or_else(|| gguf::probe(p))).map(|m| m.arch);
        self.cfg.strata.qwen4 = arch.as_deref() == Some(gguf::QWEN4);
        self.cfg.strata.gemma = matches!(arch.as_deref(), Some(gguf::GEMMA4) | Some(gguf::MUSE));
        self.cfg.video.gemma = self.cfg.strata.gemma;
        self.cfg.video.muse = arch.as_deref() == Some(gguf::MUSE);
        self.cfg.strata.lora = self.cfg.model.lora.clone();
        self.setup.refresh(&self.cfg.strata);
    }

    fn pick_model(&mut self) -> Result<ModelInfo, String> {
        let path = self.cfg.model.path.clone().ok_or("No model is chosen: open Settings and pick one, or put a Qwen3.5 GGUF with its mmproj in the models folder of the Autumn Air folder.")?;
        let info = self.ui.choices.models.iter().find(|m| m.path == path).cloned().or_else(|| gguf::probe(&path)).ok_or_else(|| format!("{} is not a readable GGUF model.", path.display()))?;
        if !info.usable() {
            return Err(format!("{} cannot be used: the agent needs a Qwen3.5 / Qwen4 or Gemma 4 model with a vision projector (mmproj file) next to it, because it watches the screen as video (Gemma 4 needs the mmproj file next to it too).", info.label()));
        }
        if let Some(l) = &self.cfg.model.lora {
            gguf::check_lora(l, &info)?;
        }
        Ok(info)
    }

    fn start(&mut self) {
        if !matches!(self.phase, Phase::Menu) {
            return;
        }
        if matches!(self.setup.snapshot().state, SetupState::Working(_)) {
            self.ui.screen = Screen::Error("strata-autumn-edition is being installed or updated. Wait until it is finished: Settings shows how far it is.".into());
            return;
        }
        self.sync_qwen4();
        let model = match self.pick_model() {
            Ok(m) => m,
            Err(e) => {
                self.ui.screen = Screen::Error(e);
                return;
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let prior: Vec<JoinHandle<()>> = self.cleanups.drain(..).collect();
        let (cfg, paths, c2, ext) = (self.cfg.clone(), self.paths.clone(), cancel.clone(), self.opts.backend.clone());
        let thread = std::thread::Builder::new().name("launcher".into()).spawn(move || launch::run(cfg, paths, Some(model), ext, c2, prior, tx)).ok();
        self.phase = Phase::Loading { since: Instant::now(), cancel, rx, text: "starting".into(), thread };
        self.ui.screen = Screen::Loading;
    }

    /// Use the model of another PC: this PC's screen, its model.
    fn connect(&mut self, address: String) {
        if !matches!(self.phase, Phase::Menu) {
            return;
        }
        if let Err(e) = air_core::lan::parse_server(&address) {
            self.ui.screen = Screen::Connect(e);
            return;
        }
        self.cfg.remote.address = address.clone();
        if let Err(e) = self.cfg.save(&self.paths) {
            log::warn!("could not save the settings: {e}");
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let prior: Vec<JoinHandle<()>> = self.cleanups.drain(..).collect();
        let c2 = cancel.clone();
        let thread = std::thread::Builder::new().name("connector".into()).spawn(move || launch::remote(address, c2, prior, tx)).ok();
        self.remote = Some(self.cfg.remote.address.clone());
        self.phase = Phase::Loading { since: Instant::now(), cancel, rx, text: "reaching the server".into(), thread };
        self.ui.screen = Screen::Loading;
    }

    /// Leave the running or loading state. The slow parts (stopping the backend) happen in a thread.
    fn stop(&mut self) {
        match std::mem::replace(&mut self.phase, Phase::Menu) {
            Phase::Menu => {}
            Phase::Loading { cancel, thread, .. } => {
                cancel.store(true, Ordering::Relaxed);
                self.cleanups.extend(thread);
            }
            Phase::Running(run) => {
                if let Ok(h) = std::thread::Builder::new().name("cleanup".into()).spawn(move || finish(run)) {
                    self.cleanups.push(h);
                }
            }
        }
        let host: &mut Desk = &mut self.desk;
        self.director.cancel(host);
        self.director.cursor.visible = false;
        self.world.lock().unwrap().clear();
        self.worlds.clear();
        self.desk.moving = Move::Idle;
        self.desk.inj = None;
        self.desk.shared = None;
        self.stage.invalidate();
        self.ui.screen = Screen::Menu;
        self.info = RunInfo::default();
        self.remote = None;
        self.remote_frames = 0;
    }

    fn begin_run(&mut self, backend: Option<Backend>, base: String, model_name: String, context: Option<u32>, server: Option<String>) {
        let clock = self.clock;
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Status::default());
        let cursor = Arc::new(Mutex::new((500.0, 500.0)));
        let (cmd_tx, cmd_rx) = channel();
        let (done_tx, done_rx) = channel();
        let mut notes: Vec<String> = vec![];

        // the screen
        let capture = self.open_capture(&mut notes);

        // the hands
        self.desk.allow = self.cfg.agent.allow_input && !self.opts.no_input;
        self.desk.origin = self.mon.origin;
        self.desk.size = self.mon.size;
        if self.desk.allow {
            let want = std::env::var("AUTUMN_AIR_INPUT").ok();
            let l = self.mon.layout;
            match inject::connect(want.as_deref(), (l.2 as u32, l.3 as u32), (l.0, l.1)) {
                Ok(i) => {
                    log::info!("input through {}", i.name());
                    self.desk.inj = Some(i);
                }
                Err(e) => notes.push(format!("Clicks and typing are off: {e}")),
            }
        }

        // the ears
        let speech = if self.cfg.speech.enabled && !self.opts.no_speech {
            let input = match &self.opts.wav {
                Some(p) => Input::Wav(p.clone()),
                None => Input::Microphone(self.cfg.speech.microphone.clone()),
            };
            Some(speech::start(&self.cfg.speech, &self.paths, clock, self.inbox.clone(), input))
        } else {
            None
        };

        // the mind
        let screens = Arc::new(Screens::new(self.ui.choices.outputs.clone(), &self.mon.name));
        let mut run_cfg = self.cfg.clone();
        run_cfg.video.token_budget = self.video_budget();
        // another PC's model: it decides how much context there is
        if let Some(c) = context {
            run_cfg.strata.context = c;
        }
        let env = Env {
            cfg: run_cfg,
            paths: self.paths.clone(),
            clock,
            feed: self.feed.clone(),
            inbox: self.inbox.clone(),
            world: self.world.clone(),
            status: status.clone(),
            stop: stop.clone(),
            paused: paused.clone(),
            cursor: cursor.clone(),
            screens: screens.clone(),
        };
        let link = Link { to_stage: cmd_tx, wake: Arc::new(|| {}), done: done_rx };
        let client = Client::new(&base);
        let agent = std::thread::Builder::new().name("agent".into()).spawn(move || agent::run(env, link, client, model_name)).ok();

        self.director.cursor.visible = true;
        self.director.park((self.mon.size.0 * 0.5, self.mon.size.1 * 0.5));
        self.phase = Phase::Running(Run { backend, server, capture, speech, agent, stop, paused, status, cursor, screens, cmd_rx, done_tx, notes });
        self.ui.screen = Screen::Running;
    }

    /// The most video tokens a step may spend: the setting, else (frames per step set here or by the server) that many frames of the size the
    /// model will see, else 0 (automatic). A slow server asks for few frames, because every frame costs it time.
    fn video_budget(&self) -> u32 {
        if self.cfg.video.token_budget > 0 {
            return self.cfg.video.token_budget;
        }
        let frames = if self.cfg.video.frames > 0 { self.cfg.video.frames } else { self.remote_frames };
        if frames == 0 {
            return 0;
        }
        let reader = self.cfg.video.reader();
        let (tw, th) = air_desktop::frames::target_size_for(self.mon.size.0 as u32, self.mon.size.1 as u32, self.cfg.video.max_side, self.cfg.video.mode == air_core::config::VideoMode::Screenshots, reader);
        air_core::agent::group_tokens_for(reader, tw, th) * (frames / 2).max(1)
    }

    /// Start watching the monitor the agent is on.
    fn open_capture(&mut self, notes: &mut Vec<String>) -> Option<CaptureHandle> {
        let shots = self.cfg.video.mode == air_core::config::VideoMode::Screenshots;
        let enc = EncodeCfg { max_side: self.cfg.video.max_side, quality: if shots { SHOT_QUALITY } else { self.cfg.video.jpeg_quality }, token_budget: self.video_budget(), reader: self.cfg.video.reader(), shots, fps: self.cfg.video.fps, gpu: self.cfg.video.gpu };
        // one saved answer of the sharing dialog for each monitor (the dialog is about one screen)
        let safe: String = self.mon.name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
        let token = self.paths.state().join(format!("screencast_token_{safe}"));
        let origin = (self.mon.origin.0 as i32, self.mon.origin.1 as i32);
        let capture = match air_desktop::wayland::start_capture(&self.mon.name, origin, self.cfg.video.fps, enc, self.clock, self.feed.clone(), token) {
            Ok(c) => Some(c),
            Err(e) => {
                notes.push(format!("The agent cannot see the screen: {e}"));
                None
            }
        };
        self.desk.shared = capture.as_ref().map(|c| c.shared.clone());
        capture
    }

    /// The overlay now is on another monitor (`prev` was the one before): move everything the agent has along with it.
    fn monitor_changed(&mut self, prev: &str) {
        let name = self.mon.name.clone();
        log::info!("moved from {prev} to {name} ({}x{})", self.mon.size.0, self.mon.size.1);
        // what is drawn and written belongs to the monitor it was put on
        let elsewhere = {
            let mut w = self.world.lock().unwrap();
            let old = std::mem::take(&mut *w);
            self.worlds.insert(prev.to_string(), old);
            *w = self.worlds.remove(&name).unwrap_or_default();
            w.bump();
            self.worlds.iter().filter(|(_, x)| !x.brief().is_empty()).map(|(k, x)| format!("{k}: {}", x.brief())).collect::<Vec<_>>().join("; ")
        };
        // the companion appears in its place on the new monitor
        let (sw, sh) = self.mon.size;
        let (_, h) = self.ui.size();
        let up = matches!(self.ui.screen, Screen::Loading | Screen::Running | Screen::Panel);
        self.center = (sw / 2.0, if up { TOP_MARGIN + h as f32 / 2.0 } else { sh / 2.0 });
        self.director.park((sw / 2.0, sh / 2.0));
        self.director.shot = None;
        // the video: the old monitor's capture is told to stop (it ends in a thread: a dialog may be open in it) and its
        // late frames are refused; the new monitor's capture starts
        let old = match &mut self.phase {
            Phase::Running(r) => r.capture.take(),
            _ => None,
        };
        if let Some(old) = old {
            old.signal_stop();
            if let Ok(h) = std::thread::Builder::new().name("capture-stop".into()).spawn(move || {
                let mut o = old;
                o.stop();
            }) {
                self.cleanups.push(h);
            }
        }
        if matches!(self.phase, Phase::Running(_)) {
            self.feed.reset(self.clock.now());
            let mut notes = vec![];
            let cap = self.open_capture(&mut notes);
            if let Phase::Running(r) = &mut self.phase {
                r.capture = cap;
                r.notes.retain(|n| !n.starts_with("The agent cannot see the screen"));
                r.notes.extend(notes);
                r.screens.set(&name, &elsewhere);
            }
        }
        if matches!(self.desk.moving, Move::Busy) {
            let n = self.desk.monitors.len();
            let i = self.desk.monitors.iter().position(|m| *m == name).map(|i| i + 1).unwrap_or(1);
            self.desk.moving = Move::Done(format!("now on {name} (screen {i} of {n}): your companion, your cursor and the video are on this screen from now on. Coordinates are for this screen."));
        }
    }

    fn rescan(&mut self) {
        self.ui.choices.models = scan_models(&self.cfg, &self.paths);
        self.ui.choices.loras = scan_loras(&self.cfg, &self.paths);
    }

    fn handle(&mut self, e: UiEvent) {
        match e {
            UiEvent::Start => self.start(),
            UiEvent::Connect(a) => self.connect(a),
            UiEvent::Stop => self.stop(),
            UiEvent::Quit => self.quit = true,
            UiEvent::Pause(p) => {
                if let Phase::Running(r) = &self.phase {
                    r.paused.store(p, Ordering::Relaxed);
                }
            }
            UiEvent::SendText(t) => {
                if let Phase::Running(_) = &self.phase {
                    let now = self.clock.now();
                    self.inbox.push(UserEvent { source: Source::Text, t0: now, t1: now, text: t });
                    self.director.skip_wait();
                    // the panel covers where the agent writes back
                    if self.ui.screen == Screen::Panel {
                        self.ui.screen = Screen::Running;
                    }
                }
            }
            UiEvent::OpenPanel => self.ui.screen = Screen::Panel,
            UiEvent::ClosePanel => self.ui.screen = Screen::Running,
            UiEvent::SaveSettings(c) => {
                let moved_to = (matches!(self.phase, Phase::Menu) && c.monitor != self.cfg.monitor && self.desk.monitors.contains(&c.monitor) && c.monitor != self.mon.name).then(|| c.monitor.clone());
                self.cfg = *c;
                if moved_to.is_some() {
                    self.desk.req = moved_to;
                }
                if let Err(e) = self.cfg.save(&self.paths) {
                    log::warn!("could not save the settings: {e}");
                }
                self.ui.set_companion(&self.cfg.companion);
                self.stage.cursor_id = self.cfg.cursor.clone();
                self.stage.blue = self.cfg.theme == "blue";
                self.stage.text_frame = self.cfg.agent.text_frame;
                self.stage.invalidate();
                self.director.text_cps = self.cfg.agent.text_cps;
                self.director.type_cps = self.cfg.agent.type_cps;
                self.rescan();
                self.setup.refresh(&self.cfg.strata);
            }
            UiEvent::ServerSave(sd) => self.server_ask(vec![launch::ServerOp::Save(sd)]),
            UiEvent::ServerRestart(sd) => {
                // the model goes away while the server loads: end the run (it comes back by itself when the server does)
                if matches!(self.phase, Phase::Running(_)) {
                    let shown = self.ui.screen.clone();
                    self.stop();
                    self.ui.screen = shown;
                    self.ui.run_ended();
                    self.srv.reconnect = true;
                }
                self.srv.saw_restart = false;
                self.server_ask(vec![launch::ServerOp::Save(sd), launch::ServerOp::Restart]);
            }
            UiEvent::Strata(op) => {
                self.sync_qwen4();
                self.setup.start(op, &self.cfg.strata, false)
            }
            UiEvent::Rescan(c) => {
                let mut c = *c;
                c.model.path = c.model.path.take();
                self.ui.choices.models = scan_models(&c, &self.paths);
                self.ui.choices.loras = scan_loras(&c, &self.paths);
            }
        }
    }

    /// send the server's settings requests on a thread; the answer is picked up by `server_sync`
    fn server_ask(&mut self, ops: Vec<launch::ServerOp>) {
        let Some(addr) = self.srv.addr.clone() else { return };
        let (tx, rx) = channel();
        self.srv.rx = Some(rx);
        self.srv.last = Some(Instant::now());
        let _ = std::thread::Builder::new().name("server-settings".into()).spawn(move || {
            let _ = tx.send(launch::server_call(&addr, ops));
        });
    }

    /// Keep what Settings shows of the server up to date while connected, and hand it to the Settings screen.
    fn server_sync(&mut self) {
        let connected = self.run_info().server;
        if !connected.is_empty() {
            if self.srv.addr.as_deref() != Some(connected.as_str()) {
                self.srv = Srv { addr: Some(connected), ..Srv::default() };
            }
        } else if self.ui.screen != Screen::Settings && !self.srv.reconnect {
            self.srv = Srv::default();
        }
        let Some(addr) = self.srv.addr.clone() else {
            self.ui.choices.server = None;
            return;
        };
        if let Some(rx) = &self.srv.rx {
            if let Ok(r) = rx.try_recv() {
                self.srv.rx = None;
                match r {
                    Ok(v) => {
                        self.srv.saw_restart |= v.status == "restarting";
                        self.srv.view = Some(v);
                        self.srv.error.clear();
                    }
                    Err(e) => {
                        // a server that is loading answers refused or not at all for a moment
                        self.srv.error = e;
                    }
                }
            }
        }
        let busy = self.srv.rx.is_some();
        let restarting = self.srv.view.as_ref().is_some_and(|v| v.status == "restarting") || self.srv.reconnect;
        let every = if restarting { 800 } else { 2500 };
        if !busy && self.ui.screen == Screen::Settings && self.srv.last.is_none_or(|t| t.elapsed().as_millis() > every) {
            self.server_ask(vec![launch::ServerOp::Look]);
        }
        // the server is back after a restart from here, and the settings are closed: connect again
        if self.srv.reconnect && self.ui.screen != Screen::Settings && matches!(self.phase, Phase::Menu) {
            let v = self.srv.view.as_ref();
            if self.srv.saw_restart && v.is_some_and(|v| v.status == "ready") && !busy {
                self.srv.reconnect = false;
                self.connect(addr.clone());
            } else if v.is_some_and(|v| v.status == "failed") && !busy {
                self.srv.reconnect = false;
            }
        }
        self.ui.choices.server = Some(ServerPane { address: addr, view: self.srv.view.clone(), error: self.srv.error.clone(), busy });
    }

    fn poll_launch(&mut self) {
        let msgs: Vec<Launch> = match &self.phase {
            Phase::Loading { rx, .. } => rx.try_iter().collect(),
            _ => vec![],
        };
        for m in msgs {
            match m {
                Launch::Progress(t) => {
                    if let Phase::Loading { text, .. } = &mut self.phase {
                        *text = t;
                    }
                }
                Launch::Ready { backend, base, model, context, server, gemma, muse, frames } => {
                    self.remote_frames = frames;
                    // a server's model is not in this PC's settings: it says itself whether it reads pictures (Gemma 4) or video
                    if let Some(g) = gemma {
                        self.cfg.video.gemma = g;
                        self.cfg.video.muse = muse;
                    }
                    if let Phase::Loading { thread, .. } = &mut self.phase {
                        if let Some(t) = thread.take() {
                            let _ = t.join();
                        }
                    }
                    self.begin_run(backend, base, model, context, server);
                }
                Launch::Failed(e) => {
                    log::error!("start failed: {e}");
                    if let Phase::Loading { thread, .. } = &mut self.phase {
                        if let Some(t) = thread.take() {
                            let _ = t.join();
                        }
                    }
                    self.phase = Phase::Menu;
                    self.ui.screen = if self.remote.take().is_some() { Screen::Connect(e) } else { Screen::Error(e) };
                }
            }
        }
    }

    fn run_info(&self) -> RunInfo {
        match &self.phase {
            Phase::Menu => RunInfo::default(),
            Phase::Loading { since, text, .. } => RunInfo { loading_text: text.clone(), loading_secs: since.elapsed().as_secs_f32(), server: self.remote.clone().unwrap_or_default(), ..Default::default() },
            Phase::Running(r) => {
                let s = &r.status;
                let mut error = s.error.lock().unwrap().clone();
                let mut frames = 0;
                if let Some(c) = &r.capture {
                    frames = c.shared.frames.load(Ordering::Relaxed);
                    if error.is_empty() {
                        error = c.shared.error.lock().unwrap().clone();
                    }
                    if error.is_empty() && frames == 0 {
                        error = c.shared.note.lock().unwrap().clone();
                    }
                }
                if error.is_empty() {
                    if let Some(n) = r.notes.first() {
                        error = n.clone();
                    }
                }
                if error.is_empty() {
                    if let Some(sp) = &r.speech {
                        let t = sp.status.text.lock().unwrap().clone();
                        if t != "listening" && !t.is_empty() {
                            error = format!("speech: {t}");
                        }
                    }
                }
                RunInfo {
                    state: Some(s.get()),
                    step_ms: s.step_ms.load(Ordering::Relaxed),
                    prompt_tokens: s.prompt_tokens.load(Ordering::Relaxed),
                    reused_tokens: s.reused_tokens.load(Ordering::Relaxed),
                    requests: s.requests.load(Ordering::Relaxed),
                    error,
                    paused: r.paused.load(Ordering::Relaxed),
                    speaking: self.inbox.speaking_since().is_some(),
                    no_frames: r.capture.is_some() && frames == 0,
                    server: r.server.clone().unwrap_or_default(),
                    ..Default::default()
                }
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.setup.shutdown();
        self.stop();
        for h in self.cleanups.drain(..) {
            let _ = h.join();
        }
    }
}

/// the adapters in the LoRA folders, `<config>/loras`, the model folders and the chosen model's folder
fn scan_loras(cfg: &Config, paths: &Paths) -> Vec<ModelInfo> {
    let mut dirs = cfg.model.lora_dirs.clone();
    dirs.push(paths.loras());
    dirs.extend(cfg.model.dirs.iter().cloned());
    if let Some(d) = cfg.model.path.as_ref().and_then(|p| p.parent()) {
        dirs.push(d.to_path_buf());
    }
    if let Some(d) = cfg.model.lora.as_ref().and_then(|p| p.parent()) {
        dirs.push(d.to_path_buf());
    }
    gguf::scan_loras(&dirs)
}

fn scan_models(cfg: &Config, paths: &Paths) -> Vec<ModelInfo> {
    let mut dirs = cfg.model.dirs.clone();
    dirs.push(paths.models());
    if let Some(p) = &cfg.model.path {
        if let Some(d) = p.parent() {
            if !dirs.iter().any(|x| x == d) {
                dirs.push(d.to_path_buf());
            }
        }
    }
    gguf::scan(&dirs)
}

impl Frontend for App {
    fn output(&mut self, name: &str, origin: (f32, f32), size: (f32, f32), _scale: i32, all: &[String], layout: (f32, f32, f32, f32)) {
        let first = !self.mon.known;
        let prev = std::mem::replace(&mut self.mon, Mon { name: name.to_string(), origin, size, layout, known: true });
        self.desk.monitors = all.to_vec();
        self.desk.current = name.to_string();
        self.ui.choices.outputs = all.to_vec();
        self.ui.choices.current_output = name.to_string();
        self.ui.screen_px = size;
        self.director.set_geometry(Geometry { origin, size });
        self.stage.size = size;
        self.stage.forget();
        self.stage.invalidate();
        self.desk.origin = origin;
        self.desk.size = size;
        if !first {
            self.monitor_changed(&prev.name);
            return;
        }
        self.center = (size.0 / 2.0, size.1 / 2.0);
        self.director.park((size.0 / 2.0, size.1 / 2.0));
        self.director.cursor.visible = false;
    }

    fn switch_failed(&mut self, why: &str) {
        self.desk.moving = Move::Failed(why.to_string());
    }

    fn tick(&mut self, dt: f32) -> Tick {
        if self.signalled.load(Ordering::Relaxed) {
            self.quit = true;
        }
        if (self.opts.auto_start || self.opts.connect.is_some()) && !self.auto_started && self.mon.known {
            self.auto_started = true;
            match self.opts.connect.clone() {
                Some(address) => self.connect(address),
                None => self.start(),
            }
        }
        self.poll_launch();
        let mut cancel_all = false;
        if let Phase::Running(run) = &self.phase {
            for c in run.cmd_rx.try_iter() {
                match c {
                    Cmd::Batch(id, steps) => {
                        // the panel holds the keyboard: when the agent is about to click or type, let go of it
                        if steps.iter().any(|s| s.op.is_input() || matches!(s.op, Op::SwitchMonitor { .. })) && self.ui.screen == Screen::Panel {
                            self.ui.screen = Screen::Running;
                        }
                        self.director.submit(id, steps)
                    }
                    Cmd::SkipWait => self.director.skip_wait(),
                    Cmd::Cancel => cancel_all = true,
                }
            }
        }
        if cancel_all {
            self.director.cancel(&mut self.desk);
        }
        {
            let mut w = self.world.lock().unwrap();
            self.director.tick(dt, &mut w, &mut self.desk);
        }
        if let Phase::Running(run) = &self.phase {
            for d in self.director.take_done() {
                let _ = run.done_tx.send(d);
            }
            *run.cursor.lock().unwrap() = self.director.geo.unit(self.director.cursor.pos);
            self.director.cursor.thinking = run.status.get() == AgentState::Thinking;
        }
        self.info = self.run_info();

        if self.desk.hidden != self.was_hidden {
            self.was_hidden = self.desk.hidden;
            self.stage.invalidate();
        }
        let stage_damage = {
            let w = self.world.lock().unwrap();
            self.stage.damage(&self.director, &w)
        };

        // the companion floats between the middle of the screen and the top
        let (w, h) = self.ui.size();
        let (sw, sh) = self.mon.size;
        let up = matches!(self.ui.screen, Screen::Loading | Screen::Running | Screen::Panel);
        let target = (sw / 2.0, if up { TOP_MARGIN + h as f32 / 2.0 } else { sh / 2.0 });
        let k = 1.0 - (-dt * 7.5).exp();
        self.center.0 += (target.0 - self.center.0) * k;
        self.center.1 += (target.1 - self.center.1) * k;
        if (target.0 - self.center.0).abs() < 0.4 && (target.1 - self.center.1).abs() < 0.4 {
            self.center = target;
        }
        let x = (self.center.0 - w as f32 / 2.0).clamp(0.0, (sw - w as f32).max(0.0));
        let y = (self.center.1 - h as f32 / 2.0).clamp(0.0, (sh - h as f32).max(0.0));
        // The agent's pictures show what is behind the companion, so its clicks go there too. The companion lets them through from a little before the
        // cursor reaches it until the button is up; the user's clicks reach it at any other time.
        let c = self.director.cursor.pos;
        let near = c.0 > x - 40.0 && c.0 < x + w as f32 + 40.0 && c.1 > y - 40.0 && c.1 < y + h as f32 + 40.0;
        let click_through = near && self.director.pointing() && air_desktop::wayland::companion_hidden();
        Tick { stage_damage, ui: UiLayout { size: (w, h), pos: (x, y), keyboard: self.ui.wants_keyboard(), click_through }, quit: self.quit, switch: self.desk.req.take() }
    }

    fn stage_render(&mut self, rect: IRect, scale: f32, out: &mut Pixmap) {
        if self.desk.hidden {
            out.fill(air_stage::tiny_skia::Color::TRANSPARENT);
            return;
        }
        let w = self.world.lock().unwrap();
        self.stage.render(&self.director, &w, rect, scale, out);
    }

    fn ui_render(&mut self, dt: f32, input: &UiInput, scale: f32) -> Pixmap {
        self.ui.choices.strata = self.setup.snapshot();
        self.server_sync();
        let (mut pm, events) = self.ui.render(dt, input, &self.info, &self.cfg, scale);
        for e in events {
            self.handle(e);
        }
        if self.desk.hidden {
            pm.fill(air_stage::tiny_skia::Color::TRANSPARENT);
        }
        pm
    }
}
