use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::Result;
use parley::{
    Runtime, RuntimeConfig,
    environment::{self, Vars, value},
};
use setup::javascript::parse_number;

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
    let root = project_dir(&cwd, &std::env::current_exe()?);
    tracing_subscriber::fmt::init();
    let web = web_options(&config.vars)?;
    anyhow::ensure!(
        bot_boot(web.is_some(), &config.vars) != BotBoot::MissingCredentials,
        "[bot] Missing DISCORD_TOKEN / DISCORD_CLIENT_ID and the web UI is disabled. Nothing to do."
    );
    let config = RuntimeConfig {
        check_updates: web.is_some(),
        data_dir: config.data_dir,
        env_file: Some(config.env_file),
        web: web.map(|(host, port)| (host.to_owned(), port)),
        vars: config.vars,
        sidecar_root: Some(root),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        // Listen before startup so a signal during boot exits cleanly instead of killing.
        let signal = shutdown_signal();
        tokio::pin!(signal);
        let mut parley = tokio::select! {
            signal = &mut signal => return signal,
            parley = Runtime::start(config) => parley?,
        };
        let result = tokio::select! {
            signal = &mut signal => signal,
            result = parley.wait() => result,
        };
        parley.shutdown().await;
        result
    });
    // An in-flight blocking task must not extend the process shutdown deadline.
    runtime.shutdown_background();
    result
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

#[derive(Debug, PartialEq, Eq)]
enum BotBoot {
    Start,
    Dashboard,
    MissingCredentials,
}

fn bot_boot(web_enabled: bool, vars: &Vars) -> BotBoot {
    let creds =
        value(vars, "DISCORD_TOKEN").is_some() && value(vars, "DISCORD_CLIENT_ID").is_some();
    match (web_enabled, creds) {
        (_, true) => BotBoot::Start,
        (true, false) => BotBoot::Dashboard,
        (false, false) => BotBoot::MissingCredentials,
    }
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
mod main_tests;
