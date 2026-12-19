use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui::{
    App, AppContext, Bounds, Context, IntoElement, ParentElement, PromptLevel, QuitMode, Render,
    SharedString, Styled, TaskExt, TitlebarOptions, Window, WindowBounds, WindowOptions, div, px,
    rgb, size,
};
use gpui_component::Root;
use gpui_platform::application;
use parley::{Runtime, RuntimeConfig};
use parley_desktop::{
    AppData, AppShell, Icons, bind_keys, initial_screen,
    secrets::{Keychain, KeychainUnavailable},
    theme,
};

fn main() -> anyhow::Result<()> {
    let data_dir = data_dir()?;
    fs::create_dir_all(&data_dir)?;
    let tokio = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let (config, keychain_unavailable) = runtime_config(&data_dir);
    let runtime = match tokio.block_on(Runtime::start_with_default_stt_provider(config, "whisper"))
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("{error:#}");
            show_startup_error(&error);
            std::process::exit(1);
        }
    };
    runtime
        .env()
        .write()
        .unwrap()
        .settings
        .set_secret_writer(Arc::new(Keychain));
    let data = AppData::new(runtime.app_state().clone(), tokio.handle().clone());
    let route = initial_screen(&data, keychain_unavailable);
    // The quit handler takes the runtime to shut it down before the process exits.
    let runtime = Arc::new(Mutex::new(Some(runtime)));
    let handle = tokio.handle().clone();

    application()
        .with_assets(Icons)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            if let Err(error) = theme::load_fonts(cx) {
                eprintln!("Could not load Parley's embedded fonts: {error}");
                cx.quit();
                return;
            }
            theme::install_components(cx);
            bind_keys(cx);
            if keychain_unavailable {
                cx.set_global(KeychainUnavailable);
            }
            cx.on_app_quit(move |_| {
                // GPUI waits only briefly for quit futures, so stop the runtime here, before
                // the window goes away. The GPUI thread is not a Tokio thread, so this may block.
                if let Some(runtime) = runtime.lock().unwrap().take() {
                    handle.block_on(runtime.shutdown());
                }
                async {}
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
            cx.open_window(
                WindowOptions {
                    titlebar: Some(TitlebarOptions {
                        title: Some("Parley".into()),
                        ..Default::default()
                    }),
                    app_id: Some("parley-desktop".into()),
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(900.), px(600.))),
                    ..Default::default()
                },
                move |window, cx| {
                    confirm_close_while_busy(window, cx, data.state.clone());
                    let shell = cx.new(|cx| AppShell::new(data, route, window, cx));
                    cx.new(|cx| Root::new(shell, window, cx))
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    // A local transcription on a blocking thread must not keep the process (and its data-dir
    // lock) alive after the window closes; the next start marks that meeting for retry.
    tokio.shutdown_timeout(Duration::from_secs(1));
    Ok(())
}

/// Closing the window quits Parley; ask first while a meeting records or processes, because
/// quitting stops it.
fn confirm_close_while_busy(window: &mut Window, cx: &mut App, state: web_api::AppState) {
    window.on_window_should_close(cx, move |window, cx| {
        let busy = state
            .bot
            .as_ref()
            .is_some_and(|bot| !bot.live_meetings().is_empty());
        if !busy {
            return true;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            "A meeting is still recording or processing.",
            Some("Quitting stops it. Parley keeps the audio, and you can retry the meeting later."),
            &["Quit", "Keep Parley open"],
            cx,
        );
        cx.spawn(async move |cx| {
            if answer.await == Ok(0) {
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        false
    });
}

/// Shows why Parley could not start (most often: it is already running), so launching from
/// the app menu never fails silently.
fn show_startup_error(error: &anyhow::Error) {
    let message: SharedString = if error.to_string().contains("Another Parley bot is running") {
        "Parley is already running. Switch to its window, or quit it first.".into()
    } else {
        format!("{error:#}").into()
    };
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            let _ = theme::load_fonts(cx);
            let bounds = Bounds::centered(None, size(px(520.), px(220.)), cx);
            cx.open_window(
                WindowOptions {
                    titlebar: Some(TitlebarOptions {
                        title: Some("Parley".into()),
                        ..Default::default()
                    }),
                    app_id: Some("parley-desktop".into()),
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                move |_, cx| cx.new(|_| StartupError(message)),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

struct StartupError(SharedString);

impl Render for StartupError {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        theme::BODY
            .style(div())
            .size_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .p(px(theme::SPACE_6))
            .bg(rgb(theme::GROUND))
            .text_color(rgb(theme::PAPER))
            .child(theme::TITLE.style(div()).child("Parley could not start"))
            .child(
                div()
                    .text_color(rgb(theme::SECONDARY))
                    .child(self.0.clone()),
            )
    }
}

/// The bundled runtime has no web listener or Python sidecar.
fn runtime_config(data_dir: &Path) -> (RuntimeConfig, bool) {
    let env_file = data_dir.join("parley.env");
    let (vars, keychain_unavailable) = Keychain::load_vars(&env_file);
    let config = RuntimeConfig {
        data_dir: data_dir.to_owned(),
        vars,
        env_file: Some(env_file),
        web: None,
        sidecar_root: None,
        check_updates: true,
    };
    (config, keychain_unavailable)
}

fn data_dir() -> io::Result<PathBuf> {
    if let Some(path) = env::var_os("PARLEY_DATA_DIR").filter(|path| !path.is_empty()) {
        return Ok(path.into());
    }
    dirs::data_dir()
        .map(|path| path.join("parley"))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "No user data directory; set PARLEY_DATA_DIR",
            )
        })
}
