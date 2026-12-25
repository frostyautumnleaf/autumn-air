//! How the agent acts on the real desktop: the Director's `Host`.
use air_core::director::{Host, Switch};
use air_core::tools::{Button, Chord};
use air_core::world::P;
use air_desktop::frames::{CaptureShared, save_crop};
use air_desktop::wayland::inject::Injector;
use std::path::PathBuf;
use std::sync::Arc;

/// where a change of the working monitor stands
pub enum Move {
    Idle,
    /// asked for, the overlay is not there yet
    Busy,
    /// done: what to tell the agent
    Done(String),
    Failed(String),
}

pub struct Desk {
    /// the monitors, left to right, and the one the agent is on
    pub monitors: Vec<String>,
    pub current: String,
    /// the monitor the host should move to (taken by the next tick)
    pub req: Option<String>,
    pub moving: Move,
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
        Desk { monitors: vec![], current: String::new(), req: None, moving: Move::Idle, inj: None, allow: true, shared: None, origin: (0.0, 0.0), size: (1920.0, 1080.0), shots, hidden: false }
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
    fn scroll(&mut self, p: P, dx: i32, dy: i32) -> Result<(), String> {
        let i = self.inj.as_mut().ok_or("this desktop gives no way to scroll")?;
        i.scroll(p.0, p.1, dx, dy);
        Ok(())
    }
    fn press_keys(&mut self, chord: &Chord) -> Result<(), String> {
        self.inj.as_mut().ok_or("this desktop gives no way to press keys")?.press(chord)
    }
    fn clean_view(&mut self, hidden: bool) {
        self.hidden = hidden;
    }
    fn switch_monitor(&mut self, target: &str) -> Result<Option<String>, String> {
        let n = self.monitors.len();
        if n < 2 {
            return Err("there is only one screen".into());
        }
        let t = target.trim();
        let cur = self.monitors.iter().position(|m| *m == self.current).unwrap_or(0);
        let idx = if t.eq_ignore_ascii_case("next") {
            Some((cur + 1) % n)
        } else if let Ok(k) = t.parse::<usize>() {
            (1..=n).contains(&k).then(|| k - 1)
        } else {
            self.monitors.iter().position(|m| m.eq_ignore_ascii_case(t))
        };
        let list: Vec<String> = self.monitors.iter().enumerate().map(|(i, m)| format!("{} = {}", i + 1, m)).collect();
        let i = idx.ok_or_else(|| format!("there is no screen \"{t}\"; the screens are {}", list.join(", ")))?;
        if i == cur {
            return Ok(None);
        }
        let name = self.monitors[i].clone();
        self.req = Some(name.clone());
        self.moving = Move::Busy;
        Ok(Some(name))
    }
    fn switch_status(&mut self) -> Switch {
        match &self.moving {
            Move::Busy => Switch::Busy,
            Move::Failed(e) => Switch::Failed(e.clone()),
            Move::Done(m) => {
                // nothing to wait for when the screen is not captured at all, or the capture failed
                let picture = self.shared.as_ref().map(|s| s.frames.load(std::sync::atomic::Ordering::Relaxed) > 0 || !s.error.lock().unwrap().is_empty()).unwrap_or(true);
                Switch::Done { message: m.clone(), picture }
            }
            Move::Idle => Switch::Failed("no move to another screen was asked for".into()),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn desk() -> Desk {
        let mut d = Desk::new(std::env::temp_dir());
        d.monitors = vec!["DP-1".into(), "HDMI-A-1".into(), "eDP-1".into()];
        d.current = "HDMI-A-1".into();
        d
    }

    #[test]
    fn a_screen_can_be_named_numbered_or_next() {
        let mut d = desk();
        assert_eq!(d.switch_monitor("hdmi-a-1"), Ok(None), "already there");
        assert_eq!(d.switch_monitor("2"), Ok(None));
        assert_eq!(d.switch_monitor("1"), Ok(Some("DP-1".into())));
        assert_eq!(d.req.take().as_deref(), Some("DP-1"));
        assert_eq!(d.switch_monitor("next"), Ok(Some("eDP-1".into())));
        let e = d.switch_monitor("7").unwrap_err();
        assert!(e.contains("1 = DP-1, 2 = HDMI-A-1, 3 = eDP-1"), "{e}");
        assert!(d.switch_monitor("0").is_err() && d.switch_monitor("left").is_err());
        d.monitors.truncate(1);
        assert_eq!(d.switch_monitor("1").unwrap_err(), "there is only one screen");
    }

    #[test]
    fn the_move_reports_its_stage() {
        let mut d = desk();
        d.switch_monitor("1").unwrap();
        assert_eq!(d.switch_status(), Switch::Busy);
        d.moving = Move::Done("now on DP-1".into());
        assert_eq!(d.switch_status(), Switch::Done { message: "now on DP-1".into(), picture: true }, "no capture: nothing to wait for");
    }
}
