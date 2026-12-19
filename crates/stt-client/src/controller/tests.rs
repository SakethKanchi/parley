use std::{
    net::{Ipv4Addr, TcpListener},
    path::Path,
};

use crate::{
    SttConfig, SttEnv, TranscribeOptions, available_stt_providers, get_stt, use_sidecar_lease,
};

use super::*;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-sidecar.py"
);
const WAV: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/turn.wav");
const PYTHON: &str = "/usr/bin/python3";
const IDLE: Duration = Duration::from_millis(80);
const CHECK_LIMIT: Duration = Duration::from_secs(5);

fn free_port() -> u16 {
    static USED: Mutex<Vec<u16>> = Mutex::new(Vec::new());
    loop {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut used = USED.lock().unwrap();
        if !used.contains(&port) {
            used.push(port);
            return port;
        }
    }
}

fn local_url() -> String {
    format!("http://127.0.0.1:{}", free_port())
}

fn settings(url: impl Into<String>, idle: Duration) -> Settings {
    Settings {
        url: Mutex::new(url.into()),
        python: PYTHON.into(),
        python_args: vec!["-I".into()],
        server: FIXTURE.into(),
        idle_seconds: idle.as_secs_f64(),
    }
}

fn controller(url: &str, idle: Duration) -> SidecarController {
    SidecarController::with_settings(settings(url, idle)).unwrap()
}

fn missing_controller(url: &str) -> SidecarController {
    let mut config = settings(url, IDLE);
    config.python = PathBuf::from(FIXTURE).with_extension("missing");
    SidecarController::with_settings(config).unwrap()
}

async fn until(mut check: impl AsyncFnMut() -> bool) {
    timeout(CHECK_LIMIT, async {
        while !check().await {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("condition did not become true");
}

async fn health_body(url: &str) -> Value {
    let client = http_client().unwrap();
    health(&client, &format!("{url}/health"))
        .await
        .unwrap()
        .unwrap()
}

async fn external_sidecar() -> (String, Child) {
    let port = free_port();
    let url = format!("http://127.0.0.1:{port}");
    let child = Command::new(PYTHON)
        .args(["-I", FIXTURE])
        .env("STT_HOST", "127.0.0.1")
        .env("STT_PORT", port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let client = http_client().unwrap();
    until(async || health(&client, &format!("{url}/health")).await.is_ok()).await;
    (url, child)
}

async fn wait_for_state(controller: &SidecarController, state: &str) {
    until(async || controller.status()["state"] == state).await;
}

#[test]
fn managed_requires_a_local_url_and_an_installed_venv() {
    for host in ["127.0.0.1", "localhost", "0.0.0.0", "[::1]"] {
        let url = format!("http://{host}:8000");
        let config = settings(url, IDLE);
        assert!(config.managed());
    }
    assert!(!settings("http://stt:8000", IDLE).managed());
    assert!(!settings("invalid", IDLE).managed());
    assert!(!missing_controller(DEFAULT_URL).managed());
    let mut config = settings(DEFAULT_URL, IDLE);
    config.server.set_extension("missing");
    assert!(!config.managed());
}

#[test]
fn default_url_bind_rules_and_idle_unload_setting_match_node() {
    let controller = SidecarController::new(Path::new("."), None, None).unwrap();
    assert_eq!(controller.status()["url"], DEFAULT_URL);
    assert_eq!(controller.settings.idle_seconds, 600.0);
    let controller = SidecarController::new(Path::new("."), None, Some("2.5")).unwrap();
    assert_eq!(controller.settings.idle_seconds, 2.5);
    for (url, host, port) in [
        ("http://localhost", "127.0.0.1", 8000),
        ("http://localhost:80", "127.0.0.1", 8000),
        ("http://[::1]:9999", "127.0.0.1", 9999),
        ("http://0.0.0.0:1234", "0.0.0.0", 1234),
    ] {
        assert_eq!(bind(&Url::parse(url).unwrap()), (host, port));
    }
    assert_eq!(idle_seconds(None), 600.0);
    assert_eq!(idle_seconds(Some("")), 600.0);
    assert_eq!(idle_seconds(Some("invalid")), 0.0);
    assert_eq!(idle_duration(idle_seconds(Some("0"))), None);
    assert_eq!(
        idle_duration(idle_seconds(Some("2.5"))),
        Some(Duration::from_millis(2_500))
    );
}

#[tokio::test]
async fn updating_the_url_changes_which_endpoint_the_controller_serves() {
    let old = "http://127.0.0.1:8000";
    let new = "http://127.0.0.1:8001";
    let c = controller(old, Duration::ZERO);
    c.set_url(new).await.unwrap();
    assert!(c.serves(new));
    assert!(!c.serves(old));
    assert_eq!(c.status()["url"], new);
}

#[tokio::test]
async fn start_adopts_an_already_healthy_sidecar_without_spawning() {
    let (url, child) = external_sidecar().await;
    let c = controller(&url, Duration::ZERO);
    assert_eq!(
        c.start().await.unwrap(),
        json!({"ok":true,"state":"running","external":true})
    );
    assert_eq!(c.status()["state"], "running");
    assert_eq!(c.status()["external"], true);
    assert_eq!(health_body(&url).await["pid"], child.id().unwrap());
}

#[tokio::test]
async fn start_spawns_when_nothing_is_listening_then_becomes_healthy() {
    let url = local_url();
    let c = controller(&url, Duration::ZERO);
    assert_eq!(
        c.start().await.unwrap(),
        json!({"ok":true,"state":"running"})
    );
    assert_eq!(c.status()["external"], false);
    let body = health_body(&url).await;
    assert_eq!(body["host"], "127.0.0.1");
    assert_eq!(
        body["port"],
        Url::parse(&url).unwrap().port().unwrap().to_string()
    );
    until(async || {
        c.status()["log"].as_array().unwrap().last() == Some(&json!("fake sidecar log 22"))
    })
    .await;
    let snapshot = c.snapshot.lock().unwrap();
    assert_eq!(snapshot.log.len(), 20);
    assert_eq!(snapshot.log.front().unwrap(), "fake sidecar log 3");
    drop(snapshot);
    assert_eq!(
        c.status()["log"],
        json!([
            "fake sidecar log 18",
            "fake sidecar log 19",
            "fake sidecar log 20",
            "fake sidecar log 21",
            "fake sidecar log 22",
        ])
    );
}

#[tokio::test]
async fn start_refuses_when_unmanaged_remote_url() {
    let url = format!("http://127.0.0.2:{}", free_port());
    let c = controller(&url, Duration::ZERO);
    let error = format!("STT_URL ({url}) is not local; this sidecar is managed elsewhere.");
    assert_eq!(c.start().await.unwrap_err(), error);
    assert_eq!(c.status()["error"], error);
    assert_eq!(c.status()["state"], "error");
}

#[tokio::test]
async fn start_reports_a_helpful_error_when_the_venv_is_missing() {
    let c = missing_controller(&local_url());
    assert_eq!(c.start().await.unwrap_err(), NO_VENV);
    assert_eq!(c.status()["error"], NO_VENV);
}

#[tokio::test]
async fn stop_kills_a_spawned_child() {
    let url = local_url();
    let c = controller(&url, Duration::ZERO);
    c.start().await.unwrap();
    assert_eq!(
        c.stop().await.unwrap(),
        json!({"ok":true,"state":"stopped"})
    );
    until(async || {
        c.status()["log"]
            .as_array()
            .unwrap()
            .contains(&json!("received SIGTERM"))
    })
    .await;
    assert_eq!(c.status()["state"], "stopped");
}

#[tokio::test]
#[cfg(target_os = "linux")]
async fn stop_reaps_a_child_that_ignores_sigterm_and_allows_a_restart() {
    let url = local_url();
    let mut config = settings(&url, Duration::ZERO);
    config.python = "/bin/sh".into();
    config.python_args = vec![
        "-c".into(),
        format!("trap '' TERM; exec {PYTHON} -I \"$1\""),
        "sidecar-test".into(),
    ];
    let c = SidecarController::with_settings(config).unwrap();
    timeout(Duration::from_secs(9), async {
        c.start().await.unwrap();
        let pid = c.snapshot.lock().unwrap().child_pid.unwrap();
        c.stop().await.unwrap();
        assert!(process_exited(pid));
        assert!(c.snapshot.lock().unwrap().child_pid.is_none());
        assert_eq!(c.start().await.unwrap()["state"], "running");
        assert_ne!(c.snapshot.lock().unwrap().child_pid, Some(pid));
    })
    .await
    .expect("sidecar stopped and restarted within nine seconds");
}

#[tokio::test]
async fn stop_leaves_an_external_sidecar_running() {
    let (url, child) = external_sidecar().await;
    let c = controller(&url, Duration::ZERO);
    c.start().await.unwrap();
    assert_eq!(
        c.stop().await.unwrap(),
        json!({"ok":true,"state":"stopped","note":EXTERNAL_NOTE})
    );
    assert_eq!(health_body(&url).await["pid"], child.id().unwrap());
    assert_eq!(c.status()["external"], false);
}

#[tokio::test]
async fn an_unexpected_child_exit_flips_state_to_error() {
    let url = local_url();
    let c = controller(&url, Duration::ZERO);
    c.start().await.unwrap();
    let _ = http_client()
        .unwrap()
        .get(format!("{url}/exit"))
        .send()
        .await;
    wait_for_state(&c, "error").await;
    assert_eq!(c.status()["error"], "Sidecar exited (code 1).");
}

#[tokio::test]
async fn status_snapshot_exposes_the_fields_the_ui_reads() {
    let (url, _child) = external_sidecar().await;
    let c = controller(&url, IDLE);
    c.start().await.unwrap();
    assert_eq!(
        c.status(),
        json!({
            "state": "running", "error": null, "running": true,
            "managed": true, "external": true, "idleStop": true,
            "url": url, "log": [], "device": "cuda", "compute": "float16",
            "model": "small", "batchSize": 8,
        })
    );
}

#[tokio::test]
async fn status_surfaces_device_compute_batch_from_the_health_body() {
    let (url, _child) = external_sidecar().await;
    let c = controller(&url, Duration::ZERO);
    c.start().await.unwrap();
    let status = c.status();
    assert_eq!(status["device"], "cuda");
    assert_eq!(status["compute"], "float16");
    assert_eq!(status["model"], "small");
    assert_eq!(status["batchSize"], 8);
}

#[tokio::test]
async fn status_leaves_health_fields_null_when_health_returns_no_json() {
    let (url, _child) = external_sidecar().await;
    let c = controller(&format!("{url}/plain/"), Duration::ZERO);
    c.start().await.unwrap();
    let status = c.status();
    assert!(status["device"].is_null());
    assert!(status["compute"].is_null());
    assert!(status["model"].is_null());
    assert!(status["batchSize"].is_null());
}

#[tokio::test]
async fn concurrent_start_calls_spawn_once_and_all_wait_until_healthy() {
    let url = local_url();
    let c = controller(&url, Duration::ZERO);
    let (first, second) = tokio::join!(c.start(), c.start());
    assert_eq!(first, second);
    assert_eq!(first.unwrap(), json!({"ok":true,"state":"running"}));
    assert!(c.status()["error"].is_null());
    until(async || {
        c.status()["log"].as_array().unwrap().last() == Some(&json!("fake sidecar log 22"))
    })
    .await;
    assert_eq!(
        c.snapshot
            .lock()
            .unwrap()
            .log
            .iter()
            .filter(|line| *line == "fake sidecar log 22")
            .count(),
        1
    );
}

#[tokio::test]
async fn a_spawned_sidecar_stops_after_the_idle_timeout_once_the_last_lease_is_released() {
    let url = local_url();
    let c = controller(&url, IDLE);
    let first = c.acquire().await.unwrap();
    let second = c.acquire().await.unwrap();
    let pid = health_body(&url).await["pid"].clone();
    drop(first);
    sleep(IDLE * 2).await;
    assert_eq!(health_body(&url).await["pid"], pid);
    drop(second);
    wait_for_state(&c, "stopped").await;
    assert_eq!(c.status()["idleStop"], true);
    until(async || {
        health(&http_client().unwrap(), &format!("{url}/health"))
            .await
            .is_err()
    })
    .await;
}

#[tokio::test]
async fn acquire_after_an_idle_stop_spawns_the_sidecar_again() {
    let url = local_url();
    let c = controller(&url, IDLE);
    let first = c.acquire().await.unwrap();
    let pid = health_body(&url).await["pid"].clone();
    drop(first);
    wait_for_state(&c, "stopped").await;
    let _second = c.acquire().await.unwrap();
    assert_eq!(c.status()["state"], "running");
    assert_eq!(c.status()["external"], false);
    assert_ne!(health_body(&url).await["pid"], pid);
}

#[tokio::test]
async fn a_sidecar_the_user_started_by_hand_is_never_stopped_for_idleness() {
    let (url, child) = external_sidecar().await;
    let c = controller(&url, IDLE);
    drop(c.acquire().await.unwrap());
    sleep(IDLE * 2).await;
    assert_eq!(c.status()["state"], "running");
    assert_eq!(c.status()["external"], true);
    assert_eq!(health_body(&url).await["pid"], child.id().unwrap());
}

#[tokio::test]
async fn a_manual_start_with_no_transcription_also_stops_when_idle() {
    let c = controller(&local_url(), IDLE);
    c.start().await.unwrap();
    wait_for_state(&c, "stopped").await;
}

#[cfg(unix)]
#[tokio::test]
async fn acquire_throws_when_the_sidecar_cannot_start_and_holds_no_lease() {
    let port = free_port();
    let url = format!("http://127.0.0.1:{port}");
    let mut config = settings(&url, IDLE);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/stt-client");
    std::fs::create_dir_all(&dir).unwrap();
    config.python = dir.join(format!("{}-{port}-python", std::process::id()));
    let c = SidecarController::with_settings(config).unwrap();
    let error = c.acquire().await.err().unwrap();
    assert_eq!(
        error.to_string(),
        format!("Local sidecar could not start: {NO_VENV}")
    );
    assert_eq!(c.status()["state"], "error");
    std::os::unix::fs::symlink(PYTHON, &c.settings.python).unwrap();
    let start = c.start().await;
    std::fs::remove_file(&c.settings.python).unwrap();
    start.unwrap_or_else(|error| panic!("{error} {}", c.status()["log"]));
    wait_for_state(&c, "stopped").await;
}

#[tokio::test]
async fn the_sidecar_transcriber_holds_the_registered_lease_around_each_request_even_on_failure() {
    struct Unregister;
    impl Drop for Unregister {
        fn drop(&mut self) {
            use_sidecar_lease(None);
        }
    }

    let url = local_url();
    let c = Arc::new(controller(&url, IDLE));
    use_sidecar_lease(Some(&c));
    let _registration = Unregister;
    let env = SttEnv {
        stt_url: Some(&url),
        ..Default::default()
    };
    let transcriber = get_stt(&SttConfig::default(), &env).unwrap();
    for model in [None, Some("bad")] {
        let (result, ()) = tokio::join!(
            transcriber.transcribe(
                Path::new(WAV),
                TranscribeOptions {
                    model,
                    language: None
                }
            ),
            async {
                wait_for_state(&c, "running").await;
                sleep(IDLE * 2).await;
                assert_eq!(c.status()["state"], "running");
            }
        );
        match model {
            None => assert_eq!(result.unwrap().text, "  fake transcript  "),
            Some(_) => assert_eq!(
                result.unwrap_err().status(),
                Some(reqwest::StatusCode::BAD_REQUEST)
            ),
        }
        wait_for_state(&c, "stopped").await;
    }

    let lease = c.acquire().await.unwrap();
    #[cfg(target_os = "linux")]
    let pid = health_body(&url).await["pid"].as_u64().unwrap() as u32;
    let handle = Arc::downgrade(&c);
    drop(lease);
    drop(c);
    assert!(handle.upgrade().is_none());
    #[cfg(target_os = "linux")]
    until(async || process_exited(pid)).await;
}

#[tokio::test]
async fn restarting_a_managed_sidecar_replaces_its_child() {
    let url = local_url();
    let c = controller(&url, Duration::ZERO);
    c.start().await.unwrap();
    let pid = health_body(&url).await["pid"].clone();
    c.restart().await.unwrap();
    assert_ne!(health_body(&url).await["pid"], pid);
    assert_eq!(c.status()["external"], false);
}

#[tokio::test]
async fn cancelling_acquire_during_start_releases_the_lease() {
    let c = controller(&local_url(), IDLE);
    let call = tokio::spawn({
        let c = c.clone();
        async move { c.acquire().await }
    });
    wait_for_state(&c, "starting").await;
    call.abort();
    assert!(call.await.err().unwrap().is_cancelled());
    wait_for_state(&c, "stopped").await;
}

#[tokio::test]
async fn controller_status_providers_and_transcript_match_node_golden() {
    let (url, _child) = external_sidecar().await;
    let c = controller(&url, Duration::from_secs(600));
    let missing = missing_controller(&format!("{url}/missing"));
    let expected: Value = serde_json::from_str(
        &include_str!("../../tests/fixtures/node-golden.json")
            .replace("http://127.0.0.1:12345", &url),
    )
    .unwrap();
    let initial = c.status();
    let start = c.start().await.unwrap();
    let running = c.status();
    let stop = c.stop().await.unwrap();
    let stopped = c.status();
    let error = json!({"ok":false,"error":missing.start().await.unwrap_err()});
    let env = SttEnv {
        stt_url: Some(&url),
        openai_api_key: Some("synthetic"),
        ..Default::default()
    };
    let transcript = get_stt(&SttConfig::default(), &env)
        .unwrap()
        .transcribe(Path::new(WAV), Default::default())
        .await
        .unwrap();
    let providers: Vec<_> = available_stt_providers(&env)
        .into_iter()
        .filter(|provider| cfg!(not(feature = "whisper")) || provider.provider != "whisper")
        .collect();
    assert_eq!(
        expected,
        json!({
            "initial": initial, "start": start, "running": running, "stop": stop, "stopped": stopped,
            "error": error, "providers": providers, "transcript": transcript,
        })
    );
}

#[cfg(target_os = "linux")]
#[test]
fn orphan_parent_helper() {
    let Ok(url) = std::env::var("PARLEY_STT_ORPHAN_TEST_URL") else {
        return;
    };
    let c = controller(&url, Duration::ZERO);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            c.start().await.unwrap();
            println!("fake sidecar parent ready");
        });
    loop {
        std::thread::park();
    }
}

#[cfg(target_os = "linux")]
fn process_exited(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat
            .rsplit_once(") ")
            .is_some_and(|(_, fields)| fields.starts_with("Z ") || fields.starts_with("X ")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => panic!("could not inspect fake sidecar process: {error}"),
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sigkill_of_parent_terminates_the_managed_sidecar_within_two_seconds() {
    use std::os::unix::process::ExitStatusExt;

    let url = local_url();
    let mut parent = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "controller::tests::orphan_parent_helper",
            "--nocapture",
        ])
        .env("PARLEY_STT_ORPHAN_TEST_URL", &url)
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(parent.stdout.take().unwrap()).lines();
    timeout(CHECK_LIMIT, async {
        loop {
            let line = lines
                .next_line()
                .await
                .unwrap()
                .expect("parent test exited early");
            if line == "fake sidecar parent ready" {
                break;
            }
        }
    })
    .await
    .expect("orphan test parent did not start the fake sidecar");
    let pid = health_body(&url).await["pid"].as_u64().unwrap() as u32;
    assert!(!process_exited(pid));
    parent.start_kill().unwrap();
    let exited = timeout(Duration::from_secs(2), async {
        assert_eq!(parent.wait().await.unwrap().signal(), Some(libc::SIGKILL));
        while !process_exited(pid) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if exited.is_err() {
        let _ = http_client()
            .unwrap()
            .get(format!("{url}/exit"))
            .timeout(HEALTH_TIMEOUT)
            .send()
            .await;
    }
    exited.expect("fake sidecar survived its parent's SIGKILL");
}

#[tokio::test]
#[ignore = "requires the real sidecar and Saketh's approval"]
async fn real_sidecar_meets_word_error_rate_and_stops_when_idle() {
    use crate::{SidecarTranscriber, Transcriber};
    use tokio::io::AsyncWriteExt;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let url = local_url();
    let c = SidecarController::with_settings(Settings {
        url: Mutex::new(url.clone()),
        python: root.join("stt_sidecar/.venv/bin/python"),
        python_args: Vec::new(),
        server: root.join("stt_sidecar/server.py"),
        idle_seconds: 2.0,
    })
    .unwrap();
    assert!(c.managed(), "the local Python sidecar must be installed");
    let lease = c.acquire().await.unwrap();
    let client = SidecarTranscriber::new(Some(&url)).unwrap();
    let out = client
        .transcribe(
            &root.join("e2e/voice/clips/feeder1-seg0.ogg"),
            Default::default(),
        )
        .await
        .unwrap();
    drop(lease);
    until(async || c.snapshot.lock().unwrap().child_pid.is_none()).await;
    assert_eq!(c.status()["state"], "stopped");

    let mut scorer = Command::new("node")
        .current_dir(&root)
        .args([
            "--input-type=module",
            "--eval",
            r#"
import { readFileSync } from 'node:fs';
import { wordErrorRate } from './e2e/voice/score.mjs';
const reference = JSON.parse(readFileSync('e2e/voice/clips/references.json', 'utf8'));
const wer = wordErrorRate(reference['feeder1-seg0.ogg'].text, readFileSync(0, 'utf8'));
if (wer > 0.25) throw new Error(`WER ${wer} exceeds 0.25`);
"#,
        ])
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    scorer
        .stdin
        .take()
        .unwrap()
        .write_all(out.text.as_bytes())
        .await
        .unwrap();
    assert!(scorer.wait().await.unwrap().success());
}
