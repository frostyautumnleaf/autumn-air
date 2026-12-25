//! Settings: one TOML file in the config folder, every key optional.
use crate::paths::Paths;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// companion shown on screen: "mistral" or "drift"
    pub companion: String,
    /// the agent's own cursor: "leaflet" (a leaf) or "pumpkin" (a plain arrow)
    pub cursor: String,
    /// the colours of the program's windows: "autumn" (amber on bark, the default) or "blue"
    pub theme: String,
    /// output the agent works on (its name, e.g. "DP-1"); empty = the first one
    pub monitor: String,
    pub model: ModelCfg,
    pub video: VideoCfg,
    pub strata: StrataCfg,
    pub speech: SpeechCfg,
    pub agent: AgentCfg,
    pub remote: RemoteCfg,
}

/// using another PC's model (the Connect button)
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteCfg {
    /// the server last connected to, as typed (an IP address, maybe with a port)
    pub address: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelCfg {
    /// the GGUF the agent runs on
    pub path: Option<PathBuf>,
    /// folders searched for models (besides `<config>/models`)
    pub dirs: Vec<PathBuf>,
    /// the LoRA adapter (a llama.cpp adapter GGUF) loaded with the model; none = the model as it is
    pub lora: Option<PathBuf>,
    /// folders searched for adapters (besides `<config>/loras`, the model's folder and the model folders)
    pub lora_dirs: Vec<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoMode {
    #[default]
    Video,
    Screenshots,
}

impl VideoCfg {
    /// how the model reads the frames of this setup
    pub fn reader(&self) -> crate::agent::Reader {
        crate::agent::Reader::of(self.gemma, self.muse)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoCfg {
    /// frames a second the model is fed
    pub fps: u32,
    /// longest side of a frame the model sees, in pixels; 0 = the screen's own size (the default)
    pub max_side: u32,
    /// the most video tokens one step may spend; more frames than that are thinned out. 0 = automatic: six frame
    /// groups of the current size (at least 3200 tokens)
    pub token_budget: u32,
    /// frames the model reads in one step (an even number); 0 = automatic (six pairs for Qwen, two for Gemma 4). Connected to a server, the server's
    /// own setting is used unless this one is above 0. Each frame costs the model time, so a slow server does better with fewer
    pub frames: u32,
    /// set by the program when the chosen model is a Gemma 4: it reads every frame as a picture, so a step takes fewer frames
    #[serde(skip)]
    pub gemma: bool,
    /// set by the program when the chosen model is Muse-Glimmer (it reads pictures of 28-pixel cells)
    #[serde(skip)]
    pub muse: bool,
    /// what the model gets of the screen: `video` (the frames of the last moments, timestamped) or `screenshots` (the screen as it is now, one picture
    /// a step). Both are made at the screen's own size unless `max_side` says otherwise
    pub mode: VideoMode,
    pub jpeg_quality: u8,
    /// make the frames on the graphics card (resize, colour conversion and JPEG compression as compute shaders); off, or with no usable card, the CPU makes them
    pub gpu: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct StrataCfg {
    /// a strata-autumn-edition checkout or install (the folder with `terminal/bin/strata`)
    pub root: Option<PathBuf>,
    /// the engine binary (`build/strata` in the checkout); empty = look for it
    pub engine: Option<PathBuf>,
    /// the picture/video reader (`build-vision/bin/strata-vision`); empty = look for it
    pub vision: Option<PathBuf>,
    /// Python of Strata's terminal (needs its own packages); empty = look for it
    pub python: Option<PathBuf>,
    pub port: u16,
    /// tokens of context the engine keeps; the agent trims its own history to fit
    pub context: u32,
    /// KV cache type: fp8 (default), fp16, fp4
    pub kv: String,
    /// which graphics cards Strata uses: a number (one card), a list (`[0, 1]`, split over them), `"all"` (every
    /// card it can use) or `"auto"` (the default: card 0 in the desktop program, every usable card in server mode)
    pub gpu: Gpus,
    /// how many prompt tokens the engine reads at a time: `auto` or a number (2048, 4096, 8192). Bigger is faster
    /// when the model's experts do not all fit on the cards (they are streamed once per chunk) and costs memory
    pub prefill: String,
    /// Qwen4: how many words the model's own draft layer (MTP) guesses ahead; 0 = no drafting
    pub draft: u32,
    /// how the model is cut over several cards: `"auto"` (by free memory) or the first layer of each later card, e.g. `"17,34"`
    /// (a card that is clocked down gets fewer layers)
    pub layer_split: String,
    /// more engine arguments, as in a Strata run config (`args = ["--pipeline-windows", "2"]`)
    pub args: Vec<String>,
    /// more environment variables for the engine (`[strata.env]` `STRATA_SPLIT_OWN = "1"`)
    pub env: std::collections::BTreeMap<String, String>,
    /// set by `--server`: nobody sits at this PC, so "auto" means every card
    #[serde(skip)]
    pub headless: bool,
    /// set by the program (`--server --autumnengine`): autumn-engine runs the model in place of Strata
    #[serde(skip)]
    pub autumn_engine: bool,
    /// set by the program when the chosen model is a Qwen4: Strata also needs its `q4_lite` engine build
    #[serde(skip)]
    pub qwen4: bool,
    /// set by the program when the chosen model is a Gemma 4: Strata also needs its `strata-gemma` engine build
    #[serde(skip)]
    pub gemma: bool,
    /// set by the program from `[model] lora` when the run starts: the adapter Strata loads with the model (Qwen4 and Gemma 4)
    #[serde(skip)]
    pub lora: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Gpus {
    One(u32),
    Many(Vec<u32>),
    /// "auto" or "all"
    Word(String),
}

impl Gpus {
    pub fn auto() -> Gpus {
        Gpus::Word("auto".into())
    }

    /// what `--gpus` takes: `all`, `auto`, `1` or `0,1,2`
    pub fn parse(text: &str) -> Result<Gpus, String> {
        let t = text.trim().to_ascii_lowercase();
        if t == "all" || t == "auto" {
            return Ok(Gpus::Word(t));
        }
        let v: Result<Vec<u32>, _> = t.split(',').map(|n| n.trim().parse::<u32>()).collect();
        match v {
            Ok(v) if v.len() == 1 => Ok(Gpus::One(v[0])),
            Ok(v) if !v.is_empty() => Ok(Gpus::Many(v)),
            _ => Err(format!("\"{text}\": use all, auto, a card number, or card numbers like 0,1,2")),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeechCfg {
    pub enabled: bool,
    /// a ggml Whisper model from whisper.cpp's list, e.g. "base.en", "tiny.en", "small.en"
    pub model: String,
    /// input device name; empty = the default microphone
    pub microphone: String,
    pub threads: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentCfg {
    /// how many of the user's latest requests (text or speech) stay in the context with their answers
    pub history_requests: usize,
    pub max_tokens: u32,
    pub temperature: f32,
    /// false: the agent only draws and writes; clicks and typing are shown but never sent to the desktop
    pub allow_input: bool,
    /// characters a second when the agent writes on the screen
    pub text_cps: f32,
    /// characters a second when it types into an app
    pub type_cps: f32,
    pub thinking: bool,
    /// a dark background and an amber outline behind the text the agent writes on the screen (off: only the letters, with a soft shadow)
    pub text_frame: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            companion: "mistral".into(),
            cursor: "leaflet".into(),
            theme: "autumn".into(),
            monitor: String::new(),
            model: ModelCfg::default(),
            video: VideoCfg::default(),
            strata: StrataCfg::default(),
            speech: SpeechCfg::default(),
            agent: AgentCfg::default(),
            remote: RemoteCfg::default(),
        }
    }
}
impl Default for ModelCfg {
    fn default() -> Self {
        ModelCfg { path: None, dirs: vec![], lora: None, lora_dirs: vec![] }
    }
}
impl Default for VideoCfg {
    fn default() -> Self {
        VideoCfg { fps: 24, max_side: 0, token_budget: 0, frames: 0, gemma: false, muse: false, mode: VideoMode::Video, jpeg_quality: 70, gpu: true }
    }
}
impl Default for StrataCfg {
    fn default() -> Self {
        StrataCfg { root: None, engine: None, vision: None, python: None, port: 18765, context: 32768, kv: "fp8".into(), gpu: Gpus::auto(), prefill: "auto".into(), draft: 4, layer_split: "auto".into(), args: vec![], env: Default::default(), headless: false, autumn_engine: false, qwen4: false, gemma: false, lora: None }
    }
}
impl Default for SpeechCfg {
    fn default() -> Self {
        SpeechCfg { enabled: true, model: "base.en".into(), microphone: String::new(), threads: 4 }
    }
}
impl Default for AgentCfg {
    fn default() -> Self {
        AgentCfg { history_requests: 100, max_tokens: 640, temperature: 0.3, allow_input: true, text_cps: 38.0, type_cps: 28.0, thinking: false, text_frame: false }
    }
}

impl Config {
    pub fn load(paths: &Paths) -> Config {
        match std::fs::read_to_string(paths.config_file()) {
            Ok(s) => match toml::from_str(&s) {
                Ok(c) => c,
                Err(e) => {
                    log::warn!("config.toml is not valid, using the defaults: {e}");
                    Config::default()
                }
            },
            Err(_) => Config::default(),
        }
    }
    pub fn save(&self, paths: &Paths) -> Result<(), String> {
        paths.ensure().map_err(|e| e.to_string())?;
        let s = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = paths.config_file().with_extension("toml.tmp");
        std::fs::write(&tmp, s).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, paths.config_file()).map_err(|e| e.to_string())
    }
}
