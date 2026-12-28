use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use super::autostart::{quote_executable, write_atomic};

const ENTRY: &str = include_str!("../../packaging/linux/parley-desktop.desktop");
const ICON: &[u8] = include_bytes!("../../../crates/web-api/assets/icon.svg");

/// `$XDG_DATA_HOME`, falling back to `$HOME/.local/share`.
pub fn data_home() -> Option<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .map(|home| home.join(".local/share"))
        })
}

/// Writes the app menu entry and icon for this executable. Wayland shells find a
/// window's icon through the entry named after its app_id, so a downloaded binary
/// shows no icon until these files exist.
pub fn install(data_home: &Path, exe: &Path) -> io::Result<()> {
    let exec = format!("Exec=\"{}\"\n", quote_executable(exe)?);
    let entry = ENTRY.replace("Exec=parley-desktop\n", &exec);
    write_if_changed(
        &data_home.join("applications"),
        "parley-desktop.desktop",
        entry.as_bytes(),
    )?;
    write_if_changed(
        &data_home.join("icons/hicolor/scalable/apps"),
        "parley-desktop.svg",
        ICON,
    )
}

fn write_if_changed(dir: &Path, name: &str, contents: &[u8]) -> io::Result<()> {
    if fs::read(dir.join(name)).is_ok_and(|old| old == contents) {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    write_atomic(dir, name, contents)
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::{ICON, install};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "parley-launcher-test-{}-{nonce}",
                std::process::id()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn install_writes_an_entry_that_launches_this_executable_and_the_icon() {
        let home = TempDir::new();

        install(&home.0, Path::new("/opt/Parley App/parley-desktop")).unwrap();

        let entry = fs::read_to_string(home.0.join("applications/parley-desktop.desktop")).unwrap();
        let exec: Vec<_> = entry
            .lines()
            .filter(|line| line.starts_with("Exec="))
            .collect();
        assert_eq!(exec, [r#"Exec="/opt/Parley App/parley-desktop""#]);
        assert!(entry.contains("\nIcon=parley-desktop\n"));
        assert!(entry.contains("\nStartupWMClass=parley-desktop\n"));
        assert_eq!(
            fs::read(
                home.0
                    .join("icons/hicolor/scalable/apps/parley-desktop.svg")
            )
            .unwrap(),
            ICON
        );
    }

    #[test]
    fn install_replaces_an_entry_for_a_moved_executable() {
        let home = TempDir::new();
        install(&home.0, Path::new("/old/parley-desktop")).unwrap();

        install(&home.0, Path::new("/new/parley-desktop")).unwrap();

        let entry = fs::read_to_string(home.0.join("applications/parley-desktop.desktop")).unwrap();
        assert!(entry.contains("\nExec=\"/new/parley-desktop\"\n"));
        assert!(!entry.contains("/old/"));
    }
}
