use std::{
    fs::OpenOptions,
    io::{self, Write},
    path::Path,
    time::Duration,
};

use tokio::{
    io::AsyncReadExt,
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    runtime::Handle,
    task::JoinHandle,
    time::timeout,
};

use super::ACTIVATE;

/// All pipe instances are busy: the running app is between two connections.
const ERROR_PIPE_BUSY: i32 = 231;

pub fn activate_running(data_dir: &Path) -> bool {
    match OpenOptions::new().write(true).open(pipe_name(data_dir)) {
        Ok(mut pipe) => pipe.write_all(ACTIVATE).is_ok(),
        Err(error) => error.raw_os_error() == Some(ERROR_PIPE_BUSY),
    }
}

pub struct Listener {
    task: JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Serve while holding the bot lock, on a Tokio runtime with I/O and timers enabled.
pub fn listen(data_dir: &Path, on_activate: impl Fn() + Send + 'static) -> io::Result<Listener> {
    let runtime = Handle::try_current().map_err(io::Error::other)?;
    let name = pipe_name(data_dir);
    let _runtime = runtime.enter();
    // The first instance claims the name, so a second app cannot serve the same pipe.
    let mut server = create_server(&name, true)?;
    let task = runtime.spawn(async move {
        while server.connect().await.is_ok() {
            let mut client = match create_server(&name, false) {
                Ok(next) => std::mem::replace(&mut server, next),
                Err(_) => break,
            };
            let mut command = [0; ACTIVATE.len()];
            if timeout(Duration::from_secs(1), client.read_exact(&mut command))
                .await
                .is_ok_and(|result| result.is_ok())
                && &command == ACTIVATE
            {
                on_activate();
            }
        }
    });
    Ok(Listener { task })
}

fn create_server(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    ServerOptions::new()
        .first_pipe_instance(first)
        .reject_remote_clients(true)
        .create(name)
}

/// The pipe for one data folder. FNV-1a is stable across Rust versions, so an older
/// running build and a newer launch agree on the name.
fn pipe_name(data_dir: &Path) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in data_dir.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!(r"\\.\pipe\parley-desktop-{hash:016x}")
}

#[cfg(test)]
mod tests {
    use std::{
        path::Path,
        sync::{LazyLock, mpsc},
        time::Duration,
    };

    use super::{activate_running, listen, pipe_name};

    static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap()
    });

    #[test]
    fn the_pipe_name_is_stable_per_data_folder() {
        let a = pipe_name(Path::new(r"C:\Users\Me\AppData\Local\parley"));
        assert_eq!(a, pipe_name(Path::new(r"C:\Users\Me\AppData\Local\parley")));
        assert_ne!(a, pipe_name(Path::new(r"D:\parley")));
        assert!(a.starts_with(r"\\.\pipe\parley-desktop-"));
    }

    #[test]
    fn sends_activation_to_the_running_instance_twice() {
        let dir = Path::new(r"C:\parley-instance-test\activation");
        let _enter = RUNTIME.enter();
        let (send, receive) = mpsc::channel();
        let _listener = listen(dir, move || send.send(()).unwrap()).unwrap();

        for _ in 0..2 {
            assert!(activate_running(dir));
            receive.recv_timeout(Duration::from_secs(2)).unwrap();
        }
    }

    #[test]
    fn a_second_listener_on_the_same_folder_fails() {
        let dir = Path::new(r"C:\parley-instance-test\second");
        let _enter = RUNTIME.enter();
        let _first = listen(dir, || {}).unwrap();

        assert!(listen(dir, || {}).is_err());
    }

    #[test]
    fn nothing_answers_after_the_listener_is_dropped() {
        let dir = Path::new(r"C:\parley-instance-test\dropped");
        let _enter = RUNTIME.enter();
        drop(listen(dir, || {}).unwrap());

        // The aborted task drops the pipe on a runtime thread.
        std::thread::sleep(Duration::from_millis(200));
        assert!(!activate_running(dir));
    }
}
