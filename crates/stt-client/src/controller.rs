use std::{
    collections::VecDeque,
    future::pending,
    io,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

use reqwest::{Client, Url};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, sleep, sleep_until, timeout},
};

use crate::{
    SttError, nonempty,
    sidecar::{DEFAULT_URL, http_client},
};

const NO_VENV: &str = "Local sidecar is not installed (no Python venv). See README \"Set up the Python STT sidecar\".";
const EXTERNAL_NOTE: &str = "External sidecar left running (not managed by this process).";
const START_TIMEOUT: &str = "Sidecar did not become healthy in time.";
const WORKER_CLOSED: &str = "Sidecar controller stopped.";
const HEALTH_TIMEOUT: Duration = Duration::from_millis(1500);
const START_WAIT: Duration = Duration::from_secs(60);
const STOP_GRACE: Duration = Duration::from_secs(5);
const HEALTH_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone)]
pub struct SidecarController {
    settings: Arc<Settings>,
    snapshot: Arc<Mutex<Snapshot>>,
    commands: mpsc::UnboundedSender<Control>,
}

struct Settings {
    url: Mutex<String>,
    python: PathBuf,
    python_args: Vec<String>,
    server: PathBuf,
    idle_seconds: f64,
}

impl Settings {
    fn local_url(&self) -> Option<Url> {
        let url = Url::parse(&self.url.lock().unwrap()).ok()?;
        matches!(
            url.host_str(),
            Some("127.0.0.1" | "localhost" | "0.0.0.0" | "::1" | "[::1]")
        )
        .then_some(url)
    }

    fn managed(&self) -> bool {
        self.local_url().is_some() && self.python.exists() && self.server.exists()
    }

    fn unavailable(&self) -> String {
        if self.python.exists() {
            format!(
                "STT_URL ({}) is not local; this sidecar is managed elsewhere.",
                self.url.lock().unwrap()
            )
        } else {
            NO_VENV.to_owned()
        }
    }
}

fn idle_seconds(seconds: Option<&str>) -> f64 {
    nonempty(seconds).map_or(600.0, |seconds| seconds.trim().parse().unwrap_or(0.0))
}

fn idle_duration(seconds: f64) -> Option<Duration> {
    if seconds == 0.0 || seconds.is_nan() {
        return None;
    }
    let millis = seconds * 1000.0;
    // Node clamps nonzero delays outside its timer range to 1 ms.
    let millis = if (1.0..=f64::from(i32::MAX)).contains(&millis) {
        millis as u64
    } else {
        1
    };
    Some(Duration::from_millis(millis))
}

fn bind(url: &Url) -> (&str, u16) {
    let host = if url.host_str() == Some("0.0.0.0") {
        "0.0.0.0"
    } else {
        "127.0.0.1"
    };
    (host, url.port().unwrap_or(8000))
}

type ControlResult = Result<Value, String>;
type Reply = oneshot::Sender<ControlResult>;
type Health = Result<Option<Value>, ()>;

enum Control {
    Start(Reply),
    Stop(Reply),
    SetUrl(String, Reply),
    Acquire(Reply),
    Release,
}

struct Snapshot {
    state: &'static str,
    error: Option<String>,
    external: bool,
    health: Value,
    log: VecDeque<String>,
    #[cfg(test)]
    child_pid: Option<u32>,
}

impl SidecarController {
    /// Resolve the Python installation relative to the repository root.
    pub fn new(repo_root: &Path, stt_url: Option<&str>) -> Result<Self, String> {
        let seconds = std::env::var("STT_IDLE_UNLOAD_SECONDS").ok();
        Self::with_settings(Settings {
            url: Mutex::new(nonempty(stt_url).unwrap_or(DEFAULT_URL).to_owned()),
            python: repo_root.join("stt_sidecar/.venv/bin/python"),
            python_args: Vec::new(),
            server: repo_root.join("stt_sidecar/server.py"),
            idle_seconds: idle_seconds(seconds.as_deref()),
        })
    }

    fn with_settings(settings: Settings) -> Result<Self, String> {
        let settings = Arc::new(settings);
        let snapshot = Arc::new(Mutex::new(Snapshot {
            state: "stopped",
            error: None,
            external: false,
            health: Value::Null,
            log: VecDeque::new(),
            #[cfg(test)]
            child_pid: None,
        }));
        let client = http_client().map_err(|_| "Could not initialize sidecar HTTP client.")?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| err.to_string())?;
        let (commands, receiver) = mpsc::unbounded_channel();
        let worker = Worker {
            settings: settings.clone(),
            snapshot: snapshot.clone(),
            client,
            child: None,
            stopping: false,
            stop_waiters: Vec::new(),
            probe: None,
            waiting: Vec::new(),
            leases: 0,
            timer: None,
        };
        // Linux ties PDEATHSIG to this thread, so it owns every spawn and wait.
        std::thread::Builder::new()
            .name("sidecar-controller".into())
            .spawn(move || runtime.block_on(worker.run(receiver)))
            .map_err(|err| err.to_string())?;
        Ok(Self {
            settings,
            snapshot,
            commands,
        })
    }

    pub fn managed(&self) -> bool {
        self.settings.managed()
    }

    pub(crate) fn serves(&self, base_url: &str) -> bool {
        self.settings.url.lock().unwrap().trim_end_matches('/') == base_url.trim_end_matches('/')
    }

    pub fn status(&self) -> Value {
        let snapshot = self.snapshot.lock().unwrap();
        let managed = self.managed();
        json!({
            "state": snapshot.state,
            "error": snapshot.error,
            "running": snapshot.state == "running",
            "managed": managed,
            "external": snapshot.external,
            "idleStop": managed && self.settings.idle_seconds > 0.0,
            "url": *self.settings.url.lock().unwrap(),
            "log": snapshot.log.iter().rev().take(5).rev().collect::<Vec<_>>(),
            "device": snapshot.health["device"],
            "compute": snapshot.health["compute"],
            "model": snapshot.health["model"],
            "batchSize": snapshot.health["batch_size"],
        })
    }

    pub async fn start(&self) -> ControlResult {
        self.request(Control::Start).await
    }

    pub async fn stop(&self) -> ControlResult {
        self.request(Control::Stop).await
    }

    pub async fn set_url(&self, url: &str) -> Result<(), String> {
        self.request(|reply| Control::SetUrl(url.to_owned(), reply))
            .await
            .map(|_| ())
    }

    pub async fn restart(&self) -> ControlResult {
        self.stop().await?;
        self.start().await
    }

    pub async fn acquire(&self) -> Result<SidecarLease, SttError> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Control::Acquire(reply))
            .map_err(|_| unable_to_acquire(WORKER_CLOSED))?;
        let lease = SidecarLease(self.commands.clone());
        result
            .await
            .unwrap_or_else(|_| Err(WORKER_CLOSED.to_owned()))
            .map_err(|err| unable_to_acquire(&err))?;
        Ok(lease)
    }

    async fn request(&self, command: impl FnOnce(Reply) -> Control) -> ControlResult {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(command(reply))
            .map_err(|_| WORKER_CLOSED.to_owned())?;
        result.await.map_err(|_| WORKER_CLOSED.to_owned())?
    }
}

fn unable_to_acquire(error: &str) -> SttError {
    SttError::new(format!("Local sidecar could not start: {error}"))
}

pub struct SidecarLease(mpsc::UnboundedSender<Control>);

impl Drop for SidecarLease {
    fn drop(&mut self) {
        let _ = self.0.send(Control::Release);
    }
}

struct Worker {
    settings: Arc<Settings>,
    snapshot: Arc<Mutex<Snapshot>>,
    client: Client,
    child: Option<Child>,
    stopping: bool,
    stop_waiters: Vec<Reply>,
    probe: Option<JoinHandle<Health>>,
    waiting: Vec<Reply>,
    leases: usize,
    timer: Option<Instant>,
}

impl Worker {
    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Control>) {
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Control::Start(reply)) => self.start(reply),
                    Some(Control::Stop(reply)) => {
                        let result = self.stop();
                        if self.stopping {
                            self.stop_waiters.push(reply);
                        } else {
                            let _ = reply.send(Ok(result));
                        }
                    }
                    Some(Control::SetUrl(url, reply)) => {
                        let changed = *self.settings.url.lock().unwrap() != url;
                        if changed {
                            self.stop();
                            let mut snapshot = self.snapshot.lock().unwrap();
                            snapshot.health = Value::Null;
                            *self.settings.url.lock().unwrap() = url;
                        }
                        let _ = reply.send(Ok(Value::Null));
                    }
                    Some(Control::Acquire(reply)) => {
                        self.leases += 1;
                        if !self.stopping {
                            self.timer = None;
                        }
                        self.start(reply);
                    }
                    Some(Control::Release) => {
                        self.leases -= 1;
                        self.arm_idle_stop();
                    }
                    None => break,
                },
                status = wait_child(&mut self.child) => self.child_exited(status),
                health = wait_probe(&mut self.probe) => self.probe_completed(health),
                () = wait_timer(self.timer) => {
                    self.timer = None;
                    if self.stopping {
                        if let Some(child) = &mut self.child
                            && let Err(error) = child.start_kill()
                        {
                            eprintln!("[stt] Could not kill the sidecar: {error}");
                        }
                    } else {
                        self.stop();
                    }
                },
            }
        }
        if let Some(mut child) = self.child {
            let _ = child.kill().await;
        }
    }

    fn start(&mut self, reply: Reply) {
        if self.snapshot.lock().unwrap().state == "running" {
            let _ = reply.send(Ok(json!({"ok": true, "state": "running"})));
            return;
        }
        self.waiting.push(reply);
        if self.waiting.len() == 1 && !self.stopping {
            self.check_health(false);
        }
    }

    fn check_health(&mut self, poll: bool) {
        let url = format!(
            "{}/health",
            self.settings.url.lock().unwrap().trim_end_matches('/')
        );
        let client = self.client.clone();
        self.probe = Some(tokio::spawn(async move {
            if !poll {
                return health(&client, &url).await;
            }
            timeout(START_WAIT, async {
                loop {
                    if let Ok(body) = health(&client, &url).await {
                        return Ok(body);
                    }
                    sleep(HEALTH_INTERVAL).await;
                }
            })
            .await
            .unwrap_or(Err(()))
        }));
    }

    fn probe_completed(&mut self, health: Health) {
        self.probe = None;
        let polling = self.snapshot.lock().unwrap().state == "starting";
        if let Ok(body) = health {
            let mut snapshot = self.snapshot.lock().unwrap();
            snapshot.state = "running";
            snapshot.error = None;
            snapshot.external = self.child.is_none();
            if let Some(body) = body {
                snapshot.health = body;
            }
            let reply = if polling {
                json!({"ok": true, "state": "running"})
            } else {
                json!({"ok": true, "state": "running", "external": snapshot.external})
            };
            drop(snapshot);
            self.finish(Ok(reply));
            self.arm_idle_stop();
        } else if polling {
            self.fail(START_TIMEOUT.to_owned());
        } else if !self.settings.managed() {
            self.fail(self.settings.unavailable());
        } else {
            {
                let mut snapshot = self.snapshot.lock().unwrap();
                snapshot.state = "starting";
                snapshot.error = None;
            }
            if self.child.is_none() {
                match self.spawn_child() {
                    Ok(child) => self.child = Some(child),
                    Err(error) => return self.fail(error.to_string()),
                }
            }
            self.check_health(true);
        }
    }

    fn spawn_child(&self) -> io::Result<Child> {
        let url = self.settings.local_url().expect("managed sidecar URL");
        let (host, port) = bind(&url);
        let mut command = Command::new(&self.settings.python);
        command
            .args(&self.settings.python_args)
            .arg(&self.settings.server)
            .env("STT_HOST", host)
            .env("STT_PORT", port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(target_os = "linux")]
        {
            let parent = std::process::id() as libc::pid_t;
            // Only async-signal-safe syscalls run between fork and exec.
            unsafe {
                command.pre_exec(move || {
                    if libc::prctl(
                        libc::PR_SET_PDEATHSIG,
                        libc::SIGTERM as libc::c_ulong,
                        0 as libc::c_ulong,
                        0 as libc::c_ulong,
                        0 as libc::c_ulong,
                    ) == -1
                    {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::getppid() != parent {
                        return Err(io::Error::from_raw_os_error(libc::ESRCH));
                    }
                    Ok(())
                });
            }
        }
        let mut child = command.spawn()?;
        #[cfg(test)]
        {
            self.snapshot.lock().unwrap().child_pid = child.id();
        }
        tokio::spawn(capture_log(
            child.stdout.take().unwrap(),
            self.snapshot.clone(),
        ));
        tokio::spawn(capture_log(
            child.stderr.take().unwrap(),
            self.snapshot.clone(),
        ));
        Ok(child)
    }

    fn child_exited(&mut self, status: io::Result<ExitStatus>) {
        self.child = None;
        #[cfg(test)]
        {
            self.snapshot.lock().unwrap().child_pid = None;
        }
        self.timer = None;
        if std::mem::take(&mut self.stopping) {
            let result = status
                .map(|_| json!({"ok": true, "state": "stopped"}))
                .map_err(|error| error.to_string());
            for reply in self.stop_waiters.drain(..) {
                let _ = reply.send(result.clone());
            }
            if !self.waiting.is_empty() {
                self.check_health(false);
            }
        } else {
            let error = match status {
                Ok(status) => {
                    let code = status
                        .code()
                        .map_or_else(|| "null".into(), |code| code.to_string());
                    format!("Sidecar exited (code {code}).")
                }
                Err(error) => error.to_string(),
            };
            self.fail(error);
        }
    }

    fn arm_idle_stop(&mut self) {
        if self.leases == 0
            && self.child.is_some()
            && self.snapshot.lock().unwrap().state == "running"
        {
            self.timer =
                idle_duration(self.settings.idle_seconds).map(|idle| Instant::now() + idle);
        }
    }

    fn stop(&mut self) -> Value {
        let mut snapshot = self.snapshot.lock().unwrap();
        snapshot.state = "stopped";
        snapshot.error = None;
        let external = std::mem::take(&mut snapshot.external);
        drop(snapshot);
        if !self.stopping {
            self.timer = self.child.as_mut().map(|child| {
                self.stopping = true;
                terminate(child);
                Instant::now() + STOP_GRACE
            });
        }
        self.finish(Err("Sidecar start was stopped.".to_owned()));
        if external {
            json!({"ok": true, "state": "stopped", "note": EXTERNAL_NOTE})
        } else {
            json!({"ok": true, "state": "stopped"})
        }
    }

    fn fail(&mut self, error: String) {
        {
            let mut snapshot = self.snapshot.lock().unwrap();
            snapshot.state = "error";
            snapshot.error = Some(error.clone());
        }
        self.finish(Err(error));
    }

    fn finish(&mut self, result: ControlResult) {
        if let Some(probe) = self.probe.take() {
            probe.abort();
        }
        for waiter in self.waiting.drain(..) {
            let _ = waiter.send(result.clone());
        }
    }
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // The worker owns the child and has not reaped it, so its PID is still reserved.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }
    #[cfg(not(unix))]
    let _ = child.start_kill();
}

async fn wait_child(child: &mut Option<Child>) -> io::Result<ExitStatus> {
    match child {
        Some(child) => child.wait().await,
        None => pending().await,
    }
}

async fn wait_probe(probe: &mut Option<JoinHandle<Health>>) -> Health {
    match probe {
        Some(probe) => probe.await.unwrap_or(Err(())),
        None => pending().await,
    }
}

async fn wait_timer(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => pending().await,
    }
}

async fn health(client: &Client, url: &str) -> Health {
    let response = client
        .get(url)
        .timeout(HEALTH_TIMEOUT)
        .send()
        .await
        .map_err(|_| ())?;
    if !response.status().is_success() {
        return Err(());
    }
    Ok(response.json().await.ok())
}

async fn capture_log(stream: impl AsyncRead + Unpin, snapshot: Arc<Mutex<Snapshot>>) {
    let mut lines = BufReader::new(stream);
    let mut bytes = Vec::new();
    while let Ok(1..) = lines.read_until(b'\n', &mut bytes).await {
        let line = String::from_utf8_lossy(&bytes);
        let line = line.trim();
        if !line.is_empty() {
            let mut snapshot = snapshot.lock().unwrap();
            if snapshot.log.len() == 20 {
                snapshot.log.pop_front();
            }
            snapshot.log.push_back(line.to_owned());
        }
        bytes.clear();
    }
}

#[cfg(test)]
mod tests;
