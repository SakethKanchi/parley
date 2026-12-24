use std::{
    env,
    fs::{self, DirBuilder},
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

use super::unix::write_atomic;

const LABEL: &str = "io.github.sakethkanchi.parley";
const PLIST: &str = "io.github.sakethkanchi.parley.plist";

/// The LaunchAgents directory, which launchd reads at login.
pub type Location = PathBuf;

/// `$HOME/Library/LaunchAgents`.
pub fn location() -> Option<Location> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .map(|home| home.join("Library/LaunchAgents"))
}

/// Whether the Parley launch agent exists.
pub fn is_enabled(dir: &Path) -> bool {
    dir.join(PLIST).is_file()
}

/// Installs or removes the Parley launch agent.
pub fn set_enabled(dir: &Path, exe: &Path, on: bool) -> io::Result<()> {
    if !on {
        return match fs::remove_file(dir.join(PLIST)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
    let exe = exe.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "This executable path cannot be used to start Parley at login.",
        )
    })?;
    DirBuilder::new().recursive(true).mode(0o755).create(dir)?;
    write_atomic(dir, PLIST, plist(exe).as_bytes())
}

fn plist(exe: &str) -> String {
    let mut escaped = String::with_capacity(exe.len());
    for ch in exe.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            ch => escaped.push(ch),
        }
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{escaped}</string>
		<string>--background</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Interactive</string>
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicUsize, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::{PLIST, is_enabled, set_enabled};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            // macOS clocks tick in microseconds, so parallel tests can read the same time.
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "parley-launch-agent-test-{}-{nonce}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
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
    fn enabling_writes_an_agent_that_starts_this_app_in_the_menu_bar() {
        let tmp = TempDir::new();
        let dir = tmp.0.join("LaunchAgents");
        assert!(!is_enabled(&dir));

        set_enabled(
            &dir,
            Path::new("/Applications/Parley & Co.app/Contents/MacOS/parley-desktop"),
            true,
        )
        .unwrap();

        assert!(is_enabled(&dir));
        let plist = fs::read_to_string(dir.join(PLIST)).unwrap();
        assert!(plist.contains(
            "<array>\n\t\t<string>/Applications/Parley &amp; Co.app/Contents/MacOS/parley-desktop</string>\n\t\t<string>--background</string>\n\t</array>"
        ));
        assert!(plist.contains("<key>RunAtLoad</key>\n\t<true/>"));
    }

    #[test]
    fn disabling_removes_the_agent() {
        let dir = TempDir::new();
        set_enabled(&dir.0, Path::new("/Applications/Parley.app/x"), true).unwrap();

        set_enabled(&dir.0, Path::new("/Applications/Parley.app/x"), false).unwrap();

        assert!(!is_enabled(&dir.0));
    }

    #[test]
    fn disabling_without_an_agent_succeeds_without_creating_a_directory() {
        let tmp = TempDir::new();
        let dir = tmp.0.join("LaunchAgents");

        set_enabled(&dir, Path::new("/Applications/Parley.app/x"), false).unwrap();

        assert!(!dir.exists());
    }
}
