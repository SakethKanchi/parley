mod control;
mod environment;

use std::{
    fs::{File, OpenOptions, TryLockError},
    future::pending,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, RwLock},
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow};
use setup::javascript::parse_number;
use store::{Store, config::any_guild_uses_sidecar, reconcile::reconcile_on_boot};
use stt_client::{SidecarController, use_sidecar_lease};
use web_api::{AppState, BotControl as _};

use crate::{
    control::{Bot, Sidecar, has_credentials},
    environment::{BootEnv, Vars, value},
};

fn main() -> ExitCode {
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn start() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let vars = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let config = environment::load(vars, &cwd, Path::new("/data").exists());
    for (key, value) in &config.vars {
        if std::env::var(key).as_ref().ok() != Some(value) {
            // SAFETY: dotenv is applied before any runtime or worker thread starts.
            unsafe { std::env::set_var(key, value) };
        }
    }
    let _lock = lock_data_dir(&config.data_dir)?;
    let root = project_dir(&cwd, &std::env::current_exe()?);
    tracing_subscriber::fmt::init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(run(config, root));
    // An in-flight blocking task must not extend the process shutdown deadline.
    runtime.shutdown_background();
    result
}

fn lock_data_dir(dir: &Path) -> Result<File> {
    std::fs::create_dir_all(dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("bot.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(anyhow!(
            "Another Parley bot is running on this data directory."
        )),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

fn project_dir(cwd: &Path, executable: &Path) -> PathBuf {
    // The voice runner uses a temporary cwd while running the repo's binary.
    executable
        .parent()
        .and_then(Path::parent)
        .filter(|dir| dir.ends_with("target"))
        .and_then(Path::parent)
        .filter(|dir| dir.join("stt_sidecar/server.py").is_file())
        .unwrap_or(cwd)
        .to_owned()
}

fn web_options(vars: &Vars) -> Result<Option<(&str, u16)>> {
    if matches!(value(vars, "WEB_UI"), Some("0" | "false")) {
        return Ok(None);
    }
    let host = value(vars, "WEB_UI_HOST").unwrap_or("127.0.0.1");
    let mut port = parse_number(value(vars, "WEB_UI_PORT").unwrap_or_default());
    if port.is_nan() || port == 0.0 {
        port = 3000.0;
    }
    anyhow::ensure!(
        (1.0..=f64::from(u16::MAX)).contains(&port) && port.fract() == 0.0,
        "[web] failed to bind {host}:{port}: WEB_UI_PORT must be an integer from 1 to 65535."
    );
    Ok(Some((host, port as u16)))
}

fn should_start_sidecar(managed: bool, idle_seconds: f64, store: &Store) -> bool {
    managed
        && (idle_seconds == 0.0 || idle_seconds.is_nan())
        && any_guild_uses_sidecar(store).unwrap_or(true)
}

#[derive(Debug, PartialEq, Eq)]
enum BotBoot {
    Start,
    Dashboard,
    MissingCredentials,
}

fn bot_boot(web_enabled: bool, creds: bool) -> BotBoot {
    match (web_enabled, creds) {
        (_, true) => BotBoot::Start,
        (true, false) => BotBoot::Dashboard,
        (false, false) => BotBoot::MissingCredentials,
    }
}

async fn run(config: BootEnv, root: PathBuf) -> Result<()> {
    let store = Arc::new(Store::open(config.data_dir.join("meetings.db"))?);
    if let Err(error) = reconcile_on_boot(&store, &config.data_dir.join("audio")) {
        eprintln!("[reconcile] skipped: {error}");
    }

    let env = environment::settings(&config.vars);
    let sidecar = Arc::new(
        SidecarController::new(&root, Some(&env.settings.stt_url)).map_err(anyhow::Error::msg)?,
    );
    let env = Arc::new(RwLock::new(env));
    let bot = Arc::new(Bot::new(
        store.clone(),
        config.data_dir.clone(),
        env.clone(),
    ));
    let mut server = if let Some((host, port)) = web_options(&config.vars)? {
        let mut state = AppState::new(store.clone(), env.clone(), config.data_dir).await?;
        state.env_file = config.env_file;
        state.bot = Some(bot.clone());
        state.sidecar = Some(Arc::new(Sidecar(sidecar.clone())));
        tokio::spawn(web_api::updates::run(state.clone()));
        let (address, server) = web_api::serve(state, host, port)
            .await
            .with_context(|| format!("[web] failed to bind {host}:{port}"))?;
        let host = if host == "0.0.0.0" { "127.0.0.1" } else { host };
        println!("[web] dashboard on http://{host}:{}", address.port());
        Some(server)
    } else {
        None
    };

    use_sidecar_lease(Some(&sidecar));
    let idle_seconds =
        parse_number(value(&config.vars, "STT_IDLE_UNLOAD_SECONDS").unwrap_or("600"));
    let sidecar_start = should_start_sidecar(sidecar.managed(), idle_seconds, &store).then(|| {
        let sidecar = sidecar.clone();
        tokio::spawn(async move {
            match sidecar.start().await {
                Ok(result) => {
                    let action = if result["external"] == true {
                        "detected"
                    } else {
                        "started"
                    };
                    println!("[stt] local sidecar {action}");
                }
                Err(error) => eprintln!("[stt] sidecar not started: {error}"),
            }
        })
    });

    let running = async {
        let creds = has_credentials(&env.read().unwrap().settings);
        match bot_boot(server.is_some(), creds) {
            BotBoot::Start => {
                let result = bot.start().await.map_err(anyhow::Error::msg)?;
                if result["ok"] != true {
                    eprintln!(
                        "[bot] failed to start: {}",
                        result["error"].as_str().unwrap_or_default()
                    );
                }
            }
            BotBoot::Dashboard => {
                println!(
                    "[bot] no Discord credentials yet — open the dashboard to connect your bot."
                );
            }
            BotBoot::MissingCredentials => {
                return Err(anyhow!(
                    "[bot] Missing DISCORD_TOKEN / DISCORD_CLIENT_ID and the web UI is disabled. Nothing to do."
                ));
            }
        }
        match server.as_mut() {
            Some(server) => Ok(server.await??),
            None => pending().await,
        }
    };
    let result = tokio::select! {
        signal = shutdown_signal() => signal,
        result = running => result,
    };
    if let Some(server) = server {
        server.abort();
    }
    use_sidecar_lease(None);
    let shutdown = async {
        if let Some(start) = sidecar_start {
            start.abort();
            let _ = start.await;
        }
        let ((), sidecar) = tokio::join!(bot.shutdown(), sidecar.stop());
        if let Err(error) = sidecar {
            eprintln!("[stt] Sidecar shutdown failed: {error}");
        }
    };
    if tokio::time::timeout(Duration::from_secs(9), shutdown)
        .await
        .is_err()
    {
        eprintln!("[shutdown] Timed out");
    }
    result
}

async fn shutdown_signal() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}

#[cfg(test)]
mod tests;
