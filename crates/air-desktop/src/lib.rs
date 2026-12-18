//! Autumn Air desktop presence.
//!
//! Three separate jobs, kept apart on purpose:
//!   1. an overlay that shows the companion and the agent cursor above everything, click-through
//!   2. an agent cursor that is only a picture (it is never the system pointer)
//!   3. input drivers that act on the desktop without taking the user's pointer
//!
//! `sprite` is shared by every platform. The Wayland pieces are in `wayland`.
pub mod frames;
#[cfg(feature = "gpu")]
mod gpujpeg;
#[cfg(feature = "gpu")]
mod gpujpeg_tables;
pub mod input;
pub mod script;
pub mod sprite;

#[cfg(target_os = "linux")]
pub mod wayland;

#[cfg(windows)]
pub mod windows;

#[cfg(target_os = "macos")]
pub mod macos;
