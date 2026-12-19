//! Where everything of Autumn Air lives.
//!
//! One folder, `autumn_air`, in the operating system's config directory (`~/.config/autumn_air` on
//! Linux, `%APPDATA%\autumn_air` on Windows, `~/Library/Application Support/autumn_air` on macOS).
//! Everything the program makes that is not part of the repository is in it, so the program can be
//! deleted and installed again with every setting, model list, screenshot and the history intact.
//! `AUTUMN_AIR_HOME` moves the whole folder (tests use it).
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    pub fn discover() -> Paths {
        if let Some(p) = std::env::var_os("AUTUMN_AIR_HOME") {
            return Paths { root: PathBuf::from(p) };
        }
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        Paths { root: base.join("autumn_air") }
    }
    pub fn at(root: impl Into<PathBuf>) -> Paths {
        Paths { root: root.into() }
    }
    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }
    /// models the user drops here are listed beside the ones in the folders of the settings
    pub fn models(&self) -> PathBuf {
        self.root.join("models")
    }
    /// LoRA adapters the user drops here are listed beside the ones in the folders of the settings
    pub fn loras(&self) -> PathBuf {
        self.root.join("loras")
    }
    pub fn whisper(&self) -> PathBuf {
        self.root.join("whisper")
    }
    pub fn screenshots(&self) -> PathBuf {
        self.root.join("screenshots")
    }
    /// run configs, tokenizer packs and the Strata state home of the backend Autumn Air starts
    pub fn strata(&self) -> PathBuf {
        self.root.join("strata")
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn state(&self) -> PathBuf {
        self.root.join("state")
    }
    pub fn history_file(&self) -> PathBuf {
        self.state().join("history.json")
    }
    pub fn ensure(&self) -> std::io::Result<()> {
        for d in [self.root.clone(), self.models(), self.loras(), self.whisper(), self.screenshots(), self.strata(), self.logs(), self.state()] {
            std::fs::create_dir_all(d)?;
        }
        Ok(())
    }
    pub fn rel<'a>(&self, p: &'a Path) -> &'a Path {
        p.strip_prefix(&self.root).unwrap_or(p)
    }
}
