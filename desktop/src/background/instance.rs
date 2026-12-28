//! One Parley per data folder: a second launch asks the running app to open its window.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{Listener, activate_running, listen};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Listener, activate_running, listen};

/// What a second launch sends; anything else is ignored.
const ACTIVATE: &[u8; 9] = b"activate\n";
