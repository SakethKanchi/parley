//! Starts Parley in the tray when the user logs in.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{Location, is_enabled, location, set_enabled};
#[cfg(target_os = "linux")]
pub(super) use linux::{quote_executable, write_atomic};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Location, is_enabled, location, set_enabled};
