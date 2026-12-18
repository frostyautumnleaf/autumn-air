//! Speech to text for Autumn Air: the microphone, a voice activity detector and Whisper on the CPU.
//!
//! The agent has to know when the user speaks and what was said, so three small jobs run in their own threads:
//!   audio   the microphone (or a WAV file standing in for it in tests) feeds 16 kHz mono samples
//!   vad     finds the start and end of an utterance and tells the inbox "the user is speaking since ..."
//!   whisper turns each finished utterance into text and puts it in the inbox with its start and end time
use air_core::config::SpeechCfg;
use air_core::feed::{Clock, Inbox, Source, UserEvent};
use air_core::paths::Paths;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub const RATE: usize = 16_000;
const FRAME: usize = 320; // 20 ms

pub enum Input {
    Microphone(String),
    /// a WAV file played in real time as if it were the microphone
    Wav(PathBuf),
}

#[derive(Default)]
pub struct SpeechStatus {
    pub text: Mutex<String>,
    pub ready: AtomicBool,
}

pub struct SpeechHandle {
    pub status: Arc<SpeechStatus>,
    stop: Arc<AtomicBool>,
    audio: Arc<Audio>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl SpeechHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.audio.cv.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
impl Drop for SpeechHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
struct Audio {
    q: Mutex<VecDeque<f32>>,
    cv: Condvar,
}
impl Audio {
    fn push(&self, s: &[f32]) {
        let mut q = self.q.lock().unwrap();
        q.extend(s.iter().copied());
        if q.len() > RATE * 120 {
            let n = q.len() - RATE * 120;
            q.drain(..n);
        }
        self.cv.notify_all();
    }
}

/// names of the input devices
pub fn microphones() -> Vec<String> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    host.input_devices().map(|d| d.filter_map(|d| d.description().ok().map(|x| x.name().to_string())).collect()).unwrap_or_default()
}

// ---------------------------------------------------------------- the model file

/// "base.en" -> ggml-base.en-q5_1.bin (small and fast on the CPU); a name that already says its quantization is kept
fn model_file(name: &str) -> String {
    if name.contains("-q") || name.ends_with("-f16") { format!("ggml-{name}.bin") } else { format!("ggml-{name}-q5_1.bin") }
}

fn ensure_model(name: &str, paths: &Paths, status: &SpeechStatus) -> Result<PathBuf, String> {
    let file = model_file(name);
    let target = paths.whisper().join(&file);
    let ok = |p: &PathBuf| std::fs::metadata(p).map(|m| m.len() > 10_000_000).unwrap_or(false);
    if ok(&target) {
        return Ok(target);
    }
    std::fs::create_dir_all(paths.whisper()).map_err(|e| e.to_string())?;
    let url = format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{file}");
    *status.text.lock().unwrap() = format!("downloading the speech model {file}");
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(1800))).build().into();
    let resp = agent.get(&url).call().map_err(|e| format!("could not download {url}: {e}"))?;
    let total = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let tmp = target.with_extension("part");
    let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut rd = resp.into_body().into_reader();
    let mut buf = vec![0u8; 1 << 16];
    let mut done = 0u64;
    loop {
        let n = std::io::Read::read(&mut rd, &mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut out, &buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        if total > 0 {
            *status.text.lock().unwrap() = format!("downloading the speech model {file}: {}%", done * 100 / total);
        }
        if done > 4_000_000_000 {
            return Err("the speech model download is far larger than expected".into());
        }
    }
    drop(out);
    let mut magic = [0u8; 4];
    std::io::Read::read_exact(&mut std::fs::File::open(&tmp).map_err(|e| e.to_string())?, &mut magic).map_err(|e| e.to_string())?;
    if &magic != b"lmgg" && &magic != b"GGUF" {
        let _ = std::fs::remove_file(&tmp);
        return Err("the downloaded speech model is not a ggml file".into());
    }
    std::fs::rename(&tmp, &target).map_err(|e| e.to_string())?;
    Ok(target)
}

// ---------------------------------------------------------------- audio in

struct Resampler {
    step: f64,
    pos: f64,
    prev: f32,
    have_prev: bool,
}
impl Resampler {
    fn new(from: usize) -> Resampler {
        Resampler { step: from as f64 / RATE as f64, pos: 0.0, prev: 0.0, have_prev: false }
    }
    /// linear interpolation; `mono` at the input rate
    fn run(&mut self, mono: &[f32], out: &mut Vec<f32>) {
        for &x in mono {
            if !self.have_prev {
                self.prev = x;
                self.have_prev = true;
                continue;
            }
            while self.pos < 1.0 {
                out.push(self.prev + (x - self.prev) * self.pos as f32);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = x;
        }
    }
}

fn read_wav(path: &PathBuf) -> Result<Vec<f32>, String> {
    let b = std::fs::read(path).map_err(|e| e.to_string())?;
    if b.len() < 44 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let (mut i, mut ch, mut rate, mut bits, mut fmt) = (12usize, 1usize, RATE, 16usize, 1u16);
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let n = u32::from_le_bytes(b[i + 4..i + 8].try_into().unwrap()) as usize;
        let body = &b[i + 8..(i + 8 + n).min(b.len())];
        if id == b"fmt " && body.len() >= 16 {
            fmt = u16::from_le_bytes([body[0], body[1]]);
            ch = u16::from_le_bytes([body[2], body[3]]) as usize;
            rate = u32::from_le_bytes(body[4..8].try_into().unwrap()) as usize;
            bits = u16::from_le_bytes([body[14], body[15]]) as usize;
        } else if id == b"data" {
            let mut mono = vec![];
            let bytes = bits / 8;
            for frame in body.chunks_exact(bytes * ch.max(1)) {
                let mut acc = 0.0;
                for c in 0..ch.max(1) {
                    let s = &frame[c * bytes..(c + 1) * bytes];
                    acc += match (fmt, bits) {
                        (1, 16) => i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
                        (3, 32) => f32::from_le_bytes(s.try_into().unwrap()),
                        _ => return Err(format!("WAV format {fmt}/{bits} bits is not supported (use 16-bit PCM)")),
                    };
                }
                mono.push(acc / ch.max(1) as f32);
            }
            let mut out = vec![];
            Resampler::new(rate).run(&mono, &mut out);
            return Ok(out);
        }
        i += 8 + n + (n & 1);
    }
    Err("no audio in the WAV file".into())
}

fn mic_thread(name: String, audio: Arc<Audio>, stop: Arc<AtomicBool>, status: Arc<SpeechStatus>) {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let dev = if name.is_empty() {
        host.default_input_device()
    } else {
        host.input_devices().ok().and_then(|mut d| d.find(|d| d.description().map(|x| x.name() == name).unwrap_or(false)))
    };
    let Some(dev) = dev else {
        *status.text.lock().unwrap() = "no microphone found".into();
        return;
    };
    let cfg = match dev.default_input_config() {
        Ok(c) => c,
        Err(e) => {
            *status.text.lock().unwrap() = format!("the microphone cannot be used: {e}");
            return;
        }
    };
    let channels = cfg.channels() as usize;
    let rate = cfg.sample_rate() as usize;
    let fmt = cfg.sample_format();
    let sc: cpal::StreamConfig = cfg.into();
    let make = |audio: Arc<Audio>| {
        let mut rs = Resampler::new(rate);
        let mut tmp = vec![];
        move |mono: Vec<f32>| {
            tmp.clear();
            rs.run(&mono, &mut tmp);
            audio.push(&tmp);
        }
    };
    let err = |e| log::warn!("microphone: {e}");
    let stream = match fmt {
        cpal::SampleFormat::F32 => {
            let mut feed = make(audio.clone());
            dev.build_input_stream(sc, move |d: &[f32], _: &cpal::InputCallbackInfo| feed(d.chunks(channels).map(|f| f.iter().sum::<f32>() / channels as f32).collect()), err, None)
        }
        cpal::SampleFormat::I16 => {
            let mut feed = make(audio.clone());
            dev.build_input_stream(sc, move |d: &[i16], _: &cpal::InputCallbackInfo| feed(d.chunks(channels).map(|f| f.iter().map(|&x| x as f32 / 32768.0).sum::<f32>() / channels as f32).collect()), err, None)
        }
        cpal::SampleFormat::U16 => {
            let mut feed = make(audio.clone());
            dev.build_input_stream(sc, move |d: &[u16], _: &cpal::InputCallbackInfo| feed(d.chunks(channels).map(|f| f.iter().map(|&x| (x as f32 - 32768.0) / 32768.0).sum::<f32>() / channels as f32).collect()), err, None)
        }
        other => {
            *status.text.lock().unwrap() = format!("the microphone's sample format {other} is not supported");
            return;
        }
    };
    match stream {
        Ok(s) => {
            if let Err(e) = s.play() {
                *status.text.lock().unwrap() = format!("the microphone would not start: {e}");
                return;
            }
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        Err(e) => *status.text.lock().unwrap() = format!("the microphone would not open: {e}"),
    }
}

fn wav_thread(path: PathBuf, audio: Arc<Audio>, stop: Arc<AtomicBool>, status: Arc<SpeechStatus>) {
    let samples = match read_wav(&path) {
        Ok(s) => s,
        Err(e) => {
            *status.text.lock().unwrap() = e;
            return;
        }
    };
    let speed: f32 = std::env::var("AUTUMN_AIR_WAV_SPEED").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    for chunk in samples.chunks(FRAME * 5) {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        audio.push(chunk);
        std::thread::sleep(Duration::from_secs_f32(chunk.len() as f32 / RATE as f32 / speed));
    }
    // a little silence so the last utterance ends
    audio.push(&vec![0.0; RATE * 2]);
}

// ---------------------------------------------------------------- voice activity

struct Segment {
    t0: f64,
    t1: f64,
    pcm: Vec<f32>,
}

fn vad_thread(audio: Arc<Audio>, stop: Arc<AtomicBool>, clock: Clock, inbox: Arc<Inbox>, out: mpsc::Sender<Segment>) {
    let t_start = clock.now();
    let mut done = 0usize; // samples consumed
    let mut preroll: VecDeque<f32> = VecDeque::new();
    let mut seg: Vec<f32> = vec![];
    let mut seg_t0 = 0.0;
    let (mut speaking, mut loud, mut quiet) = (false, 0u32, 0u32);
    let mut floor = 0.004f32;
    let at = |n: usize| t_start + n as f64 / RATE as f64;
    loop {
        let frame: Vec<f32> = {
            let mut q = audio.q.lock().unwrap();
            while q.len() < FRAME && !stop.load(Ordering::Relaxed) {
                q = audio.cv.wait_timeout(q, Duration::from_millis(100)).unwrap().0;
            }
            if stop.load(Ordering::Relaxed) {
                return;
            }
            q.drain(..FRAME).collect()
        };
        let rms = (frame.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();
        done += FRAME;
        let (on, off) = ((floor * 3.5).max(0.016), (floor * 2.0).max(0.010));
        if !speaking {
            if rms < on {
                floor = floor * 0.995 + rms.min(floor * 2.0 + 0.001) * 0.005;
            }
            preroll.extend(frame.iter().copied());
            while preroll.len() > RATE * 3 / 10 {
                preroll.pop_front();
            }
            loud = if rms > on { loud + 1 } else { 0 };
            if loud >= 4 {
                speaking = true;
                quiet = 0;
                seg.clear();
                seg.extend(preroll.iter().copied());
                seg_t0 = at(done) - seg.len() as f64 / RATE as f64;
                inbox.speaking(Some(seg_t0));
            }
        } else {
            seg.extend(frame.iter().copied());
            quiet = if rms < off { quiet + 1 } else { 0 };
            let too_long = seg.len() > RATE * 25;
            if quiet >= 36 || too_long {
                speaking = false;
                loud = 0;
                preroll.clear();
                let voiced = seg.len() as f32 / RATE as f32 - quiet as f32 * 0.02;
                inbox.speaking(None);
                if voiced >= 0.35 {
                    inbox.transcribing(1);
                    let t1 = at(done) - (quiet.saturating_sub(10)) as f64 * 0.02;
                    let _ = out.send(Segment { t0: seg_t0, t1, pcm: std::mem::take(&mut seg) });
                }
                seg.clear();
            }
        }
    }
}

// ---------------------------------------------------------------- whisper

fn clean(text: &str) -> Option<String> {
    let t = text.trim();
    if t.chars().count() < 2 {
        return None;
    }
    let bracketed = (t.starts_with('[') && t.ends_with(']')) || (t.starts_with('(') && t.ends_with(')')) || (t.starts_with('*') && t.ends_with('*'));
    if bracketed {
        return None;
    }
    Some(t.to_string())
}

fn whisper_thread(model: String, threads: u32, paths: Paths, status: Arc<SpeechStatus>, rx: mpsc::Receiver<Segment>, inbox: Arc<Inbox>, stop: Arc<AtomicBool>) {
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};
    whisper_rs::install_logging_hooks();
    let path = match ensure_model(&model, &paths, &status) {
        Ok(p) => p,
        Err(e) => {
            *status.text.lock().unwrap() = e;
            return;
        }
    };
    *status.text.lock().unwrap() = "loading the speech model".into();
    let mut cp = WhisperContextParameters::default();
    cp.use_gpu(false); // the GPU belongs to the agent's model
    let ctx = match WhisperContext::new_with_params(&path, cp) {
        Ok(c) => c,
        Err(e) => {
            *status.text.lock().unwrap() = format!("the speech model would not load: {e}");
            return;
        }
    };
    let mut state = match ctx.create_state() {
        Ok(s) => s,
        Err(e) => {
            *status.text.lock().unwrap() = format!("whisper: {e}");
            return;
        }
    };
    status.ready.store(true, Ordering::Relaxed);
    *status.text.lock().unwrap() = "listening".into();
    let english_only = model.contains(".en");
    while !stop.load(Ordering::Relaxed) {
        let Ok(seg) = rx.recv_timeout(Duration::from_millis(200)) else { continue };
        let started = std::time::Instant::now();
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(threads.max(1) as i32);
        params.set_language(Some(if english_only { "en" } else { "auto" }));
        params.set_translate(false);
        params.set_no_context(true);
        params.set_single_segment(false);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_suppress_blank(true);
        params.set_no_speech_thold(0.6);
        let mut text = String::new();
        match state.full(params, &seg.pcm) {
            Ok(_) => {
                for s in state.as_iter() {
                    if s.no_speech_probability() > 0.8 {
                        continue;
                    }
                    if let Ok(t) = s.to_str_lossy() {
                        text.push_str(&t);
                    }
                }
            }
            Err(e) => log::warn!("whisper: {e}"),
        }
        log::info!("heard {:.1}s of speech, transcribed in {:.2}s: {:?}", seg.pcm.len() as f32 / RATE as f32, started.elapsed().as_secs_f32(), text.trim());
        if let Some(t) = clean(&text) {
            inbox.push(UserEvent { source: Source::Voice, t0: seg.t0, t1: seg.t1, text: t });
        }
        inbox.transcribing(-1);
    }
}

pub fn start(cfg: &SpeechCfg, paths: &Paths, clock: Clock, inbox: Arc<Inbox>, input: Input) -> SpeechHandle {
    let status = Arc::new(SpeechStatus::default());
    *status.text.lock().unwrap() = "starting".into();
    let stop = Arc::new(AtomicBool::new(false));
    let audio = Arc::new(Audio::default());
    let (tx, rx) = mpsc::channel();
    let mut threads = vec![];
    {
        let (m, t, p, s, i, st) = (cfg.model.clone(), cfg.threads, paths.clone(), status.clone(), inbox.clone(), stop.clone());
        threads.push(std::thread::Builder::new().name("whisper".into()).spawn(move || whisper_thread(m, t, p, s, rx, i, st)).unwrap());
    }
    {
        let (a, s, c, i) = (audio.clone(), stop.clone(), clock, inbox.clone());
        threads.push(std::thread::Builder::new().name("vad".into()).spawn(move || vad_thread(a, s, c, i, tx)).unwrap());
    }
    {
        let (a, s, st) = (audio.clone(), stop.clone(), status.clone());
        let name = match &input {
            Input::Microphone(n) => n.clone(),
            Input::Wav(_) => String::new(),
        };
        match input {
            Input::Microphone(_) => threads.push(std::thread::Builder::new().name("mic".into()).spawn(move || mic_thread(name, a, s, st)).unwrap()),
            Input::Wav(p) => threads.push(std::thread::Builder::new().name("wav".into()).spawn(move || wav_thread(p, a, s, st)).unwrap()),
        }
    }
    SpeechHandle { status, stop, audio, threads }
}
