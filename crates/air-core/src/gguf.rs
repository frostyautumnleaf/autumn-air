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
pub const AGENT_ARCHS: &[&str] = &["qwen35", "qwen35moe"];

impl ModelInfo {
    pub fn usable(&self) -> bool {
        AGENT_ARCHS.contains(&self.arch.as_str()) && self.mmproj.is_some()
    }
    pub fn label(&self) -> String {
        let f = self.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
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
    Some(ModelInfo { path: path.to_path_buf(), arch, name, mmproj, bytes })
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
            if !n.ends_with(".gguf") || n.starts_with("mmproj") || !seen.insert(p.clone()) {
                continue;
            }
            if let Some(m) = probe(&p) {
                out.push(m);
            }
        }
    }
    out
}
