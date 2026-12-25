//! macOS: input that is delivered to one app without moving the user's cursor.
//!
//! `CGEventPostToPid` sends a synthetic mouse event straight to a process. It does not go through
//! the HID system, so the visible cursor stays where the user left it. The event source is
//! `Private`, so it does not mix with the user's real button state either.
//! Needs the Accessibility permission (System Settings > Privacy & Security). Limits: the target
//! app must be willing to take a click while it is in the background; some apps (and anything that
//! reads the real cursor position) ignore it. Reports say Chromium-based browsers ignore plain
//! posted mouse events for web content, so prefer the Accessibility API (`AXPress`) there.
//!
//! The overlay is an NSWindow (borderless, clear, level above `.screenSaver`-free
//! `.statusBar`, `ignoresMouseEvents = true`, `collectionBehavior = canJoinAllSpaces |
//! fullScreenAuxiliary | stationary`); in a
//! Tauri app that is `transparent + always_on_top + set_ignore_cursor_events(true)` with
//! `macOSPrivateApi` enabled. See docs/DESKTOP_PRESENCE.md.
//! The companion needs a window of its own, so that the model's pictures can leave it out and still show the cursor, the text boxes and the
//! drawings: list that window in `SCContentFilter(display:excludingWindows:)` when the capture is written
//! (ScreenCaptureKit). `sharingType = .none` is not enough: developers report that ScreenCaptureKit ignores it since macOS 15.
//! Compile-checked from Linux only. Not run on a Mac yet.
use crate::input::AgentInput;
use core_graphics::{
    event::{CGEvent, CGEventType, CGMouseButton},
    event_source::{CGEventSource, CGEventSourceStateID},
    geometry::CGPoint,
};

pub struct PidMouse {
    pid: libc::pid_t,
}

impl PidMouse {
    /// `pid` is the app that owns the window under the target point
    /// (CGWindowListCopyWindowInfo gives it, front to back).
    pub fn new(pid: i32) -> Self {
        Self { pid }
    }

    fn post(&self, kind: CGEventType, x: f32, y: f32) {
        let Ok(src) = CGEventSource::new(CGEventSourceStateID::Private) else { return };
        if let Ok(ev) = CGEvent::new_mouse_event(src, kind, CGPoint::new(x as f64, y as f64), CGMouseButton::Left) {
            ev.post_to_pid(self.pid);
        }
    }
}

impl AgentInput for PidMouse {
    fn name(&self) -> &'static str {
        "macos-post-to-pid"
    }
    fn down(&mut self, x: f32, y: f32) {
        self.post(CGEventType::LeftMouseDown, x, y);
    }
    fn motion(&mut self, x: f32, y: f32) {
        self.post(CGEventType::LeftMouseDragged, x, y);
    }
    fn up(&mut self, x: f32, y: f32) {
        self.post(CGEventType::LeftMouseUp, x, y);
    }
}
