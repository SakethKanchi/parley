//! Starts Parley in the tray when the user logs in.

#[cfg(unix)]
mod unix;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{Location, is_enabled, location, set_enabled};
#[cfg(target_os = "linux")]
pub(super) use {linux::quote_executable, unix::write_atomic};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{Location, is_enabled, location, set_enabled};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Location, is_enabled, location, set_enabled};
