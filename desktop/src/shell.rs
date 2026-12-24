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

use chrono::{DateTime, Utc};
use gpui::{
    AnyElement, AnyView, App, Context, Entity, EventEmitter, FocusHandle, Render, Role,
    SharedString, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use gpui_component::{Root, WindowExt};
use store::Store;
use tokio::{runtime::Handle, task::JoinHandle};
use web_api::AppState;

use crate::{
    actions::{self, Id, NextControl, PreviousControl, Run},
    palette,
    screens::{
        Navigate, Screen, action_items::ActionItems, analytics::Analytics, first_run::FirstRun,
        live::Live, meeting::Meeting, meetings::Meetings, search::Search, settings::Settings,
    },
    theme, ui,
};

const REFRESH_INTERVAL: Duration = Duration::from_secs(3);

pub fn bind_keys(cx: &mut App) {
    actions::bind_keys(cx);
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
    _toolbar: Option<Subscription>,
}

impl RoutedView {
    fn new<V: Render + EventEmitter<Navigate>>(
        view: Entity<V>,
        cx: &mut Context<AppShell>,
    ) -> Self {
        let navigation = cx.subscribe(&view, |shell, _, event, cx| shell.navigate(event.0, cx));
        let toolbar = (std::any::TypeId::of::<V>() == std::any::TypeId::of::<Meeting>()
            || std::any::TypeId::of::<V>() == std::any::TypeId::of::<ActionItems>())
        .then(|| cx.observe(&view, |_, _, cx| cx.notify()));
        Self {
            view: view.into(),
            _navigation: navigation,
            _toolbar: toolbar,
        }
    }
}

#[derive(Default, PartialEq, Eq)]
struct RailStatus {
    meetings_today: Option<i64>,
    open_items: Option<i64>,
    recording_since: Option<DateTime<Utc>>,
    connected: bool,
}

impl RailStatus {
    fn load(data: &AppData) -> Self {
        let connected = web_api::ops::bot_status(&data.state, false)["connected"] == true;
        let Some(guild) = data.guild_id.as_deref() else {
            return Self {
                connected,
                ..Self::default()
            };
        };
        let counts = data.store.with_connection(|db| Ok(db.query_row(
            "SELECT (SELECT count(*) FROM meetings WHERE guild_id = ?1
                      AND date(started_at, 'localtime') = date('now', 'localtime')),
                    (SELECT count(*) FROM todos WHERE guild_id = ?1 AND done = 0 AND deleted_at IS NULL)",
            [guild],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)).ok();
        let meetings_today = counts.map(|(meetings, _)| meetings);
        let open_items = counts.map(|(_, items)| items);
        let recording_since = data.state.bot.as_ref().and_then(|bot| {
            bot.live_meetings()
                .iter()
                .filter(|meeting| meeting.guild_id == guild && meeting.phase == "recording")
                .filter_map(|meeting| web_api::ops::parse_utc(&meeting.started_at))
                .min()
        });
        Self {
            meetings_today,
            open_items,
            recording_since,
            connected,
        }
    }
}

pub struct AppShell {
    data: AppData,
    focus: FocusHandle,
    guilds: Vec<Guild>,
    guild_menu_open: bool,
    loading_guilds: bool,
    guild_load_failed: bool,
    rail: RailStatus,
    setup_gaps: Vec<setup_gaps::SetupGap>,
    route: Screen,
    routed: RoutedView,
    meetings: Option<Entity<Meetings>>,
    _refresh: Task<()>,
    _activation: Subscription,
    _focus_lost: Subscription,
}

impl AppShell {
    pub fn new(data: AppData, route: Screen, window: &mut Window, cx: &mut Context<Self>) -> Self {
        actions::install_menu(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let focus_lost = cx.on_focus_lost(window, |shell, window, cx| {
            if let Some(target) = window.focus_lost_restore_target(cx)
                && shell.focus.contains(&target, window)
            {
                target.focus(window, cx);
                window.defer(cx, |window, _| window.refresh());
            }
        });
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
            focus,
            guilds: Vec::new(),
            guild_menu_open: false,
            loading_guilds: false,
            guild_load_failed: false,
            rail: RailStatus::default(),
            setup_gaps: Vec::new(),
            route,
            routed,
            meetings,
            _refresh: refresh,
            _activation: activation,
            _focus_lost: focus_lost,
        };
        shell.refresh_guilds(cx);
        shell
    }

    /// Selects a Settings section by its stable slug, without pointer input.
    pub fn select_settings_section(&self, slug: &str, cx: &mut App) -> bool {
        self.routed
            .view
            .clone()
            .downcast::<Settings>()
            .is_ok_and(|view| view.update(cx, |view, cx| view.select_section(slug, cx)))
    }

    pub(crate) fn meeting(&self) -> Option<Entity<Meeting>> {
        self.routed.view.clone().downcast::<Meeting>().ok()
    }

    /// Opens the current meeting's transcript without changing focus.
    pub fn show_transcript(&self, cx: &mut App) {
        if let Some(view) = self.meeting() {
            view.update(cx, Meeting::show_transcript);
        }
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

    pub(crate) fn navigate_to(
        &mut self,
        route: Screen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if route != self.route {
            self.focus.focus(window, cx);
            self.navigate(route, cx);
        }
    }

    pub(crate) fn run_action(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if self.route == Screen::FirstRun
            || (self.guild_menu_open && id != Id::Back)
            || (window.root::<Root>().flatten().is_some() && window.has_active_dialog(cx))
        {
            return;
        }
        match id {
            Id::Navigate(route) => self.navigate_to(route, window, cx),
            Id::FocusSearch => {
                self.navigate_to(Screen::Search, window, cx);
                if let Ok(view) = self.routed.view.clone().downcast::<Search>() {
                    view.update(cx, |view, cx| view.focus_input(window, cx));
                }
            }
            Id::Palette => {
                let available = actions::TABLE
                    .iter()
                    .filter(|entry| entry.id != Id::Palette && self.action_available(entry.id, cx))
                    .map(|entry| entry.id)
                    .collect();
                palette::open(&self.data, cx.weak_entity(), available, window, cx);
            }
            Id::Shortcuts => actions::show_shortcuts(window, cx),
            Id::Back if self.guild_menu_open => self.dismiss_guild_menu(cx),
            Id::Back if matches!(self.route, Screen::Meeting(_)) => {
                if self
                    .meeting()
                    .is_some_and(|view| view.read(cx).ask_has_focus(window, cx))
                {
                    self.focus.focus(window, cx);
                } else {
                    self.navigate_to(Screen::Meetings, window, cx);
                }
            }
            Id::Back => {}
            _ => match self.route {
                Screen::Meetings => {
                    if let Some(meetings) = &self.meetings {
                        meetings.update(cx, |view, cx| view.run_action(id, window, cx));
                    }
                }
                Screen::Meeting(_) => {
                    if let Some(meeting) = self.meeting() {
                        meeting.update(cx, |view, cx| view.run_action(id, window, cx));
                    }
                }
                Screen::ActionItems => {
                    if let Ok(view) = self.routed.view.clone().downcast::<ActionItems>() {
                        view.update(cx, |view, cx| view.run_action(id, window, cx));
                    }
                }
                Screen::Search => {
                    if let Ok(view) = self.routed.view.clone().downcast::<Search>() {
                        view.update(cx, |view, cx| view.run_action(id, window, cx));
                    }
                }
                _ => {}
            },
        }
    }

    fn list_selection_focused(&self, window: &Window, cx: &App) -> bool {
        match self.route {
            Screen::Meetings => self
                .meetings
                .as_ref()
                .is_some_and(|view| view.read(cx).selection_focus.is_focused(window)),
            Screen::ActionItems => self
                .routed
                .view
                .clone()
                .downcast::<ActionItems>()
                .is_ok_and(|view| view.read(cx).selection_focus.is_focused(window)),
            Screen::Search => self
                .routed
                .view
                .clone()
                .downcast::<Search>()
                .is_ok_and(|view| view.read(cx).selection_focus.is_focused(window)),
            _ => false,
        }
    }

    fn action_available(&self, id: Id, cx: &App) -> bool {
        match id {
            Id::Navigate(_) | Id::FocusSearch | Id::Palette | Id::Shortcuts => true,
            Id::Back => matches!(self.route, Screen::Meeting(_)),
            _ => match self.route {
                Screen::Meetings => self
                    .meetings
                    .as_ref()
                    .is_some_and(|view| view.read(cx).action_available(id)),
                Screen::Meeting(_) => self
                    .meeting()
                    .is_some_and(|view| view.read(cx).action_available(id)),
                Screen::ActionItems => self
                    .routed
                    .view
                    .clone()
                    .downcast::<ActionItems>()
                    .is_ok_and(|view| view.read(cx).action_available(id)),
                Screen::Search => self
                    .routed
                    .view
                    .clone()
                    .downcast::<Search>()
                    .is_ok_and(|view| view.read(cx).action_available(id)),
                _ => false,
            },
        }
    }

    fn key_context(&self) -> &'static str {
        if self.route == Screen::FirstRun {
            return "";
        }
        if self.guild_menu_open {
            return "Parley ParleyMenu";
        }
        match self.route {
            Screen::Meetings => "Parley ParleyList ParleyMeetings",
            Screen::ActionItems => "Parley ParleyList ParleyItems",
            Screen::Search => "Parley ParleyList",
            Screen::Meeting(_) => "Parley ParleyDetail",
            _ => "Parley",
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
            self.rail = RailStatus {
                connected: self.rail.connected,
                ..RailStatus::default()
            };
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
                RailStatus::load(&data),
                setup_gaps::find(&data),
                data.guild_id,
            )
        });
        cx.spawn(async move |shell, cx| {
            let (result, rail, gaps, guild_id) = task.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.loading_guilds = false;
                if guild_id != shell.data.guild_id {
                    return;
                }
                if shell.rail != rail || shell.setup_gaps != gaps || rail.recording_since.is_some()
                {
                    shell.rail = rail;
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
                        if shell.data.guild_id.is_some() {
                            shell.refresh_guilds(cx);
                        }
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

impl AppShell {
    fn toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let tools =
            (self.route != Screen::FirstRun).then(|| {
                div().flex().items_center().flex_shrink_0().children(
                    [Id::Palette, Id::Shortcuts].map(|id| {
                        let entry = actions::entry(id);
                        ui::icon_button(entry.label, entry.icon, entry.label, ui::Variant::Quiet)
                            .tooltip(entry.tip())
                            .on_click(cx.listener(move |shell, _, window, cx| {
                                shell.run_action(id, window, cx)
                            }))
                    }),
                )
            });
        if let Some(meeting) = self.meeting() {
            return meeting.update(cx, |view, cx| {
                view.toolbar(cx).children(tools).into_any_element()
            });
        }
        let actions = (self.route == Screen::ActionItems).then(|| {
            let items = self
                .routed
                .view
                .clone()
                .downcast::<ActionItems>()
                .ok()
                .unwrap();
            items.update(cx, |view, cx| view.toolbar_actions(cx).into_any_element())
        });
        ui::toolbar(
            ui::toolbar_title(self.route.title()),
            div()
                .children(actions)
                .when(self.route == Screen::FirstRun, |right| {
                    right.child(theme::wordmark())
                }),
        )
        .children(tools)
        .when(
            cfg!(target_os = "macos") && self.route == Screen::FirstRun,
            |toolbar| toolbar.pl(px(theme::TRAFFIC_LIGHT_CLEARANCE)),
        )
        .into_any_element()
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if window.focused(cx).is_none() {
            self.focus.focus(window, cx);
        }
        let toolbar = self.toolbar(cx);
        theme::BODY
            .style(
                div()
                    .id("parley-shell")
                    .key_context(self.key_context())
                    .track_focus(&self.focus)
                    .role(Role::Application)
                    .aria_label("Parley"),
            )
            .size_full()
            .flex()
            .bg(rgb(theme::GROUND))
            .text_color(rgb(theme::PAPER))
            .on_action(cx.listener(|_, _: &NextControl, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &PreviousControl, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|shell, action: &Run, window, cx| {
                if matches!(action.0, Id::Open | Id::DeleteMeeting | Id::DeleteItem)
                    && !shell.list_selection_focused(window, cx)
                {
                    cx.propagate();
                } else {
                    shell.run_action(action.0, window, cx);
                }
            }))
            .when(self.route != Screen::FirstRun, |shell| {
                shell.child(sidebar::render(self, window, cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(toolbar)
                    .when(
                        !matches!(self.route, Screen::FirstRun | Screen::Settings)
                            && !self.setup_gaps.is_empty(),
                        |content| content.child(setup_gaps::banner(&self.setup_gaps, cx)),
                    )
                    .child(
                        div().flex().justify_center().flex_1().min_h_0().child(
                            div()
                                .w_full()
                                .max_w(px(theme::CONTENT_MAX))
                                .h_full()
                                .child(self.routed.view.clone()),
                        ),
                    ),
            )
    }
}
