mod setup_gaps;
mod sidebar;
#[cfg(test)]
mod tests;

use std::{
    io,
    path::PathBuf,
    sync::{Arc, RwLock},
    time::Duration,
};

use gpui::{
    AnyView, App, Context, Entity, EventEmitter, KeyBinding, Render, Role, SharedString,
    Subscription, Task, Window, actions, div, prelude::*, px, rgb,
};
use store::Store;
use tokio::{runtime::Handle, task::JoinHandle};
use web_api::AppState;

use crate::{
    screens::{
        Navigate, Screen, action_items::ActionItems, analytics::Analytics, first_run::FirstRun,
        live::Live, meeting::Meeting, meetings::Meetings, search::Search, settings::Settings,
    },
    theme,
};

const REFRESH_INTERVAL: Duration = Duration::from_secs(3);

actions!(parley, [NextControl, PreviousControl, DismissGuildMenu]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NextControl, None),
        KeyBinding::new("shift-tab", PreviousControl, None),
        KeyBinding::new("escape", DismissGuildMenu, None),
    ]);
}

#[derive(Clone)]
pub struct AppData {
    pub store: Arc<Store>,
    /// Dashboard state for `web_api::ops`; holds the bot, settings and data dir.
    pub state: AppState,
    /// The Parley runtime's Tokio threads; `web_api::ops` futures must run here.
    pub tokio: Handle,
    pub guild_id: Option<SharedString>,
}

impl AppData {
    pub fn new(state: AppState, tokio: Handle) -> Self {
        Self {
            store: state.store.clone(),
            state,
            tokio,
            guild_id: None,
        }
    }

    /// Dashboard state over a store without the Parley runtime, for tests and screenshots.
    pub fn detached(store: Arc<Store>, data_dir: PathBuf, tokio: Handle) -> io::Result<Self> {
        let env = parley::environment::settings(&Default::default());
        let state = tokio.block_on(AppState::new(store, Arc::new(RwLock::new(env)), data_dir))?;
        Ok(Self::new(state, tokio))
    }

    /// Runs a Tokio future (such as a `web_api::ops` call) on the runtime; await the handle
    /// from a GPUI task.
    pub fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.tokio.spawn(future)
    }
}

#[derive(PartialEq, Eq)]
struct Guild {
    id: SharedString,
    name: SharedString,
}

impl Guild {
    fn load(store: &Store) -> store::Result<Vec<Self>> {
        let mut names = store.get_guild_names()?;
        let mut guilds: Vec<_> = store
            .list_guilds()?
            .into_iter()
            .map(|guild| {
                let id = SharedString::from(guild.guild_id);
                let name = names
                    .remove(id.as_str())
                    .filter(|name| !name.trim().is_empty())
                    .map_or_else(|| id.clone(), SharedString::from);
                Self { id, name }
            })
            .collect();
        guilds.sort_unstable_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        Ok(guilds)
    }
}

struct RoutedView {
    view: AnyView,
    _navigation: Subscription,
}

impl RoutedView {
    fn new<V: Render + EventEmitter<Navigate>>(
        view: Entity<V>,
        cx: &mut Context<AppShell>,
    ) -> Self {
        let navigation = cx.subscribe(&view, |shell, _, event, cx| shell.navigate(event.0, cx));
        Self {
            view: view.into(),
            _navigation: navigation,
        }
    }
}

pub struct AppShell {
    data: AppData,
    guilds: Vec<Guild>,
    guild_menu_open: bool,
    loading_guilds: bool,
    guild_load_failed: bool,
    recording: bool,
    setup_gaps: Vec<setup_gaps::SetupGap>,
    route: Screen,
    routed: RoutedView,
    meetings: Option<Entity<Meetings>>,
    _refresh: Task<()>,
    _activation: Subscription,
}

impl AppShell {
    pub fn new(data: AppData, route: Screen, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut meetings = None;
        let routed = Self::build_view(&data, route, &mut meetings, cx);
        let executor = cx.background_executor().clone();
        let refresh = cx.spawn_in(window, async move |this, cx| {
            loop {
                executor.timer(REFRESH_INTERVAL).await;
                if this
                    .update_in(cx, |shell, window, cx| {
                        if window.is_window_active() {
                            shell.refresh(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let activation = cx.observe_window_activation(window, |shell, window, cx| {
            if window.is_window_active() {
                shell.refresh(cx);
            }
        });
        let mut shell = Self {
            data,
            guilds: Vec::new(),
            guild_menu_open: false,
            loading_guilds: false,
            guild_load_failed: false,
            recording: false,
            setup_gaps: Vec::new(),
            route,
            routed,
            meetings,
            _refresh: refresh,
            _activation: activation,
        };
        shell.refresh_guilds(cx);
        shell
    }

    fn build_view(
        data: &AppData,
        route: Screen,
        meetings: &mut Option<Entity<Meetings>>,
        cx: &mut Context<Self>,
    ) -> RoutedView {
        let data = data.clone();
        match route {
            Screen::Meetings => {
                let view =
                    meetings.get_or_insert_with(|| cx.new(|cx| Meetings::new(data, route, cx)));
                RoutedView::new(view.clone(), cx)
            }
            Screen::Meeting(_) => RoutedView::new(cx.new(|cx| Meeting::new(data, route, cx)), cx),
            Screen::Live => RoutedView::new(cx.new(|cx| Live::new(data, route, cx)), cx),
            Screen::ActionItems => {
                RoutedView::new(cx.new(|cx| ActionItems::new(data, route, cx)), cx)
            }
            Screen::Search => RoutedView::new(cx.new(|cx| Search::new(data, route, cx)), cx),
            Screen::Analytics => RoutedView::new(cx.new(|cx| Analytics::new(data, route, cx)), cx),
            Screen::Settings => RoutedView::new(cx.new(|cx| Settings::new(data, route, cx)), cx),
            Screen::FirstRun => RoutedView::new(cx.new(|cx| FirstRun::new(data, route, cx)), cx),
        }
    }

    fn navigate(&mut self, route: Screen, cx: &mut Context<Self>) {
        if self.route != route {
            self.guild_menu_open = false;
            self.set_route(route, cx);
            self.refresh_meetings(cx);
        }
    }

    fn set_route(&mut self, route: Screen, cx: &mut Context<Self>) {
        self.route = route;
        self.routed = Self::build_view(&self.data, route, &mut self.meetings, cx);
        cx.notify();
    }

    fn select_guild(&mut self, id: Option<SharedString>, cx: &mut Context<Self>) {
        self.guild_menu_open = false;
        if self.data.guild_id != id {
            self.data.guild_id = id;
            self.recording = false;
            self.setup_gaps.clear();
            self.meetings = None;
            if self.route == Screen::FirstRun {
                return;
            }
            self.set_route(
                if matches!(self.route, Screen::Meeting(_)) {
                    Screen::Meetings
                } else {
                    self.route
                },
                cx,
            );
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_guilds(cx);
        self.refresh_meetings(cx);
    }

    fn refresh_meetings(&self, cx: &mut Context<Self>) {
        if self.route == Screen::Meetings
            && let Some(meetings) = &self.meetings
        {
            meetings.update(cx, Meetings::refresh);
        }
    }

    fn refresh_guilds(&mut self, cx: &mut Context<Self>) {
        if self.loading_guilds {
            return;
        }
        self.loading_guilds = true;
        let data = self.data.clone();
        // The recording check takes the bot's session lock, which a starting meeting holds while
        // it waits on the store, so it runs off the UI thread with the guild load.
        let task = cx.background_spawn(async move {
            (
                Guild::load(&data.store),
                has_recording(&data),
                setup_gaps::find(&data),
                data.guild_id,
            )
        });
        cx.spawn(async move |shell, cx| {
            let (result, recording, gaps, guild_id) = task.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.loading_guilds = false;
                if guild_id != shell.data.guild_id {
                    return;
                }
                if shell.recording != recording || shell.setup_gaps != gaps {
                    shell.recording = recording;
                    shell.setup_gaps = gaps;
                    cx.notify();
                }
                let failed = result.is_err();
                if shell.guild_load_failed != failed {
                    shell.guild_load_failed = failed;
                    cx.notify();
                }
                if let Ok(guilds) = result
                    && guilds != shell.guilds
                {
                    if !guilds
                        .iter()
                        .any(|guild| Some(&guild.id) == shell.data.guild_id.as_ref())
                    {
                        shell.select_guild(guilds.first().map(|guild| guild.id.clone()), cx);
                    }
                    shell.guilds = guilds;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn dismiss_guild_menu(&mut self, cx: &mut Context<Self>) {
        if self.guild_menu_open {
            self.guild_menu_open = false;
            cx.notify();
        }
    }
}

fn has_recording(data: &AppData) -> bool {
    data.guild_id
        .as_deref()
        .is_some_and(|guild| web_api::ops::is_recording(&data.state, guild))
}

impl Render for AppShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::BODY
            .style(
                div()
                    .id("parley-shell")
                    .role(Role::Application)
                    .aria_label("Parley"),
            )
            .size_full()
            .flex()
            .bg(rgb(theme::GROUND))
            .text_color(rgb(theme::PAPER))
            .on_action(cx.listener(|_, _: &NextControl, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &PreviousControl, window, cx| window.focus_prev(cx)))
            .when(self.guild_menu_open, |shell| {
                shell.on_action(
                    cx.listener(|shell, _: &DismissGuildMenu, _, cx| shell.dismiss_guild_menu(cx)),
                )
            })
            .when(self.route != Screen::FirstRun, |shell| {
                shell.child(sidebar::render(self, cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(theme::CONTENT_MAX))
                            .h_full()
                            .p(px(theme::SPACE_8))
                            .flex()
                            .flex_col()
                            .when(
                                self.route != Screen::FirstRun && !self.setup_gaps.is_empty(),
                                |content| content.child(setup_gaps::banner(&self.setup_gaps, cx)),
                            )
                            .child(div().flex_1().min_h_0().child(self.routed.view.clone())),
                    ),
            )
    }
}
