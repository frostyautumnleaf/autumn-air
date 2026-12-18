//! The one interface every platform's input driver implements.
//!
//! The agent cursor is a picture; this is how the matching real click reaches the real desktop
//! without borrowing the user's pointer. Coordinates are global desktop pixels (logical on
//! Wayland/macOS, physical on Windows with per-monitor DPI awareness).
pub trait AgentInput {
    fn name(&self) -> &'static str;
    fn down(&mut self, x: f32, y: f32);
    fn motion(&mut self, x: f32, y: f32);
    fn up(&mut self, x: f32, y: f32);
}
