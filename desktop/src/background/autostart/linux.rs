use std::{
    env,
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const ENTRY: &str = "parley-desktop.desktop";

/// The autostart directory.
pub type Location = PathBuf;

/// `$XDG_CONFIG_HOME/autostart`, falling back to `$HOME/.config/autostart`.
pub fn location() -> Option<Location> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .map(|home| home.join(".config"))
        })
        .map(|config| config.join("autostart"))
}

/// Whether the Parley autostart file exists.
pub fn is_enabled(dir: &Path) -> bool {
    dir.join(ENTRY).is_file()
}

/// Installs or removes the Parley autostart file.
pub fn set_enabled(dir: &Path, exe: &Path, on: bool) -> io::Result<()> {
    let entry = dir.join(ENTRY);
    if !on {
        return match fs::remove_file(entry) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }

    let exe = quote_executable(exe)?;
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let entry = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Parley\n\
         Comment=Record Discord voice meetings and read the notes\n\
         Exec=\"{exe}\" --background\n\
         Icon=parley-desktop\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n"
    );
    write_atomic(dir, ENTRY, entry.as_bytes())
}

/// Replaces `dir/name` through a temporary file, so readers never see a partial file.
pub(in crate::background) fn write_atomic(
    dir: &Path,
    name: &str,
    contents: &[u8],
) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (temporary, mut file) = loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".parley-desktop-{}-{id}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            result => break (path, result?),
        }
    };

    let result = file.write_all(contents);
    drop(file);
    let result = result.and_then(|()| fs::rename(&temporary, dir.join(name)));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub(in crate::background) fn quote_executable(exe: &Path) -> io::Result<String> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "This executable path cannot be used in a desktop entry.",
        )
    };
    let exe = exe.to_str().ok_or_else(invalid)?;
    let mut quoted = String::with_capacity(exe.len());
    // Desktop entries unescape string values before parsing Exec's quoted arguments.
    for ch in exe.chars() {
        match ch {
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '$' | '`' => {
                quoted.push_str(r"\\");
                quoted.push(ch);
            }
            '%' => quoted.push_str("%%"),
            '\n' => quoted.push_str(r"\n"),
            '\r' => quoted.push_str(r"\r"),
            '\t' => quoted.push_str(r"\t"),
            ch if ch == '=' || ch.is_control() => return Err(invalid()),
            ch => quoted.push(ch),
        }
    }
    Ok(quoted)
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::Read,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::{is_enabled, set_enabled};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "parley-autostart-test-{}-{nonce}",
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
    fn enabling_creates_the_directory_and_writes_the_desktop_entry() {
        let tmp = TempDir::new();
        let dir = tmp.0.join("autostart");
        assert!(!is_enabled(&dir));

        set_enabled(&dir, Path::new("/opt/Parley App/parley-desktop"), true).unwrap();

        assert!(is_enabled(&dir));
        assert_eq!(
            fs::read_to_string(dir.join("parley-desktop.desktop")).unwrap(),
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Parley\n\
             Comment=Record Discord voice meetings and read the notes\n\
             Exec=\"/opt/Parley App/parley-desktop\" --background\n\
             Icon=parley-desktop\n\
             Terminal=false\n\
             X-GNOME-Autostart-enabled=true\n"
        );
    }

    #[test]
    fn disabling_removes_an_entry_written_outside_the_app() {
        let dir = TempDir::new();
        let entry = dir.0.join("parley-desktop.desktop");
        fs::write(&entry, "[Desktop Entry]\n").unwrap();
        assert!(is_enabled(&dir.0));

        set_enabled(&dir.0, Path::new("/opt/parley-desktop"), false).unwrap();

        assert!(!entry.exists());
        assert!(!is_enabled(&dir.0));
    }

    #[test]
    fn disabling_without_an_entry_succeeds_without_creating_a_directory() {
        let tmp = TempDir::new();
        let dir = tmp.0.join("autostart");

        set_enabled(&dir, Path::new("/opt/parley-desktop"), false).unwrap();

        assert!(!dir.exists());
    }

    #[test]
    fn enabling_replaces_the_old_file_and_escapes_exec_metacharacters() {
        let dir = TempDir::new();
        let entry = dir.0.join("parley-desktop.desktop");
        fs::write(&entry, "old entry").unwrap();
        let mut previous_entry = fs::File::open(&entry).unwrap();

        set_enabled(&dir.0, Path::new("/opt/a\"b\\c$d`e%f\nparley"), true).unwrap();

        let rewritten = fs::read_to_string(entry).unwrap();
        let exec = rewritten.lines().find(|line| line.starts_with("Exec="));
        assert_eq!(
            exec,
            Some(r#"Exec="/opt/a\\"b\\\\c\\$d\\`e%%f\nparley" --background"#)
        );
        let mut previous_contents = String::new();
        previous_entry
            .read_to_string(&mut previous_contents)
            .unwrap();
        assert_eq!(previous_contents, "old entry");
    }
}
