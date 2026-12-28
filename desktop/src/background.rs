use std::{ffi::OsString, io, path::PathBuf};

pub mod autostart;
pub mod instance;
#[cfg(target_os = "linux")]
pub mod launcher;
pub mod tray;

/// The path that menu and autostart entries should launch. Inside an AppImage the
/// binary runs from a temporary mount, so the AppImage file (`$APPIMAGE`) is used.
pub fn launch_path(
    appimage: Option<OsString>,
    current_exe: io::Result<PathBuf>,
) -> io::Result<PathBuf> {
    match appimage.map(PathBuf::from) {
        Some(path) if path.is_absolute() => Ok(path),
        _ => current_exe,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        ffi::OsString,
        io,
        path::{Path, PathBuf},
    };

    use super::launch_path;

    #[cfg(unix)]
    #[test]
    fn launch_path_prefers_the_appimage_file_over_its_temporary_mount() {
        let path = launch_path(
            Some(OsString::from(
                "/home/me/Apps/parley-desktop-x86_64.AppImage",
            )),
            Ok(PathBuf::from("/tmp/.mount_parleyX/usr/bin/parley-desktop")),
        )
        .unwrap();

        assert_eq!(
            path,
            Path::new("/home/me/Apps/parley-desktop-x86_64.AppImage")
        );
    }

    #[test]
    fn launch_path_ignores_an_empty_or_relative_appimage_value() {
        for appimage in [
            None,
            Some(OsString::new()),
            Some(OsString::from("parley.AppImage")),
        ] {
            let path = launch_path(appimage, Ok(PathBuf::from("/opt/parley-desktop"))).unwrap();
            assert_eq!(path, Path::new("/opt/parley-desktop"));
        }
        assert!(launch_path(None, Err(io::Error::other("no exe"))).is_err());
    }
}
