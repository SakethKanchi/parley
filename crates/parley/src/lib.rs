mod control;
pub mod environment;

use std::{
    collections::HashMap,
    fs::{File, OpenOptions, TryLockError},
    future::pending,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow};
use serde_json::json;
use setup::javascript::parse_number;
use store::{Store, config::any_guild_uses_sidecar, reconcile::reconcile_on_boot};
use stt_client::{SidecarController, use_sidecar_lease};
use tokio::task::JoinHandle;
use web_api::{AppState, BotControl, Env, SidecarControl, updates::Frequency};

use crate::{
    control::{Bot, Sidecar, has_credentials},
    environment::value,
};

pub struct RuntimeConfig {
    pub data_dir: PathBuf,
    /// A file for settings saves, or `None` to keep changes in memory only.
    pub env_file: Option<PathBuf>,
    /// Settings already resolved by the caller.
    pub vars: HashMap<String, String>,
    /// The dashboard bind host and port, or `None` to run without a listener.
    pub web: Option<(String, u16)>,
    /// The root containing `stt_sidecar/`, or `None` to omit its controller.
    pub sidecar_root: Option<PathBuf>,
    /// Run the scheduled GitHub release check (`UPDATE_CHECK`). The server binary runs it only
    /// with the dashboard; the desktop app always shows updates.
    pub check_updates: bool,
}

/// The Parley runtime on the caller's Tokio runtime.
///
/// Always stop it with [`Self::shutdown`]: dropping it releases the data-dir lock but leaves the
/// Discord gateway running. Shutdown does not wait for meeting pipelines or dashboard retries
/// that are still running, so starting a new runtime on the same data dir in the same process
/// while they run can process a meeting twice; the desktop app only shuts down on exit.
/// A loaded local Whisper model stays in memory until the process exits.
pub struct Runtime {
    app_state: AppState,
    bot: Arc<Bot>,
    sidecar: Option<Arc<SidecarController>>,
    web: Option<(SocketAddr, JoinHandle<io::Result<()>>)>,
    update_check: Option<JoinHandle<()>>,
    sidecar_start: Option<JoinHandle<()>>,
    bot_start: Option<JoinHandle<()>>,
    _lock: File,
}

impl Runtime {
    /// Locks the data directory, reconciles the store, and starts the configured services.
    pub async fn start(config: RuntimeConfig) -> Result<Self> {
        Self::start_with_default_stt_provider(config, store::config::DEFAULT_STT_PROVIDER).await
    }

    /// Starts a runtime with a different default for guilds without a saved transcription provider.
    pub async fn start_with_default_stt_provider(
        config: RuntimeConfig,
        provider: &'static str,
    ) -> Result<Self> {
        let lock = lock_data_dir(&config.data_dir)?;
        let store = Arc::new(
            Store::open(config.data_dir.join("meetings.db"))?.with_default_stt_provider(provider),
        );
        if let Err(error) = reconcile_on_boot(&store, &config.data_dir.join("audio")) {
            eprintln!("[reconcile] skipped: {error}");
        }

        let env = environment::settings(&config.vars);
        let idle_seconds = value(&config.vars, "STT_IDLE_UNLOAD_SECONDS");
        let sidecar = config
            .sidecar_root
            .as_deref()
            .map(|root| SidecarController::new(root, Some(&env.settings.stt_url), idle_seconds))
            .transpose()
            .map_err(anyhow::Error::msg)?
            .map(Arc::new);
        let env = Arc::new(RwLock::new(env));
        let bot = Arc::new(Bot::new(
            store.clone(),
            config.data_dir.clone(),
            env.clone(),
        ));
        let mut app_state = AppState::new(store, env, config.data_dir).await?;
        if let Some(proxy) = value(&config.vars, "TRUSTED_PROXY") {
            app_state = app_state.with_trusted_proxy(proxy)?;
        }
        if let Some(frequency) = value(&config.vars, "UPDATE_CHECK").and_then(Frequency::parse) {
            app_state = app_state.with_update_check(frequency);
        }
        app_state.env_file = config.env_file.unwrap_or_default();
        app_state.bot = Some(bot.clone());
        app_state.sidecar = sidecar
            .as_ref()
            .map(|sidecar| Arc::new(Sidecar(sidecar.clone())) as Arc<dyn SidecarControl>);

        let web = if let Some((host, port)) = config.web {
            let (address, server) = web_api::serve(app_state.clone(), &host, port)
                .await
                .with_context(|| format!("[web] failed to bind {host}:{port}"))?;
            let host = if host == "0.0.0.0" {
                "127.0.0.1"
            } else {
                &host
            };
            println!("[web] dashboard on http://{host}:{}", address.port());
            Some((address, server))
        } else {
            None
        };
        let update_check = config
            .check_updates
            .then(|| tokio::spawn(web_api::updates::run(app_state.clone())));

        let sidecar_start = sidecar.as_ref().and_then(|sidecar| {
            use_sidecar_lease(Some(sidecar));
            let idle_seconds = parse_number(idle_seconds.unwrap_or("600"));
            should_start_sidecar(sidecar.managed(), idle_seconds, &app_state.store).then(|| {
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
            })
        });
        let creds = has_credentials(&app_state.env.read().unwrap().settings);
        // Login waits on Discord, which can stall for minutes on a bad network; callers
        // (the desktop window, the dashboard) must not wait for it.
        let bot_start = creds.then(|| {
            let bot = bot.clone();
            tokio::spawn(async move {
                let result = bot
                    .start()
                    .await
                    .unwrap_or_else(|error| json!({"error": error}));
                if result["ok"] != true {
                    eprintln!(
                        "[bot] failed to start: {}",
                        result["error"].as_str().unwrap_or_default()
                    );
                }
            })
        });
        if !creds && web.is_some() {
            println!("[bot] no Discord credentials yet — open the dashboard to connect your bot.");
        }
        Ok(Self {
            app_state,
            bot,
            sidecar,
            web,
            update_check,
            sidecar_start,
            bot_start,
            _lock: lock,
        })
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.app_state.store
    }

    pub fn bot(&self) -> Arc<dyn BotControl> {
        self.bot.clone()
    }

    pub fn env(&self) -> &Arc<RwLock<Env>> {
        &self.app_state.env
    }

    /// State for dashboard operations, even when the HTTP listener is disabled.
    pub fn app_state(&self) -> &AppState {
        &self.app_state
    }

    pub fn web_address(&self) -> Option<SocketAddr> {
        self.web.as_ref().map(|(address, _)| *address)
    }

    /// Waits for the dashboard to fail. Without a dashboard, it waits indefinitely.
    pub async fn wait(&mut self) -> Result<()> {
        let Some((_, server)) = &mut self.web else {
            return pending().await;
        };
        let result = server.await;
        self.web = None;
        result??;
        Err(anyhow!("[web] dashboard server stopped unexpectedly"))
    }

    /// Stops the services within nine seconds, then releases the data directory lock.
    pub async fn shutdown(mut self) {
        // As before the library split: in-flight transcriptions stop leasing the sidecar
        // before it is stopped, so they cannot restart it during shutdown.
        if self.sidecar.is_some() {
            use_sidecar_lease(None);
        }
        self.abort_tasks();
        let shutdown = async {
            if let Some((_, server)) = self.web.take() {
                let _ = server.await;
            }
            for task in [
                self.update_check.take(),
                self.sidecar_start.take(),
                self.bot_start.take(),
            ]
            .into_iter()
            .flatten()
            {
                let _ = task.await;
            }
            let stop_sidecar = async {
                if let Some(sidecar) = &self.sidecar
                    && let Err(error) = sidecar.stop().await
                {
                    eprintln!("[stt] Sidecar shutdown failed: {error}");
                }
            };
            tokio::join!(self.bot.shutdown(), stop_sidecar);
        };
        if tokio::time::timeout(Duration::from_secs(9), shutdown)
            .await
            .is_err()
        {
            eprintln!("[shutdown] Timed out");
        }
    }

    fn abort_tasks(&self) {
        if let Some((_, server)) = &self.web {
            server.abort();
        }
        for task in [&self.update_check, &self.sidecar_start, &self.bot_start]
            .into_iter()
            .flatten()
        {
            task.abort();
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // Dropping a join handle would detach a task if startup were cancelled.
        self.abort_tasks();
        if self.sidecar.is_some() {
            use_sidecar_lease(None);
        }
    }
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

fn should_start_sidecar(managed: bool, idle_seconds: f64, store: &Store) -> bool {
    managed
        && (idle_seconds == 0.0 || idle_seconds.is_nan())
        && any_guild_uses_sidecar(store).unwrap_or(true)
}

#[cfg(test)]
mod tests;
