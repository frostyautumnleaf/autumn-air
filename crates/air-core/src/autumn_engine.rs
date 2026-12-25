//! The other inference backend: autumn-engine (`autumn-air --server --autumnengine`), in place of strata-autumn-edition.
//!
//! One program, `autumn-engine serve MODEL ...`, speaks the same OpenAI chat with the same live video parts as Strata does
//! here, so everything above the backend stays as it is. It is a C++/CUDA program made with `make`; nothing of Python is
//! involved. It runs the Qwen4 models and the small dense Qwen3.5 ones. The install shares its machinery with Strata's
//! ([`crate::strata_setup`]).
use crate::config::{Gpus, StrataCfg};
use crate::gguf::{ModelInfo, QWEN4};
use crate::paths::Paths;
use crate::strata::{Backend, cards, pick_cards, safe_name};
use crate::strata_setup::{Job, which};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const REPO: &str = "https://github.com/frostyautumnleaf/autumn-engine.git";
/// the folder inside the Autumn Air folder that the install goes to
pub const FOLDER: &str = "autumn-engine";
/// the engine's output while it runs, in the logs folder
pub const LOG: &str = "autumn-engine.log";

/// the dense Qwen3.5 models' name in a GGUF
const QWEN35: &str = "qwen35";

/// the folder with autumn-engine's source: `AUTUMN_ENGINE_ROOT` (a copy you have), or the one Autumn Air installs
pub fn find_root(paths: &Paths) -> Option<PathBuf> {
    let own = std::env::var_os("AUTUMN_ENGINE_ROOT").map(PathBuf::from);
    own.into_iter().chain([paths.root.join(FOLDER)]).find(|r| r.join("Makefile").exists() && r.join("src/server.cuh").exists())
}

fn program(root: &Path) -> PathBuf {
    root.join(FOLDER)
}

/// what the program was made from and for: written after a build, compared before a start
fn stamp(root: &Path, arch: &str) -> String {
    let commit = Command::new("git").arg("-C").arg(root).args(["rev-parse", "HEAD"]).stderr(Stdio::null()).output().ok().filter(|o| o.status.success());
    format!("{} {arch}\n", commit.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default())
}

fn stamp_file(root: &Path) -> PathBuf {
    root.join("build/autumn-air.txt")
}

/// the program is there, made from the source that is there and for the cards that are there
pub fn is_built(root: &Path) -> bool {
    program(root).exists() && std::fs::read_to_string(stamp_file(root)).is_ok_and(|t| t == stamp(root, &arch()))
}

/// The architecture to compile for: the oldest one among the cards (the newer ones run it too, from the general code that the
/// compiler puts beside it).
fn arch() -> String {
    oldest(&cards().iter().map(|c| c.cc).collect::<Vec<_>>())
}

fn oldest(cc: &[f32]) -> String {
    let low = cc.iter().copied().filter(|c| *c >= 7.5).fold(f32::INFINITY, f32::min);
    if low.is_finite() { format!("sm_{}", (low * 10.0).round() as u32) } else { "sm_86".into() }
}

/// what the system still lacks for the build (git, the CUDA toolkit and the C++ compiler are looked for elsewhere)
pub(crate) fn missing(out: &mut Vec<&'static str>) {
    if which("make").is_none() {
        out.push("make");
    }
    let Some(cxx) = ["c++", "g++", "clang++"].iter().find_map(|c| which(c)) else { return };
    let has = |header: &str| {
        Command::new(&cxx).args(["-fsyntax-only", "-x", "c++", "-include", "cstdio", "-include", header, "/dev/null"]).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(true)
    };
    if !has("png.h") {
        out.push("libpng's headers (Debian and Ubuntu: libpng-dev, Fedora: libpng-devel, Arch: libpng)");
    }
    if !has("jpeglib.h") {
        out.push("libjpeg's headers (Debian and Ubuntu: libjpeg-dev, Fedora: libjpeg-turbo-devel, Arch: libjpeg-turbo)");
    }
}

pub(crate) fn build(job: &mut Job, root: &Path, nvcc: &Path) -> Result<(), String> {
    let arch = arch();
    let mut path = vec![nvcc.parent().map(Path::to_path_buf).unwrap_or_default()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
    let mut c = Command::new("make");
    c.arg("-C").arg(root).arg(format!("NVCC={}", nvcc.display())).arg(format!("ARCH={arch}")).arg(format!("OUT={FOLDER}"));
    c.env("PATH", std::env::join_paths(path).map_err(|e| e.to_string())?);
    job.run("compiling autumn-engine", c, 0.0)?;
    if !program(root).exists() {
        return Err(format!("the build finished but {} is not there; see logs/{}", program(root).display(), crate::strata_setup::Engine::Autumn.log()));
    }
    std::fs::write(stamp_file(root), stamp(root, &arch)).map_err(|e| e.to_string())
}

/// Can autumn-engine run this model? The reason when it cannot.
pub fn runs(m: &ModelInfo) -> Result<(), String> {
    if m.arch == QWEN4 || m.arch == QWEN35 {
        return Ok(());
    }
    Err(format!("autumn-engine cannot run {} (its architecture is {}): it runs Qwen4 and the dense Qwen3.5 models. Choose another model, or start without --autumnengine to use Strata.", m.label(), m.arch))
}

/// the options of `autumn-engine serve`; `n` graphics cards are visible to it, numbered from 0
fn args(cfg: &StrataCfg, model: &ModelInfo, name: &str, n: usize) -> Result<Vec<String>, String> {
    let mmproj = model.mmproj.clone().ok_or("this model has no vision file (mmproj*.gguf) next to it: Autumn Air needs a model that reads video")?;
    let qwen4 = model.arch == QWEN4;
    let mut a: Vec<String> = vec!["serve".into(), model.path.to_string_lossy().to_string(), "--mmproj".into(), mmproj.to_string_lossy().to_string()];
    let mut opt = |k: &str, v: String| a.extend([k.to_string(), v]);
    opt("-c", cfg.context.to_string());
    opt("--host", "127.0.0.1".into());
    opt("--port", cfg.port.to_string());
    opt("--alias", name.to_string());
    // The screen is read at its own size: no picture is enlarged, and the most tokens of one are those of a 5120 x 2880 screen, or a
    // 3840 x 2160 one with Qwen4 (there the reader's buffers take room from the experts on the cards)
    opt("--image-min-tokens", "64".into());
    opt("--image-max-tokens", if qwen4 { "8192" } else { "16384" }.into());
    opt("--vision-cards", (0..n).map(|c| c.to_string()).collect::<Vec<_>>().join(","));
    if let Some(l) = &cfg.lora {
        if !qwen4 {
            return Err("autumn-engine takes LoRA adapters with Qwen4 models only: start without the adapter".into());
        }
        opt("--lora", l.to_string_lossy().to_string());
    }
    if qwen4 && cfg.draft == 0 {
        a.push("--no-mtp".into()); // (a model with a draft layer drafts by itself)
    }
    Ok(a)
}

/// Start the engine with `model`. It answers on /health once the model is loaded ([`Backend::poll`]).
pub fn start(cfg: &StrataCfg, model: &ModelInfo, paths: &Paths) -> Result<Backend, String> {
    runs(model)?;
    let root = find_root(paths).ok_or("autumn-engine is not installed")?;
    let name = format!("autumn-air-{}", safe_name(model)).to_lowercase();
    let named = matches!(cfg.gpu, Gpus::Many(_) | Gpus::One(_));
    let mut use_cards = pick_cards(&cfg.gpu, cfg.headless, &if named { vec![] } else { cards() });
    use_cards.truncate(3); // (the engine shares a model between three cards at most)
    let list = use_cards.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    log::info!("graphics cards for autumn-engine: {list}");
    let mut c = Command::new(program(&root));
    // the cards are numbered the way nvidia-smi does
    c.args(args(cfg, model, &name, use_cards.len())?).env("CUDA_DEVICE_ORDER", "PCI_BUS_ID").env("CUDA_VISIBLE_DEVICES", &list).current_dir(&root);
    Backend::spawn(c, cfg.port, &name, FOLDER, LOG, paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(arch: &str) -> ModelInfo {
        ModelInfo { path: "/m/Some Model-Q8.gguf".into(), arch: arch.into(), mmproj: Some("/m/mmproj.gguf".into()), ..Default::default() }
    }

    #[test]
    fn architectures() {
        assert_eq!(oldest(&[12.0]), "sm_120");
        assert_eq!(oldest(&[8.9, 8.6, 12.0]), "sm_86");
        assert_eq!(oldest(&[6.1, 8.6]), "sm_86", "a card that is not used does not count");
        assert_eq!(oldest(&[]), "sm_86");
    }

    #[test]
    fn the_models_it_runs() {
        assert!(runs(&model("qwen35")).is_ok() && runs(&model(QWEN4)).is_ok());
        let e = runs(&model("gemma4")).unwrap_err();
        assert!(e.contains("gemma4") && e.contains("--autumnengine"), "{e}");
        assert!(runs(&model("qwen35moe")).is_err());
    }

    #[test]
    fn options_of_a_start() {
        let mut cfg = StrataCfg { context: 65536, port: 1234, ..Default::default() };
        let a = args(&cfg, &model("qwen35"), "n", 2).unwrap().join(" ");
        assert_eq!(a, "serve /m/Some Model-Q8.gguf --mmproj /m/mmproj.gguf -c 65536 --host 127.0.0.1 --port 1234 --alias n --image-min-tokens 64 --image-max-tokens 16384 --vision-cards 0,1");
        cfg.lora = Some("/l.gguf".into());
        assert!(args(&cfg, &model("qwen35"), "n", 1).is_err());
        assert!(args(&cfg, &model(QWEN4), "n", 1).unwrap().join(" ").ends_with("--lora /l.gguf"));
        cfg.draft = 0;
        assert!(args(&cfg, &model(QWEN4), "n", 1).unwrap().join(" ").ends_with("--no-mtp"));
        assert!(args(&cfg, &ModelInfo { mmproj: None, ..model(QWEN4) }, "n", 1).unwrap_err().contains("mmproj"));
    }

    #[test]
    fn a_build_is_known_by_its_stamp() {
        let root = std::env::temp_dir().join(format!("air-engine-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("build")).unwrap();
        std::fs::write(program(&root), "x").unwrap();
        assert!(!is_built(&root), "a program of unknown source");
        std::fs::write(stamp_file(&root), stamp(&root, &arch())).unwrap();
        assert!(is_built(&root));
        std::fs::write(stamp_file(&root), stamp(&root, "sm_1")).unwrap();
        assert!(!is_built(&root), "made for another card");
        let _ = std::fs::remove_dir_all(&root);
    }
}
