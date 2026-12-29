// A GUI app on Windows: no console window opens beside it.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui::{
    App, AppContext, AsyncApp, Bounds, Context, IntoElement, ParentElement, PromptLevel, QuitMode,
    Render, SharedString, Styled, TaskExt, TitlebarOptions, Window, WindowBounds, WindowHandle,
    WindowOptions, div, px, rgb, size,
};
use gpui_component::Root;
use gpui_platform::application;
use parley::{Runtime, RuntimeConfig};
#[cfg(target_os = "linux")]
use parley_desktop::background::{launch_path, launcher};
use parley_desktop::{
    AppData, AppShell, Icons,
    background::{
        instance,
        tray::{self, Availability, Request},
    },
    bind_keys, initial_screen,
    secrets::{Keychain, KeychainUnavailable},
    theme,
};
use tokio::sync::mpsc::{self, UnboundedSender};

fn main() -> anyhow::Result<()> {
    let data_dir = data_dir()?;
    if instance::activate_running(&data_dir) {
        return Ok(());
    }
    let background = env::args_os().skip(1).any(|arg| arg == "--background");
    fs::create_dir_all(&data_dir)?;
    #[cfg(target_os = "linux")]
    if let (Some(home), Ok(exe)) = (
        launcher::data_home(),
        launch_path(env::var_os("APPIMAGE"), env::current_exe()),
    ) && let Err(error) = launcher::install(&home, &exe)
    {
        eprintln!("Could not add Parley to the app menu: {error}");
    }
    let tokio = tokio::runtime::Builder::new_multi_thread()
        // Light I/O load: the bot, HTTP calls and timers. Transcription and SQLite use blocking threads.
        .worker_threads(2)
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
    let (requests, mut pending) = mpsc::unbounded_channel();
    let mut instance = {
        let requests = requests.clone();
        match tokio.block_on(async {
            instance::listen(&data_dir, move || {
                let _ = requests.send(Request::Open);
            })
        }) {
            Ok(listener) => Some(listener),
            Err(error) => {
                eprintln!("Second launch cannot activate Parley: {error}");
                None
            }
        }
    };
    let availability = Arc::new(Availability::default());
    #[cfg(target_os = "linux")]
    data.spawn({
        let requests = requests.clone();
        let availability = availability.clone();
        let bot = data.state.bot.clone();
        async move {
            if let Err(error) = tray::run(requests, availability, bot).await {
                eprintln!("Could not start the Parley tray: {error}");
            }
        }
    });
    if background {
        let requests = requests.clone();
        let availability = availability.clone();
        data.spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if !availability.is_online() {
                let _ = requests.send(Request::Open);
            }
        });
    } else {
        let _ = requests.send(Request::Open);
    }
    // The quit handler takes the runtime to shut it down before the process exits.
    let runtime = Arc::new(Mutex::new(Some(runtime)));
    let handle = tokio.handle().clone();

    let app = application()
        .with_assets(Icons)
        .with_quit_mode(QuitMode::Explicit);
    // Clicking the Dock icon or opening the app again while it runs.
    #[cfg(target_os = "macos")]
    app.on_reopen({
        let requests = requests.clone();
        move |_| {
            let _ = requests.send(Request::Open);
        }
    });
    app.run(move |cx: &mut App| {
        cx.on_app_quit(move |_| {
            drop(instance.take());
            // GPUI waits only briefly for quit futures, so stop the runtime here, before
            // the window goes away. The GPUI thread is not a Tokio thread, so this may block.
            if let Some(runtime) = runtime.lock().unwrap().take() {
                handle.block_on(runtime.shutdown());
            }
            async {}
        })
        .detach();
        if let Err(error) = theme::load_fonts(cx) {
            eprintln!("Could not load Parley's embedded fonts: {error}");
            cx.quit();
            return;
        }
        theme::install_components(cx);
        bind_keys(cx);
        #[cfg(target_os = "macos")]
        mac::install_menus(cx, requests.clone(), availability.clone());
        #[cfg(any(windows, target_os = "macos"))]
        if let Err(error) = tray::start(
            cx,
            requests.clone(),
            availability.clone(),
            data.state.bot.clone(),
        ) {
            eprintln!("Could not start the Parley tray: {error}");
        }
        if keychain_unavailable {
            cx.set_global(KeychainUnavailable);
        }
        cx.spawn(async move |cx| {
            while let Some(request) = pending.recv().await {
                let quitting = matches!(request, Request::Quit);
                if quitting && !is_busy(&data, cx).await {
                    cx.update(|cx| cx.quit());
                    break;
                }
                match open_main_window(cx, &data, &availability, &requests).await {
                    Ok(window) if quitting => {
                        let _ = cx.update(|cx| {
                            window.update(cx, |_, window, cx| confirm_close_while_busy(window, cx))
                        });
                    }
                    Ok(_) => {}
                    Err(error) => {
                        eprintln!("Could not open Parley: {error}");
                        if !quitting && !availability.is_online() {
                            cx.update(|cx| cx.quit());
                            break;
                        }
                    }
                }
            }
        })
        .detach();
    });
    // A local transcription on a blocking thread must not keep the process (and its data-dir
    // lock) alive after quitting; the next start marks that meeting for retry.
    tokio.shutdown_timeout(Duration::from_secs(1));
    Ok(())
}

async fn open_main_window(
    cx: &mut AsyncApp,
    data: &AppData,
    availability: &Arc<Availability>,
    requests: &UnboundedSender<Request>,
) -> gpui::Result<WindowHandle<Root>> {
    let existing = cx.update(|cx| {
        let handle = cx
            .windows()
            .iter()
            .find_map(|handle| handle.downcast::<Root>())?;
        // shortcut: Wayland may deny focus until GPUI supports launcher tokens for existing windows.
        Some(
            handle
                .update(cx, |_, window, _| window.activate_window())
                .map(|()| handle),
        )
    });
    if let Some(existing) = existing {
        return existing;
    }

    let keychain_unavailable = cx.update(|cx| cx.try_global::<KeychainUnavailable>().is_some());
    let data = data.clone();
    let (data, route) = cx
        .background_executor()
        .spawn(async move {
            let route = initial_screen(&data, keychain_unavailable);
            (data, route)
        })
        .await;
    let availability = availability.clone();
    let requests = requests.clone();
    cx.update(|cx| {
        let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
        cx.activate(true);
        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Parley".into()),
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: cfg!(target_os = "macos")
                        .then(|| gpui::point(px(theme::SPACE_4), px(theme::SPACE_3))),
                }),
                app_id: Some("parley-desktop".into()),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(
                    px(theme::MIN_WINDOW_WIDTH),
                    px(theme::MIN_WINDOW_HEIGHT),
                )),
                ..Default::default()
            },
            move |window, cx| {
                window.on_window_should_close(cx, move |_, _| {
                    on_main_window_close(availability.is_online(), &requests)
                });
                let shell = cx.new(|cx| AppShell::new(data, route, window, cx));
                cx.new(|cx| Root::new(shell, window, cx))
            },
        )
    })
    .await
}

fn on_main_window_close(tray_online: bool, requests: &UnboundedSender<Request>) -> bool {
    if !tray_online {
        let _ = requests.send(Request::Quit);
    }
    tray_online
}

/// The macOS menu bar: the app menu and Window › Close, with their usual shortcuts.
#[cfg(target_os = "macos")]
mod mac {
    use std::sync::Arc;

    use gpui::{App, KeyBinding, Menu, MenuItem, actions};
    use parley_desktop::background::tray::{Availability, Request};
    use tokio::sync::mpsc::UnboundedSender;

    actions!(parley, [Quit, Hide, HideOthers, ShowAll, CloseWindow]);

    pub fn install_menus(
        cx: &mut App,
        requests: UnboundedSender<Request>,
        availability: Arc<Availability>,
    ) {
        // Quit goes through the same busy check as the tray's Quit.
        let quit_requests = requests.clone();
        cx.on_action(move |_: &Quit, _| {
            let _ = quit_requests.send(Request::Quit);
        });
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
        cx.on_action(move |_: &CloseWindow, cx| {
            let Some(window) = cx.active_window() else {
                return;
            };
            if super::on_main_window_close(availability.is_online(), &requests) {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        });
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
        ]);
        cx.set_menus([
            Menu::new("Parley").items([
                MenuItem::action("Hide Parley", Hide),
                MenuItem::action("Hide Others", HideOthers),
                MenuItem::action("Show All", ShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit Parley", Quit),
            ]),
            Menu::new("Window").items([MenuItem::action("Close Window", CloseWindow)]),
        ]);
    }
}

async fn is_busy(data: &AppData, cx: &AsyncApp) -> bool {
    let state = data.state.clone();
    cx.background_executor()
        .spawn(async move {
            state.has_unfinished_meetings()
                || state
                    .bot
                    .as_ref()
                    .is_some_and(|bot| !bot.live_meetings().is_empty())
        })
        .await
}

/// Quitting stops active recordings and processing, so ask before quitting.
fn confirm_close_while_busy(window: &mut Window, cx: &mut App) {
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
        env_file,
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
    // The local folder on Windows keeps Whisper models out of the roaming profile; it is
    // the same folder as `data_dir` on Linux.
    dirs::data_local_dir()
        .map(|path| path.join("parley"))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "No user data directory; set PARLEY_DATA_DIR",
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_with_tray_online_closes_the_window_without_requesting_quit() {
        let (send, mut receive) = mpsc::unbounded_channel();
        assert!(on_main_window_close(true, &send));
        assert_eq!(
            receive.try_recv().err(),
            Some(mpsc::error::TryRecvError::Empty)
        );
    }

    #[test]
    fn closing_without_tray_requests_quit_and_leaves_the_window_for_confirmation() {
        let (send, mut receive) = mpsc::unbounded_channel();
        assert!(!on_main_window_close(false, &send));
        assert!(matches!(receive.try_recv(), Ok(Request::Quit)));
    }
}
