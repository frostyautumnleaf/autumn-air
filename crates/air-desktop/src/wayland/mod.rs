pub mod caps;
pub mod capture;
pub mod host;
pub mod inject;
pub mod input;
pub mod overlay;
pub mod probe;
#[cfg(feature = "portal")]
mod kwin;
#[cfg(feature = "portal")]
pub mod portal;

use crate::frames::{CaptureHandle, EncodeCfg};
use air_core::feed::{Clock, Feed};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The companion's window is left out of the capture that runs now (see `kwin`).
static COMPANION_HIDDEN: AtomicBool = AtomicBool::new(false);

pub fn companion_hidden() -> bool {
    COMPANION_HIDDEN.load(Ordering::Relaxed)
}

/// Watch the screen the way this desktop allows: wlr-screencopy (sway, Hyprland, ...) or else the
/// screen sharing portal with PipeWire (KDE Plasma, GNOME).
/// `monitor` and `origin` (its top-left corner on the desktop) say which screen; the portal lets the user pick, so it
/// only checks afterwards that the picked screen is that one.
pub fn start_capture(monitor: &str, origin: (i32, i32), fps: u32, cfg: EncodeCfg, clock: Clock, feed: Arc<Feed>, token_file: std::path::PathBuf) -> Result<CaptureHandle, String> {
    if capture::available() {
        log::warn!("this compositor cannot leave a window out of a screen capture: the companion stays in the agent's pictures");
        return Ok(capture::start(monitor.to_string(), fps, cfg, clock, feed));
    }
    #[cfg(feature = "portal")]
    {
        return Ok(portal::start(fps, cfg, clock, feed, token_file, Some((monitor.to_string(), origin))));
    }
    #[allow(unreachable_code)]
    {
        let _ = (token_file, origin);
        Err("this desktop gives no direct screen capture and Autumn Air was built without the screen sharing portal (feature \"portal\")".into())
    }
}
