use std::{
    fs,
    io::{self, Write},
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    time::Duration,
};

use tokio::{
    io::AsyncReadExt, net::UnixListener, runtime::Handle, task::JoinHandle, time::timeout,
};

const SOCKET: &str = "desktop.sock";
const ACTIVATE: &[u8; 9] = b"activate\n";

pub fn activate_running(data_dir: &Path) -> bool {
    UnixStream::connect(data_dir.join(SOCKET))
        .and_then(|mut stream| stream.write_all(ACTIVATE))
        .is_ok()
}

pub struct Listener {
    path: PathBuf,
    task: JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
        let _ = fs::remove_file(&self.path);
    }
}

/// Bind while holding the bot lock, on a Tokio runtime with I/O and timers enabled.
pub fn listen(data_dir: &Path, on_activate: impl Fn() + Send + 'static) -> io::Result<Listener> {
    let runtime = Handle::try_current().map_err(io::Error::other)?;
    let path = data_dir.join(SOCKET);
    let socket = match UnixListener::bind(&path) {
        Err(error)
            if error.kind() == io::ErrorKind::AddrInUse
                && path
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.file_type().is_socket())
                && UnixStream::connect(&path)
                    .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused) =>
        {
            fs::remove_file(&path)?;
            UnixListener::bind(&path)?
        }
        result => result?,
    };
    if let Err(error) = fs::set_permissions(&path, fs::Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(&path);
        return Err(error);
    }

    let task = runtime.spawn(async move {
        while let Ok((mut stream, _)) = socket.accept().await {
            let mut command = [0; ACTIVATE.len()];
            while timeout(Duration::from_secs(1), stream.read_exact(&mut command))
                .await
                .is_ok_and(|result| result.is_ok())
                && &command == ACTIVATE
            {
                on_activate();
            }
        }
    });
    Ok(Listener { path, task })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        LazyLock,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };

    static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap()
    });

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "parley-instance-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn sends_activation_to_the_running_instance() {
        let dir = TestDir::new();
        let _enter = RUNTIME.enter();
        let (send, receive) = mpsc::channel();
        let _listener = listen(&dir.0, move || send.send(()).unwrap()).unwrap();

        assert!(activate_running(&dir.0));
        receive.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn replaces_a_stale_socket_and_makes_it_private() {
        let dir = TestDir::new();
        let _enter = RUNTIME.enter();
        let path = dir.0.join("desktop.sock");
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());

        let _listener = listen(&dir.0, || {}).unwrap();
        assert!(activate_running(&dir.0));
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn removes_socket_when_listener_is_dropped() {
        let dir = TestDir::new();
        let _enter = RUNTIME.enter();
        let listener = listen(&dir.0, || {}).unwrap();

        drop(listener);
        assert!(!dir.0.join("desktop.sock").exists());
        assert!(!activate_running(&dir.0));
    }

    #[test]
    fn preserves_a_non_socket_at_the_activation_path() {
        let dir = TestDir::new();
        let _enter = RUNTIME.enter();
        let path = dir.0.join("desktop.sock");
        fs::write(&path, b"keep me").unwrap();

        assert!(listen(&dir.0, || {}).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"keep me");
        fs::remove_file(path).unwrap();
    }
}
