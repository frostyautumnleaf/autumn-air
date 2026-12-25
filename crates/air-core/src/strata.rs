//! The inference backend: strata-autumn-edition, started and stopped by Autumn Air, and its client.
//!
//! Autumn Air writes a run config for the chosen model (and the tokenizer pack Strata needs) into its
//! own config folder, starts `strata serve` on a local port and talks OpenAI chat to it. The backend
//! is the only one used; nothing here knows llama.cpp.
use crate::config::{Gpus, StrataCfg};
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
    /// the engine built for Qwen4 (`build-q4lite/strata`), when it is built
    pub engine_q4: Option<PathBuf>,
    /// the Gemma 4 engine (`build-gemma/strata-gemma`), when it is built
    pub engine_gemma: Option<PathBuf>,
}

/// where the engine for Qwen4-35B-A3B is built to
pub fn q4_engine(root: &Path) -> PathBuf {
    root.join("build-q4lite/strata")
}

/// where the Gemma 4 / Muse-Glimmer engine (`strata-gemma`) is built to; the install makes it, the agent runs Gemma 4 on it
pub fn gemma_engine(root: &Path) -> PathBuf {
    root.join("build-gemma/strata-gemma")
}

/// The most tokens one picture may take. Strata's own limit is 4096, which would shrink a 4K screenshot (8160 tokens) to fit; this is enough for a
/// 5120 x 2880 screen at its own size. The reader only takes the memory of the pictures it gets.
const PICTURE_TOKENS: u32 = 16384;

fn first_existing(c: &[PathBuf]) -> Option<PathBuf> {
    c.iter().find(|p| p.exists()).cloned()
}

/// What is made from a model file (the tokenizer pack, Qwen4's index into the file) is kept in a folder with the model's name. When a new model was
/// saved under an old name the folder describes a file that is gone: it is emptied, so everything in it is made again.
fn drop_stale_pack(pack_root: &Path, model: &Path) {
    let Ok(m) = std::fs::metadata(model) else { return };
    let time = |m: &std::fs::Metadata| m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let now = format!("{} bytes, changed at {}\n", m.len(), time(&m));
    let stamp = pack_root.join("made-from.txt");
    let stale = match std::fs::read_to_string(&stamp) {
        Ok(made) => made != now,
        // a pack of an earlier Autumn Air has no stamp: it is good when it was made after the model
        Err(_) => std::fs::metadata(pack_root).is_ok_and(|p| time(&p) < time(&m)),
    };
    if stale {
        log::info!("{} is a new file under a known name: its Strata pack is made again", model.display());
        let _ = std::fs::remove_dir_all(pack_root);
    }
    if std::fs::create_dir_all(pack_root).is_ok() {
        let _ = std::fs::write(&stamp, now);
    }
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
    let engine_q4 = Some(q4_engine(&root)).filter(|p| p.exists());
    let engine_gemma = Some(gemma_engine(&root)).filter(|p| p.exists());
    Ok(Install { root, bin, engine, vision, python, engine_q4, engine_gemma })
}

/// A graphics card Strata could use, as `nvidia-smi` numbers it.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub index: u32,
    pub name: String,
    pub mib: u32,
    pub cc: f32,
}

/// The NVIDIA cards of this PC (empty without `nvidia-smi`).
pub fn cards() -> Vec<Card> {
    let Ok(out) = Command::new("nvidia-smi").args(["--query-gpu=index,name,memory.total,compute_cap", "--format=csv,noheader,nounits"]).stderr(Stdio::null()).output() else {
        return vec![];
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(',').map(str::trim).collect();
            Some(Card { index: f.first()?.parse().ok()?, name: f.get(1)?.to_string(), mib: f.get(2)?.parse().ok()?, cc: f.get(3)?.parse().ok()? })
        })
        .collect()
}

/// The cards Strata puts the model on: the ones that were named, or for "all" (and "auto" in server mode) the cards
/// it can run on: compute capability 7.5 or more and at least 8 GB of memory (docs/MULTI_GPU.md of
/// strata-autumn-edition). Without `nvidia-smi` it is card 0 and Strata finds out.
pub fn pick_cards(sel: &Gpus, headless: bool, all: &[Card]) -> Vec<u32> {
    let every = match sel {
        Gpus::One(n) => return vec![*n],
        Gpus::Many(v) if !v.is_empty() => return v.clone(),
        Gpus::Many(_) => false,
        Gpus::Word(w) => w == "all" || (headless && w == "auto"),
    };
    if !every {
        return vec![0];
    }
    let usable: Vec<u32> = all.iter().filter(|c| c.cc >= 7.5 && c.mib >= 8000).map(|c| c.index).collect();
    if usable.is_empty() { vec![0] } else { usable }
}

/// the tokenizer pack and the run config of `model`; returns the run config's path
pub fn prepare(cfg: &StrataCfg, ins: &Install, model: &ModelInfo, paths: &Paths) -> Result<(PathBuf, String), String> {
    if model.arch == crate::gguf::QWEN4 {
        return prepare_qwen4(cfg, ins, model, paths);
    }
    if model.arch == crate::gguf::GEMMA4 || model.arch == crate::gguf::MUSE {
        return prepare_gemma(cfg, ins, model, paths);
    }
    let stem = model.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "model".into());
    let safe: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect();
    let pack_root = paths.strata().join("packs").join(&safe);
    drop_stale_pack(&pack_root, &model.path);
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
    let cards = pick_cards(&cfg.gpu, cfg.headless, &if matches!(cfg.gpu, Gpus::Many(_) | Gpus::One(_)) { vec![] } else { cards() });
    log::info!("graphics cards for Strata: {}{}", cards.iter().map(u32::to_string).collect::<Vec<_>>().join(", "), if cards.len() > 1 { " (the model is split over them)" } else { "" });
    let args: Vec<String> = [vec!["--native".to_string(), model.path.to_string_lossy().to_string(), "--max-context".into(), cfg.context.to_string(), "--prefill".into(), cfg.prefill.clone(), "--kv".into(), cfg.kv.clone(), "--vision".into()], cfg.args.clone()].concat();
    let mut run = json!({
        "exe": ins.engine,
        "args": args,
        "env": cfg.env,
        "cwd": ins.root,
        "tokenizer": pack,
        "model_name": name,
        "arch": model.arch,
        "gpu": if cards.len() == 1 { json!(cards[0]) } else { json!(cards) },
        "gpus_asked": true,
        "host": "127.0.0.1",
        "open_browser": false,
        "vision": {"exe": ins.vision, "mmproj": mmproj, "model": model.path, "gpu": true, "max_tokens": PICTURE_TOKENS}
    });
    if cards.len() > 1 {
        // one layer range per card, placed by each card's free memory
        run["layer_split"] = json!(cfg.layer_split);
    }
    let dir = paths.strata().join("run");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("{safe}.json"));
    std::fs::write(&file, serde_json::to_string_pretty(&run).unwrap()).map_err(|e| e.to_string())?;
    Ok((file, name))
}

/// the layers of a model on `n` cards, `--layer-split`'s list: the setting's own numbers when it names them, else the layers shared evenly (the first cards take the rest)
fn muse_split(layers: u32, n: usize, setting: &str) -> Result<String, String> {
    let s = setting.trim();
    if !s.is_empty() && s != "auto" {
        let parts: Vec<u32> = s.split(',').map(|p| p.trim().parse::<u32>().map_err(|_| format!("the layer split \"{s}\" is not a list of numbers")))
            .collect::<Result<_, _>>()?;
        if parts.len() != n || parts.iter().sum::<u32>() != layers {
            return Err(format!("the layer split {s} must name {n} cards and add up to the model's {layers} layers"));
        }
        return Ok(s.replace(' ', ""));
    }
    let (base, extra) = (layers / n as u32, (layers % n as u32) as usize);
    Ok((0..n).map(|i| (base + u32::from(i < extra)).to_string()).collect::<Vec<_>>().join(","))
}

pub(crate) fn safe_name(model: &ModelInfo) -> String {
    let stem = model.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "model".into());
    stem.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect()
}

/// Run one of Strata's Python tools; its last line of complaint becomes the error.
fn tool(ins: &Install, paths: &Paths, what: &str, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let out = Command::new(&ins.python)
        .arg("-I")
        .args(args)
        .env("STRATA_HOME", paths.strata().join("home"))
        .current_dir(&ins.root)
        .output()
        .map_err(|e| format!("could not run {what}: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!("{what} failed: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("").trim()))
}

/// Qwen4-35B-A3B: its own engine, a pack (a small index made beside the model files, about 0.8 GB) and a uniform
/// expert profile, all as strata-autumn-edition's README describes. The pack and the profile are made once per model.
fn prepare_qwen4(cfg: &StrataCfg, ins: &Install, model: &ModelInfo, paths: &Paths) -> Result<(PathBuf, String), String> {
    let engine = ins.engine_q4.clone().ok_or("Qwen4 runs on its own engine build, which is not built yet. Open Settings > Backend and press Install (or Update) to build it.")?;
    let safe = safe_name(model);
    let root = paths.strata().join("packs").join(&safe);
    let (pack, profile) = (root.join("pack"), root.join("expert-profile.bin"));
    drop_stale_pack(&root, &model.path);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    if !pack.join("index.txt").exists() {
        log::info!("making the Strata pack of {safe} (a small index beside the model files)");
        let part = root.join("pack.part");
        let _ = std::fs::remove_dir_all(&part);
        tool(ins, paths, "the Qwen4 pack tool", &["terminal/tools/iq_pack.py".as_ref(), "--gguf".as_ref(), model.path.as_os_str(), "--out".as_ref(), part.as_os_str(), "--compat-bf16".as_ref()])?;
        std::fs::rename(&part, &pack).map_err(|e| format!("could not put the pack in place: {e}"))?;
    }
    if !profile.exists() {
        let code = format!("import sys; sys.path.insert(0, {:?}); from strata_control import qwen4_family as q; q.write_uniform_profile(sys.argv[1])", ins.root.join("terminal"));
        tool(ins, paths, "the expert profile tool", &["-c".as_ref(), code.as_ref(), profile.as_os_str()])?;
    }
    // the model's own draft layer (MTP), made into the runtime the engine reads; without it the model runs plain
    let mut mtp = None;
    if cfg.draft > 0 && crate::gguf::has_embedded_mtp(&model.path) {
        let rt = root.join("mtp-rt");
        if !rt.join("dense.bin").exists() {
            log::info!("making the draft layer (MTP) of {safe} from the model file");
            let part = root.join("mtp-rt.part");
            let _ = std::fs::remove_dir_all(&part);
            let made = tool(ins, paths, "the draft layer tool", &["terminal/tools/qwen4_mtp_rt.py".as_ref(), "--gguf".as_ref(), model.path.as_os_str(), "--out".as_ref(), part.as_os_str(), "--experts".as_ref(), "native".as_ref()]);
            match made {
                Ok(()) if part.join("dense.bin").exists() => {
                    // the draft layer guesses among a subset of the words; Strata ships one
                    let vocab = ins.root.join("terminal/data/draft_vocab.bin");
                    if vocab.exists() {
                        let _ = std::fs::copy(&vocab, part.join("draft_vocab.bin"));
                    }
                    let _ = std::fs::remove_dir_all(&rt);
                    if let Err(e) = std::fs::rename(&part, &rt) {
                        log::warn!("could not put the draft layer in place: {e}");
                    }
                }
                Ok(()) => log::warn!("the draft layer was not written; the model runs without MTP"),
                Err(e) => log::warn!("{e}; the model runs without MTP"),
            }
            let _ = std::fs::remove_dir_all(&part);
        }
        if rt.join("dense.bin").exists() {
            mtp = Some(rt);
        }
    }
    let mmproj = model.mmproj.clone().ok_or("this model has no vision file (mmproj*.gguf) next to it: Autumn Air needs a model that reads video")?;
    let name = format!("autumn-air-{safe}").to_lowercase();
    let cards = pick_cards(&cfg.gpu, cfg.headless, &if matches!(cfg.gpu, Gpus::Many(_) | Gpus::One(_)) { vec![] } else { cards() });
    log::info!("graphics cards for Strata: {}{}", cards.iter().map(u32::to_string).collect::<Vec<_>>().join(", "), if cards.len() > 1 { " (the model is split over them)" } else { "" });
    let args: Vec<String> = [vec!["--pack".to_string(), pack.to_string_lossy().to_string(), "--native".into(), model.path.to_string_lossy().to_string(), "--expert-profile".into(), profile.to_string_lossy().to_string(), "--expert-cache".into(), "auto".into(), "--prefill".into(), if cfg.prefill == "auto" { "4096".into() } else { cfg.prefill.clone() },
                 "--max-context".into(), cfg.context.to_string(), "--kv".into(),
                 // Qwen4 reads a prompt about 1.5x faster with fp16 keys and values than with fp8 (measured: 1,350 -> 2,050 tokens/s on three RTX 3060)
                 if cfg.kv == "fp8" { "fp16".into() } else { cfg.kv.clone() }, "--spec".into(), "2".into(), "--vram-reserve-mib".into(), "512".into(),
                 // the model's n-gram (per-layer embedding) tables are read from the SSD instead of taking RAM
                 "--ple-io".into(), "direct".into(), "--vision".into()],
                 // a LoRA adapter chosen in Settings (llama.cpp adapter GGUF): the engine applies it while the model runs
                 cfg.lora.as_ref().map(|l| vec!["--lora".to_string(), l.to_string_lossy().to_string()]).unwrap_or_default(), cfg.args.clone()].concat();
    let mut env = cfg.env.clone();
    env.entry("STRATA_NO_ARENA_THP".to_string()).or_insert_with(|| "1".to_string());
    let mut run = json!({
        "exe": engine,
        "arch": "qwen4exp_q4_lite",
        "model_name": name,
        "tokenizer": pack.join("tokenizer"),
        "args": args,
        "cwd": ins.root,
        "env": env,
        "gpu": if cards.len() == 1 { json!(cards[0]) } else { json!(cards) },
        "gpus_asked": true,
        "host": "127.0.0.1",
        "open_browser": false,
        "vision": {"exe": ins.vision, "mmproj": mmproj, "model": model.path, "gpu": true, "max_tokens": PICTURE_TOKENS}
    });
    if cards.len() > 1 {
        run["layer_split"] = json!(cfg.layer_split);
        // a step carries several pairs of frames: one picture reader on each other card too, so the pairs are read on all cards at once
        // (the engine's expert cache gives up the room they take; the first card's reader is the one that always runs)
        run["vision"]["extra_cuda_devices"] = json!(cards[1..]);
    }
    if let Some(rt) = &mtp {
        // the server turns these into `--mtp <runtime> --spec K` for the engine
        run["qwen4_mtp"] = json!(rt);
        run["qwen4_mtp_mode"] = json!("on");
        run["qwen4_mtp_spec"] = json!(cfg.draft);
        run["drafting"] = json!("off");
        log::info!("MTP drafting on: {} words guessed ahead", cfg.draft);
    }
    let dir = paths.strata().join("run");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("{safe}.json"));
    std::fs::write(&file, serde_json::to_string_pretty(&run).unwrap()).map_err(|e| e.to_string())?;
    Ok((file, name))
}

/// Gemma 4 (E2B / E4B): `strata-gemma`, one card. The screen reaches it as timestamped pictures that the engine reads itself
/// (the vision projector next to the model), a LoRA adapter chosen in Settings is applied while it runs, and the model's own
/// small drafter (`mtp-*.gguf` in its folder) makes it write about 1.5x faster.
fn prepare_gemma(cfg: &StrataCfg, ins: &Install, model: &ModelInfo, paths: &Paths) -> Result<(PathBuf, String), String> {
    let engine = ins.engine_gemma.clone().ok_or("Gemma 4 runs on its own engine build (strata-gemma), which is not built yet. Open Settings > Backend and press Install (or Update) to build it.")?;
    let mmproj = model.mmproj.clone().ok_or("this model has no vision file (mmproj*.gguf) next to it: Autumn Air needs a model that reads pictures")?;
    let safe = safe_name(model);
    let name = format!("autumn-air-{safe}").to_lowercase();
    let cards = pick_cards(&cfg.gpu, cfg.headless, &if matches!(cfg.gpu, Gpus::Many(_) | Gpus::One(_)) { vec![] } else { cards() });
    let muse = model.arch == crate::gguf::MUSE;
    let card = cards.first().copied().unwrap_or(0);
    // Gemma 4: the first card reads the prompt and writes the answer; the others each hold a copy of the picture tower and encode pictures (a step brings four).
    // Muse-Glimmer (a 28B dense model, 15.7 GB): the layers are split over the cards, and the last card (when there are three or more) holds the picture tower (3.9 GB) alone.
    let (model_cards, helpers): (Vec<u32>, Vec<u32>) = if muse && cards.len() >= 3 {
        (cards[..cards.len() - 1].to_vec(), vec![cards[cards.len() - 1]])
    } else if muse {
        (cards.clone(), vec![])
    } else {
        (vec![card], cards.iter().skip(1).copied().collect())
    };
    if !helpers.is_empty() {
        log::info!("{}: card(s) {} run the model, card(s) {} encode the pictures", if muse { "Muse-Glimmer" } else { "Gemma 4" }, model_cards.iter().map(u32::to_string).collect::<Vec<_>>().join(", "), helpers.iter().map(u32::to_string).collect::<Vec<_>>().join(", "));
    }
    let mut args: Vec<String> = vec![
        "--model".into(), model.path.to_string_lossy().to_string(), "--ctx".into(), cfg.context.to_string(),
        "--mmproj".into(), mmproj.to_string_lossy().to_string(), "--gpu".into(), model_cards.iter().map(u32::to_string).collect::<Vec<_>>().join(","),
    ];
    if muse && model_cards.len() > 1 {
        let layers = crate::gguf::block_count(&model.path, crate::gguf::MUSE).ok_or("could not read the layer count of the model")?;
        args.extend(["--layer-split".to_string(), muse_split(layers, model_cards.len(), &cfg.layer_split)?]);
    }
    // a prompt is read in chunks of 2048 tokens (the engine's default is 256): the tensor-core products need wide batches (an agent step is ~1800 tokens)
    args.extend(["--chunk".to_string(), "2048".to_string()]);
    if !helpers.is_empty() {
        args.extend(["--vision-gpus".to_string(), helpers.iter().map(u32::to_string).collect::<Vec<_>>().join(",")]);
    }
    if let Some(l) = &cfg.lora {
        args.extend(["--lora".to_string(), l.to_string_lossy().to_string()]);
    }
    if cfg.draft > 0 && !muse {
        match crate::gguf::gemma_mtp(&model.path) {
            // three guesses a round was the fastest of 2, 3, 4 and 6 on an RTX 5070 Ti
            Some(m) => {
                let k = cfg.draft.clamp(1, 3);
                args.extend(["--mtp".to_string(), m.to_string_lossy().to_string(), "--mtp-draft".into(), k.to_string()]);
                log::info!("MTP drafting on: {k} words guessed ahead ({})", m.display());
            }
            None => log::info!("no mtp-*.gguf (the Gemma 4 drafter) next to the model: it runs without MTP"),
        }
    }
    args.extend(cfg.args.iter().cloned());
    let mut env = cfg.env.clone();
    // the engine numbers the cards the way nvidia-smi does
    env.entry("CUDA_DEVICE_ORDER".to_string()).or_insert_with(|| "PCI_BUS_ID".to_string());
    let run = json!({
        "exe": engine,
        "arch": if muse { crate::gguf::MUSE } else { crate::gguf::GEMMA4 },
        "model_name": name,
        "tokenizer": paths.strata().join("packs").join(&safe).join("tokenizer"),
        "args": args,
        "cwd": ins.root,
        "env": env,
        "host": "127.0.0.1",
        "open_browser": false
    });
    let dir = paths.strata().join("run");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("{safe}.json"));
    std::fs::write(&file, serde_json::to_string_pretty(&run).unwrap()).map_err(|e| e.to_string())?;
    Ok((file, name))
}

/// a running backend: Strata's server, or autumn-engine's ([`crate::autumn_engine::start`])
pub struct Backend {
    child: Child,
    pub base: String,
    pub model_name: String,
    /// for the messages about it, and its log in the logs folder
    what: &'static str,
    log: PathBuf,
}

impl Backend {
    pub fn start(cfg: &StrataCfg, ins: &Install, run: &Path, model_name: &str, paths: &Paths) -> Result<Backend, String> {
        let mut cmd = Command::new(&ins.bin);
        cmd.args(["serve", "--profile"]).arg(run).args(["--port", &cfg.port.to_string(), "--host", "127.0.0.1"])
            .env("STRATA_PYTHON", &ins.python)
            .env("STRATA_HOME", paths.strata().join("home"))
            .current_dir(&ins.root);
        if !cfg.qwen4 && !cfg.gemma {
            // the Qwen3.5 agent cache: snapshots at named prompt positions, and few periodic ones (the Qwen4 engine has no use for them)
            cmd.env("STRATA_Q36_ANCHORS", "4").env("STRATA_Q36_CKPT_N", "2");
        }
        Backend::spawn(cmd, cfg.port, model_name, "Strata", "strata.log", paths)
    }

    /// Start a server that will answer on `port` of this PC, its output in `log` of the logs folder.
    pub(crate) fn spawn(mut cmd: Command, port: u16, model_name: &str, what: &'static str, log: &str, paths: &Paths) -> Result<Backend, String> {
        let file = paths.logs().join(log);
        let out = std::fs::File::create(&file).map_err(|e| e.to_string())?;
        let err = out.try_clone().map_err(|e| e.to_string())?;
        cmd.stdin(Stdio::null()).stdout(Stdio::from(out)).stderr(Stdio::from(err));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0); // own group: stopping it stops the engine and the vision reader too
        }
        let child = cmd.spawn().map_err(|e| format!("could not start {}: {e}", cmd.get_program().to_string_lossy()))?;
        Ok(Backend { child, base: format!("http://127.0.0.1:{port}"), model_name: model_name.to_string(), what, log: file })
    }

    /// Ok(true) ready, Ok(false) still loading, Err the backend ended
    pub fn poll(&mut self) -> Result<bool, String> {
        if let Ok(Some(st)) = self.child.try_wait() {
            // its last words are most often the reason
            let said = std::fs::read(&self.log).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
            let lines: Vec<&str> = said.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            let last: String = lines[lines.len().saturating_sub(3)..].join("; ").chars().take(500).collect();
            return Err(format!("the {} backend ended ({st}{}{last}); see logs/{}", self.what, if last.is_empty() { "" } else { ": " }, self.log.file_name().unwrap_or_default().to_string_lossy()));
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

#[cfg(test)]
mod gpu_tests {
    #[test]
    fn muse_layers_are_shared_over_the_cards() {
        assert_eq!(super::muse_split(52, 2, "auto").unwrap(), "26,26");
        assert_eq!(super::muse_split(52, 3, "auto").unwrap(), "18,17,17");
        assert_eq!(super::muse_split(52, 2, "20, 32").unwrap(), "20,32");
        assert!(super::muse_split(52, 2, "20,20").is_err());
        assert!(super::muse_split(52, 3, "26,26").is_err());
    }

    use super::*;

    fn card(i: u32, mib: u32, cc: f32) -> Card {
        Card { index: i, name: format!("gpu{i}"), mib, cc }
    }

    #[test]
    fn cards_are_picked() {
        let three = [card(0, 12288, 8.6), card(1, 12288, 8.6), card(2, 12288, 8.6)];
        let mixed = [card(0, 16303, 12.0), card(1, 4096, 8.6), card(2, 11000, 6.1), card(3, 12288, 8.6)];
        // the desktop program keeps to card 0 unless told; a server uses every usable card
        assert_eq!(pick_cards(&Gpus::auto(), false, &three), vec![0]);
        assert_eq!(pick_cards(&Gpus::auto(), true, &three), vec![0, 1, 2]);
        assert_eq!(pick_cards(&Gpus::Word("all".into()), false, &three), vec![0, 1, 2]);
        // too small (4 GB) or too old (Pascal) cards are left out
        assert_eq!(pick_cards(&Gpus::auto(), true, &mixed), vec![0, 3]);
        // named cards are taken as they are, in the order given
        assert_eq!(pick_cards(&Gpus::One(2), true, &three), vec![2]);
        assert_eq!(pick_cards(&Gpus::Many(vec![2, 0]), true, &three), vec![2, 0]);
        // nothing known: card 0, Strata finds out
        assert_eq!(pick_cards(&Gpus::auto(), true, &[]), vec![0]);
    }

    #[test]
    fn gpu_setting_forms() {
        let t = |s: &str| toml::from_str::<crate::config::Config>(s).unwrap().strata.gpu;
        assert_eq!(t(""), Gpus::auto());
        assert_eq!(t("[strata]\ngpu = 1"), Gpus::One(1));
        assert_eq!(t("[strata]\ngpu = [0, 2]"), Gpus::Many(vec![0, 2]));
        assert_eq!(t("[strata]\ngpu = \"all\""), Gpus::Word("all".into()));
        assert_eq!(Gpus::parse("0, 1,2").unwrap(), Gpus::Many(vec![0, 1, 2]));
        assert_eq!(Gpus::parse("3").unwrap(), Gpus::One(3));
        assert_eq!(Gpus::parse("ALL").unwrap(), Gpus::Word("all".into()));
        assert!(Gpus::parse("0,x").is_err() && Gpus::parse("").is_err());
    }
}
