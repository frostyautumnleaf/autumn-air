//! The little of a GGUF file the program needs: what architecture it is, its name, and whether a
//! vision projector sits beside it. Reads the header's key/value table only.
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub struct ModelInfo {
    pub path: PathBuf,
    pub arch: String,
    pub name: String,
    /// `mmproj*.gguf` in the same folder (Strata's vision reader needs it to read video)
    pub mmproj: Option<PathBuf>,
    pub bytes: u64,
    /// a LoRA adapter file (`general.type = adapter`), not a model
    pub adapter: bool,
}

/// architectures the agent runs on: Strata's Qwen3.5 / Qwen3.6 / Qwen4 engines and its Gemma 4 engine (they read the screen
/// with a vision projector that sits next to the model file)
pub const AGENT_ARCHS: &[&str] = &["qwen35", "qwen35moe", QWEN4, GEMMA4, MUSE];

/// Gemma 4 (E2B / E4B): Strata runs it on `strata-gemma`, its own engine; the screen reaches it as timestamped pictures
pub const GEMMA4: &str = "gemma4";

/// Muse-Glimmer 1.5 (30B, dense): Strata runs it on `strata-gemma` too (several cards, the picture tower on one of them); the screen reaches it as pictures of 28-pixel cells
pub const MUSE: &str = "muse-glimmer";

/// Qwen4-35B-A3B: Strata runs it on its own engine build (the `q4_lite` shape), with a pack made from the files
pub const QWEN4: &str = "qwen4exp";

impl ModelInfo {
    pub fn usable(&self) -> bool {
        AGENT_ARCHS.contains(&self.arch.as_str()) && self.mmproj.is_some()
    }
    pub fn label(&self) -> String {
        let f = self.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        // a model in several files is named without the part ("-00001-of-00002")
        let f = match shard_of(&format!("{f}.gguf")) {
            Some(_) => f.rsplitn(4, '-').nth(3).map(str::to_string).unwrap_or(f),
            None => f,
        };
        format!("{}{}", f, if self.mmproj.is_some() { "" } else { "  (no vision file)" })
    }
}

fn u32le(r: &mut impl Read) -> std::io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn u64le(r: &mut impl Read) -> std::io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}
fn string(r: &mut impl Read) -> std::io::Result<String> {
    let n = u64le(r)?;
    if n > 1 << 24 {
        return Err(std::io::Error::other("string too long"));
    }
    let mut v = vec![0u8; n as usize];
    r.read_exact(&mut v)?;
    Ok(String::from_utf8_lossy(&v).to_string())
}
fn skip_value<R: Read + Seek>(r: &mut R, ty: u32) -> std::io::Result<()> {
    let fixed = |ty: u32| -> Option<i64> {
        Some(match ty {
            0 | 1 | 7 => 1,
            2 | 3 => 2,
            4..=6 => 4,
            10..=12 => 8,
            _ => return None,
        })
    };
    if let Some(n) = fixed(ty) {
        r.seek(SeekFrom::Current(n))?;
    } else if ty == 8 {
        let n = u64le(r)?;
        r.seek(SeekFrom::Current(n as i64))?;
    } else if ty == 9 {
        let et = u32le(r)?;
        let n = u64le(r)?;
        if let Some(sz) = fixed(et) {
            r.seek(SeekFrom::Current(sz * n as i64))?;
        } else if et == 8 {
            for _ in 0..n {
                let l = u64le(r)?;
                r.seek(SeekFrom::Current(l as i64))?;
            }
        } else {
            return Err(std::io::Error::other("nested array"));
        }
    } else {
        return Err(std::io::Error::other("unknown value type"));
    }
    Ok(())
}

pub fn probe(path: &Path) -> Option<ModelInfo> {
    let f = File::open(path).ok()?;
    let bytes = f.metadata().ok()?.len();
    let mut r = BufReader::new(f);
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic).ok()?;
    if &magic != b"GGUF" {
        return None;
    }
    let _version = u32le(&mut r).ok()?;
    let _tensors = u64le(&mut r).ok()?;
    let kvs = u64le(&mut r).ok()?;
    let (mut arch, mut name, mut kind) = (String::new(), String::new(), String::new());
    for _ in 0..kvs.min(4096) {
        let key = string(&mut r).ok()?;
        let ty = u32le(&mut r).ok()?;
        if ty == 8 && (key == "general.architecture" || key == "general.name" || key == "general.type") {
            let v = string(&mut r).ok()?;
            match key.as_str() {
                "general.architecture" => arch = v,
                "general.type" => kind = v,
                _ => name = v,
            }
            if !arch.is_empty() && !name.is_empty() {
                break;
            }
        } else {
            skip_value(&mut r, ty).ok()?;
        }
        if key.starts_with("tokenizer.") && !arch.is_empty() {
            break; // the identity keys come first
        }
    }
    let dir = path.parent()?;
    let mmproj = std::fs::read_dir(dir).ok().and_then(|rd| {
        let mut found: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let n = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                n.starts_with("mmproj") && n.ends_with(".gguf") && !n.contains("audio")
            })
            .collect();
        found.sort();
        found.into_iter().next()
    });
    let bytes = bytes + other_shards(path).iter().filter_map(|p| p.metadata().ok()).map(|m| m.len()).sum::<u64>();
    Some(ModelInfo { path: path.to_path_buf(), arch, name, mmproj, bytes, adapter: kind == "adapter" })
}

/// `name-00002-of-00003.gguf` -> (2, 3): the place of a file in a model that is split into several
pub fn shard_of(file_name: &str) -> Option<(u32, u32)> {
    let stem = file_name.to_lowercase();
    let stem = stem.strip_suffix(".gguf")?;
    let (head, of) = stem.rsplit_once("-of-")?;
    let (_, n) = head.rsplit_once('-')?;
    Some((n.parse().ok()?, of.parse().ok()?))
}

/// the other files of a model split into shards, when `first` is its first one
fn other_shards(first: &Path) -> Vec<PathBuf> {
    let name = first.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let Some((1, total)) = shard_of(&name) else { return vec![] };
    let Some(dir) = first.parent() else { return vec![] };
    (2..=total)
        .filter_map(|i| {
            // the same name with the first shard's number replaced
            let from = format!("-{:05}-of-{:05}", 1, total);
            let to = format!("-{:05}-of-{:05}", i, total);
            let p = dir.join(name.replacen(&from, &to, 1));
            p.exists().then_some(p)
        })
        .collect()
}

/// every GGUF (not a projector) directly in `dirs` or one level below them
pub fn scan(dirs: &[PathBuf]) -> Vec<ModelInfo> {
    let mut out = vec![];
    let mut seen = std::collections::HashSet::new();
    for d in dirs {
        let mut files = vec![];
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if let Ok(rd2) = std::fs::read_dir(&p) {
                        files.extend(rd2.flatten().map(|e| e.path()));
                    }
                } else {
                    files.push(p);
                }
            }
        }
        files.sort();
        for p in files {
            let n = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            // not a projector, not the draft sidecar, not the second half of a model in two files
            if !n.ends_with(".gguf") || n.starts_with("mmproj") || n.starts_with("mtp-") || shard_of(&n).is_some_and(|(i, _)| i != 1) || !seen.insert(p.clone()) {
                continue;
            }
            if let Some(m) = probe(&p) {
                if !m.adapter {
                    out.push(m);
                }
            }
        }
    }
    out
}

/// The name an adapter is listed under: its file name, or for the trainer's `adapter.gguf` the two folders above it
/// (`35b-swift-q4-steps/checkpoint-250`), which is what tells one training step from another.
pub fn lora_label(p: &Path) -> String {
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    if stem != "adapter" {
        return stem;
    }
    let parts: Vec<String> = p.parent().into_iter().flat_map(|d| d.components().rev().take(2).map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>()).collect();
    match parts.as_slice() {
        [a, b] => format!("{b}/{a}"),
        [a] => a.clone(),
        _ => stem,
    }
}

/// Whether `lora` can be loaded with `model`: an adapter GGUF made for the model's architecture, and an engine that runs
/// adapters (Strata's Qwen4 and Gemma 4 engines; the others have no LoRA support).
pub fn check_lora(lora: &Path, model: &ModelInfo) -> Result<(), String> {
    let info = probe(lora).ok_or_else(|| format!("{} is not a readable GGUF file.", lora.display()))?;
    if !info.adapter {
        return Err(format!("{} is not a LoRA adapter (a GGUF with general.type = adapter).", lora_label(lora)));
    }
    if model.arch != QWEN4 && model.arch != GEMMA4 {
        return Err(format!("Strata loads LoRA adapters on Qwen4 and Gemma 4 models only; {} is neither. Choose \"none\" for the LoRA in Settings, or pick one of those models.", model.label()));
    }
    if !info.arch.is_empty() && info.arch != model.arch {
        return Err(format!("The LoRA {} was made for the architecture \"{}\", the model is \"{}\".", lora_label(lora), info.arch, model.arch));
    }
    Ok(())
}

/// every LoRA adapter GGUF in `dirs` or up to three folders below them (a training run keeps one per step:
/// `run/checkpoint-250/adapter.gguf`); the model files are not read past their header
pub fn scan_loras(dirs: &[PathBuf]) -> Vec<ModelInfo> {
    fn walk(d: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut es: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        es.sort();
        for p in es {
            if p.is_dir() {
                if depth < 3 {
                    walk(&p, depth + 1, out);
                }
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("gguf")) {
                // an adapter's file is small next to a model's: skip the big files without opening them
                if p.metadata().map(|m| m.len() < (4u64 << 30)).unwrap_or(false) {
                    out.push(p);
                }
            }
        }
    }
    let mut files = vec![];
    for d in dirs {
        walk(d, 0, &mut files);
    }
    let mut seen = std::collections::HashSet::new();
    let mut found: Vec<ModelInfo> = files.into_iter().filter(|p| seen.insert(p.clone())).filter_map(|p| probe(&p)).filter(|m| m.adapter).collect();
    // checkpoint-50 before checkpoint-100: numbers inside a name count as numbers
    found.sort_by_cached_key(|m| natural_key(&lora_label(&m.path)));
    found
}

fn natural_key(s: &str) -> Vec<(String, u64)> {
    let mut out = vec![];
    let (mut text, mut num, mut in_num) = (String::new(), 0u64, false);
    for c in s.chars() {
        if let Some(d) = c.to_digit(10) {
            if !in_num {
                out.push((std::mem::take(&mut text), 0));
                num = 0;
                in_num = true;
            }
            num = num.saturating_mul(10).saturating_add(d as u64);
        } else {
            if in_num {
                out.last_mut().unwrap().1 = num;
                in_num = false;
            }
            text.push(c);
        }
    }
    if in_num {
        out.last_mut().unwrap().1 = num;
    }
    out.push((text, 0));
    out
}

#[cfg(test)]
mod shard_tests {
    use super::*;

    #[test]
    fn shards() {
        assert_eq!(shard_of("Swift-Qwen4-35B-A3B-Q8_K_XL-00001-of-00002.gguf"), Some((1, 2)));
        assert_eq!(shard_of("Model-00002-of-00006.GGUF"), Some((2, 6)));
        assert_eq!(shard_of("Qwen3.5-4B-UD-Q8_K_XL.gguf"), None);
        assert_eq!(shard_of("mmproj-BF16.gguf"), None);
    }

    fn head(kv: &[(&str, &str)]) -> Vec<u8> {
        let mut h = b"GGUF".to_vec();
        h.extend(3u32.to_le_bytes());
        h.extend(0u64.to_le_bytes());
        h.extend((kv.len() as u64).to_le_bytes());
        for (k, v) in kv {
            h.extend((k.len() as u64).to_le_bytes());
            h.extend(k.as_bytes());
            h.extend(8u32.to_le_bytes());
            h.extend((v.len() as u64).to_le_bytes());
            h.extend(v.as_bytes());
        }
        h
    }

    #[test]
    fn gemma_is_an_agent_model_with_its_drafter_and_takes_a_lora() {
        let d = std::env::temp_dir().join(format!("air-gemma-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("gemma-4-E4B-it-Q8_0.gguf"), head(&[("general.architecture", "gemma4"), ("general.name", "G")])).unwrap();
        std::fs::write(d.join("mmproj-BF16.gguf"), head(&[("general.architecture", "clip")])).unwrap();
        std::fs::write(d.join("mtp-gemma-4-E4B-it.gguf"), head(&[("general.architecture", "gemma4-assistant")])).unwrap();
        std::fs::write(d.join("adapter.gguf"), head(&[("general.type", "adapter"), ("general.architecture", "gemma4")])).unwrap();
        std::fs::write(d.join("other.gguf"), head(&[("general.type", "adapter"), ("general.architecture", "qwen4exp")])).unwrap();
        let found = scan(&[d.clone()]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].arch, GEMMA4);
        assert!(found[0].usable(), "a Gemma 4 with its mmproj is an agent model");
        assert_eq!(gemma_mtp(&found[0].path), Some(d.join("mtp-gemma-4-E4B-it.gguf")));
        assert!(check_lora(&d.join("adapter.gguf"), &found[0]).is_ok());
        assert!(check_lora(&d.join("other.gguf"), &found[0]).unwrap_err().contains("qwen4exp"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn adapters_are_listed_as_loras_and_never_as_models() {
        let d = std::env::temp_dir().join(format!("air-loras-{}", std::process::id()));
        let step = d.join("run-a/checkpoint-250");
        std::fs::create_dir_all(&step).unwrap();
        std::fs::write(step.join("adapter.gguf"), head(&[("general.type", "adapter"), ("general.architecture", "qwen4exp")])).unwrap();
        std::fs::write(d.join("run-a/model.gguf"), head(&[("general.architecture", "qwen4exp"), ("general.name", "M")])).unwrap();
        std::fs::write(d.join("mine.gguf"), head(&[("general.type", "adapter"), ("general.architecture", "gemma4")])).unwrap();
        let loras = scan_loras(&[d.clone()]);
        let labels: Vec<String> = loras.iter().map(|m| lora_label(&m.path)).collect();
        assert_eq!(labels.len(), 2, "{labels:?}");
        assert!(labels.contains(&"run-a/checkpoint-250".to_string()) && labels.contains(&"mine".to_string()), "{labels:?}");
        assert!(loras.iter().any(|m| m.arch == "gemma4"));
        // the same folder searched for models: only the model
        let models = scan(&[d.join("run-a")]);
        assert_eq!(models.len(), 1, "{models:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_split_model_is_listed_once_with_its_whole_size() {
        let d = std::env::temp_dir().join(format!("air-shards-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // a minimal GGUF head: magic, version, 0 tensors, 1 key: general.architecture = qwen4exp
        let mut head = b"GGUF".to_vec();
        head.extend(3u32.to_le_bytes());
        head.extend(0u64.to_le_bytes());
        head.extend(1u64.to_le_bytes());
        let key = b"general.architecture";
        head.extend((key.len() as u64).to_le_bytes());
        head.extend(key);
        head.extend(8u32.to_le_bytes());
        head.extend(8u64.to_le_bytes());
        head.extend(b"qwen4exp");
        let mut f1 = head.clone();
        f1.extend(vec![0u8; 1000]);
        std::fs::write(d.join("M-00001-of-00002.gguf"), &f1).unwrap();
        std::fs::write(d.join("M-00002-of-00002.gguf"), vec![0u8; 500]).unwrap();
        std::fs::write(d.join("mmproj-BF16.gguf"), &head).unwrap();
        std::fs::write(d.join("mtp-M-Q8_0.gguf"), &head).unwrap();
        let found = scan(&[d.clone()]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].usable());
        assert_eq!(found[0].label(), "M");
        assert_eq!(found[0].bytes, f1.len() as u64 + 500);
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// the number of layers of a model (`<arch>.block_count` in its header), read past the identity keys
pub fn block_count(path: &Path, arch: &str) -> Option<u32> {
    let mut r = BufReader::new(File::open(path).ok()?);
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic).ok()?;
    if &magic != b"GGUF" {
        return None;
    }
    let _version = u32le(&mut r).ok()?;
    let _tensors = u64le(&mut r).ok()?;
    let kvs = u64le(&mut r).ok()?;
    let want = format!("{arch}.block_count");
    for _ in 0..kvs.min(4096) {
        let key = string(&mut r).ok()?;
        let ty = u32le(&mut r).ok()?;
        if key == want && (ty == 4 || ty == 5) {
            return u32le(&mut r).ok();
        }
        skip_value(&mut r, ty).ok()?;
    }
    None
}

/// The multi-token-prediction drafter of a Gemma 4 model: the `mtp-*.gguf` (architecture `gemma4-assistant`) in its folder
pub fn gemma_mtp(model: &Path) -> Option<PathBuf> {
    let dir = model.parent()?;
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| {
        p.file_name().map(|n| n.to_string_lossy().to_lowercase()).is_some_and(|n| n.starts_with("mtp") && n.ends_with(".gguf"))
    }).collect();
    found.sort();
    found.into_iter().find(|p| probe(p).is_some_and(|i| i.arch == "gemma4-assistant"))
}

/// Whether the model file carries its own draft layer (MTP): the tensors `blk.N.nextn.*` are named in the header at the
/// start of the file (the first shard of a split model).
pub fn has_embedded_mtp(path: &Path) -> bool {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mut head = Vec::new();
    // tensor names sit in the header, a few MiB at most
    if file.take(64 << 20).read_to_end(&mut head).is_err() {
        return false;
    }
    head.windows(11).any(|w| w == b".nextn.enor") || head.windows(12).any(|w| w == b".nextn.eh_pr")
}
