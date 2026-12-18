//! How the agent acts on the real desktop: the Director's `Host`.
use air_core::director::Host;
use air_core::tools::Button;
use air_core::world::P;
use air_desktop::frames::{CaptureShared, save_crop};
use air_desktop::wayland::inject::Injector;
use std::path::PathBuf;
use std::sync::Arc;

pub struct Desk {
    pub inj: Option<Box<dyn Injector>>,
    /// the user's switch (settings, --no-input)
    pub allow: bool,
    pub shared: Option<Arc<CaptureShared>>,
    /// the monitor in desktop pixels
    pub origin: (f32, f32),
    pub size: (f32, f32),
    pub shots: PathBuf,
    /// set while a screenshot is taken: the overlay draws nothing
    pub hidden: bool,
}

impl Desk {
    pub fn new(shots: PathBuf) -> Desk {
        Desk { inj: None, allow: true, shared: None, origin: (0.0, 0.0), size: (1920.0, 1080.0), shots, hidden: false }
    }
}

impl Host for Desk {
    fn input_allowed(&self) -> bool {
        self.allow && self.inj.is_some()
    }
    fn right_button_native(&self) -> bool {
        self.inj.as_ref().map(|i| i.right_native()).unwrap_or(true)
    }
    fn pointer_down(&mut self, p: P, b: Button) {
        if let (true, Some(i)) = (self.allow, self.inj.as_mut()) {
            i.down(p.0, p.1, b == Button::Right);
        }
    }
    fn pointer_move(&mut self, p: P) {
        if let (true, Some(i)) = (self.allow, self.inj.as_mut()) {
            i.motion(p.0, p.1);
        }
    }
    fn pointer_up(&mut self, p: P, b: Button) {
        if let (true, Some(i)) = (self.allow, self.inj.as_mut()) {
            i.up(p.0, p.1, b == Button::Right);
        }
    }
    fn type_text(&mut self, s: &str) -> Result<(), String> {
        if !self.allow {
            return Err("typing is turned off in the settings".into());
        }
        let i = self.inj.as_mut().ok_or("this desktop gives no way to type")?;
        for c in s.chars() {
            i.type_char(c)?;
        }
        Ok(())
    }
    fn press_enter(&mut self) -> Result<(), String> {
        if !self.allow {
            return Err("typing is turned off in the settings".into());
        }
        let i = self.inj.as_mut().ok_or("this desktop gives no way to type")?;
        i.type_char('\n')
    }
    fn clean_view(&mut self, hidden: bool) {
        self.hidden = hidden;
    }
    fn screenshot(&mut self, r: (f32, f32, f32, f32), stem: &str) -> Result<String, String> {
        let shared = self.shared.as_ref().ok_or("the screen is not being captured")?;
        let raw = shared.latest.lock().unwrap();
        if raw.w == 0 {
            return Err("no screen picture has been captured yet".into());
        }
        let k = raw.w as f32 / self.size.0.max(1.0);
        let (x, y) = (((r.0 - self.origin.0) * k).max(0.0) as u32, ((r.1 - self.origin.1) * k).max(0.0) as u32);
        let (w, h) = ((r.2 * k).max(1.0) as u32, (r.3 * k).max(1.0) as u32);
        let safe: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(40).collect();
        let name = format!("{}_{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S"), if safe.is_empty() { "screenshot".into() } else { safe });
        std::fs::create_dir_all(&self.shots).map_err(|e| e.to_string())?;
        let path = self.shots.join(name);
        save_crop(&raw, x, y, w, h, &path)?;
        Ok(path.display().to_string())
    }
}
