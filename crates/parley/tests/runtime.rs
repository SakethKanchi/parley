use std::{
    fs,
    io::ErrorKind,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use parley::{Runtime, RuntimeConfig};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!(
                "parley-runtime-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("{error}"),
            }
        }
    }

    fn config(&self) -> RuntimeConfig {
        RuntimeConfig {
            data_dir: self.0.clone(),
            env_file: None,
            vars: [("UPDATE_CHECK".into(), "off".into())].into(),
            web: Some(("127.0.0.1".into(), 0)),
            sidecar_root: None,
            check_updates: false,
        }
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn dashboard_serves_requests_without_discord_credentials() {
    let dir = TestDir::new();
    let mut config = dir.config();
    let env_file = dir.0.join("settings.env");
    config.env_file = Some(env_file.clone());
    let mut runtime = tokio::spawn(Runtime::start(config)).await.unwrap().unwrap();
    assert_eq!(runtime.bot().status()["state"], "stopped");
    assert_eq!(runtime.app_state().env_file, env_file);
    assert_eq!(
        runtime.app_state().updates.frequency(),
        web_api::updates::Frequency::Off
    );

    let address = runtime.web_address().unwrap();
    let response = timeout(Duration::from_secs(5), async {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET /api/auth/me HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    })
    .await
    .expect("dashboard did not answer");
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 200 "));
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["authEnabled"], true);
    assert!(body["user"].is_null());

    assert!(timeout(Duration::ZERO, runtime.wait()).await.is_err());
    timeout(Duration::from_secs(9), runtime.shutdown())
        .await
        .expect("runtime did not shut down within 9 seconds");
}

#[tokio::test]
async fn can_restart_in_process_on_the_same_data_dir() {
    let dir = TestDir::new();
    Runtime::start(dir.config()).await.unwrap().shutdown().await;
    let restarted = Runtime::start(dir.config()).await.unwrap();
    assert!(restarted.web_address().is_some());
    restarted.shutdown().await;
}

#[tokio::test]
async fn concurrent_runtime_cannot_take_the_same_data_dir() {
    let dir = TestDir::new();
    let first = Runtime::start(dir.config()).await.unwrap();
    let error = Runtime::start(dir.config())
        .await
        .err()
        .expect("data dir lock was not held");
    assert_eq!(
        error.to_string(),
        "Another Parley bot is running on this data directory."
    );
    first.shutdown().await;
}

#[tokio::test]
async fn dashboard_can_be_disabled_without_losing_app_state() {
    let dir = TestDir::new();
    let mut config = dir.config();
    config.web = None;
    let runtime = Runtime::start(config).await.unwrap();
    assert!(runtime.web_address().is_none());
    assert_eq!(
        runtime.app_state().store.list_users().unwrap()[0].username,
        "admin"
    );

    let stt_url = "http://localhost:8765";
    store::secrets::set_connection(
        &mut runtime.env().write().unwrap().settings,
        &runtime.app_state().env_file,
        &[("sttUrl", Some(stt_url))],
    )
    .unwrap();
    assert_eq!(runtime.env().read().unwrap().settings.stt_url, stt_url);
    assert!(!dir.0.join(".env").exists());
    runtime.shutdown().await;
}
