//! The little of a GGUF file the program needs: what architecture it is, its name, and whether a
//! vision projector sits beside it. Reads the header's key/value table only.
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct ModelInfo {
    pub path: PathBuf,
    pub arch: String,
    pub name: String,
    /// `mmproj*.gguf` in the same folder (Strata's vision reader needs it to read video)
    pub mmproj: Option<PathBuf>,
    pub bytes: u64,
}

/// architectures Strata's Qwen3.5 / Qwen3.6 engine runs (video reading needs a projector next to the file)
pub const AGENT_ARCHS: &[&str] = &["qwen35", "qwen35moe", QWEN4];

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
    let (mut arch, mut name) = (String::new(), String::new());
    for _ in 0..kvs.min(4096) {
        let key = string(&mut r).ok()?;
        let ty = u32le(&mut r).ok()?;
        if ty == 8 && (key == "general.architecture" || key == "general.name") {
            let v = string(&mut r).ok()?;
            if key == "general.architecture" { arch = v } else { name = v }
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
    Some(ModelInfo { path: path.to_path_buf(), arch, name, mmproj, bytes })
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
                out.push(m);
            }
        }
    }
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
