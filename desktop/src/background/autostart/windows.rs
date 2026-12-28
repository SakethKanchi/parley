use std::{io, path::Path};

use windows_registry::CURRENT_USER;

const VALUE: &str = "Parley";

/// A registry key under `HKEY_CURRENT_USER`.
pub type Location = String;

/// The per-user Run key, which Windows reads at sign-in.
pub fn location() -> Option<Location> {
    Some(r"Software\Microsoft\Windows\CurrentVersion\Run".to_owned())
}

/// Whether the Parley Run value exists.
pub fn is_enabled(key: &str) -> bool {
    CURRENT_USER
        .open(key)
        .and_then(|key| key.get_string(VALUE))
        .is_ok()
}

/// Writes or removes the Parley Run value.
pub fn set_enabled(key: &str, exe: &Path, on: bool) -> io::Result<()> {
    if !on {
        return match CURRENT_USER
            .options()
            .write()
            .open(key)
            .and_then(|key| key.remove_value(VALUE))
            .map_err(io::Error::from)
        {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
    let command = command(exe)?;
    CURRENT_USER.create(key)?.set_string(VALUE, command)?;
    Ok(())
}

fn command(exe: &Path) -> io::Result<String> {
    // Windows paths cannot contain quotes, so plain quoting keeps spaces intact.
    let exe = exe.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "This executable path cannot be used to start Parley at sign-in.",
        )
    })?;
    Ok(format!("\"{exe}\" --background"))
}

#[cfg(test)]
mod tests {
    use std::{
        path::Path,
        sync::atomic::{AtomicU32, Ordering},
    };

    use windows_registry::CURRENT_USER;

    use super::{VALUE, command, is_enabled, set_enabled};

    /// A throwaway key, so tests never touch the real Run key.
    struct TestKey(String);

    impl TestKey {
        fn new() -> Self {
            // The Windows clock is too coarse to tell parallel tests apart.
            static NEXT: AtomicU32 = AtomicU32::new(0);
            Self(format!(
                r"Software\Parley-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ))
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            let _ = CURRENT_USER.remove_tree(&self.0);
        }
    }

    #[test]
    fn the_command_quotes_a_path_with_spaces_and_starts_in_the_tray() {
        assert_eq!(
            command(Path::new(r"C:\Users\Me\Parley App\parley-desktop.exe")).unwrap(),
            r#""C:\Users\Me\Parley App\parley-desktop.exe" --background"#
        );
    }

    #[test]
    fn enabling_writes_the_run_value_and_disabling_removes_it() {
        let key = TestKey::new();
        assert!(!is_enabled(&key.0));

        set_enabled(&key.0, Path::new(r"C:\Apps\parley-desktop.exe"), true).unwrap();

        assert!(is_enabled(&key.0));
        assert_eq!(
            CURRENT_USER
                .open(&key.0)
                .unwrap()
                .get_string(VALUE)
                .unwrap(),
            r#""C:\Apps\parley-desktop.exe" --background"#
        );

        set_enabled(&key.0, Path::new(r"C:\Apps\parley-desktop.exe"), false).unwrap();
        assert!(!is_enabled(&key.0));
    }

    #[test]
    fn disabling_without_a_value_succeeds() {
        let key = TestKey::new();
        CURRENT_USER.create(&key.0).unwrap();

        set_enabled(&key.0, Path::new(r"C:\Apps\parley-desktop.exe"), false).unwrap();

        assert!(!is_enabled(&key.0));
    }
}
