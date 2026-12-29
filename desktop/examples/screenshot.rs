//! Renders one app screen offscreen to a PNG, over a seeded demo data folder, with a stand-in
//! Discord bot so live states render without Discord. See `scripts/screenshot.sh`.
//!
//!   PARLEY_DATA_DIR=/tmp/demo cargo run --example screenshot -- out.png [ROUTE]
//!
//! ROUTE: a meeting id, or one of meetings, live, action-items, search, analytics, settings,
//! first-run. For first-run, set `PARLEY_SCREENSHOT_SETUP` to `credentials` or `invite`
//! to render that step without contacting Discord.
//! Set PARLEY_SCREENSHOT_QUERY to enter and submit a query on the Search screen.
//! For the seeded launch meeting, set `PARLEY_SCREENSHOT_TRANSCRIPT=1` to select Transcript.
//! For Settings, set `PARLEY_SCREENSHOT_SETTINGS_TAB` to the section slug.
//! Set `PARLEY_SCREENSHOT_SIZE=900x600` to override the default viewport.
//! Set `PARLEY_SCREENSHOT_THEME=dark` or `light` to override the app's preferred appearance.
//! Set `PARLEY_SCREENSHOT_INTERACTION` to `palette`, `shortcuts`, `selected`, `dialog` or `toast`.

use std::{env, io, path::PathBuf, sync::Arc};

use async_trait::async_trait;
use gpui::{AppContext, HeadlessAppContext, px, size};
use gpui_component::{Root, WindowExt, notification::Notification};
use gpui_platform::{current_headless_renderer, current_platform};
use parley_desktop::{AppData, AppShell, Icons, Screen, bind_keys, theme};
use serde_json::{Value, json};
use store::{Store, config::GuildConfig};
use web_api::{BotControl, Channel, LiveMeeting, VoiceMember};

/// A placeholder Discord application ID for the setup and settings renders.
const DEMO_APP_ID: &str = "123456789012345678";

fn main() -> anyhow::Result<()> {
    let mut args = env::args().skip(1);
    let output = args
        .next()
        .ok_or_else(|| io::Error::other("pass an output PNG path"))?;
    let route = match args.next().as_deref() {
        None | Some("meetings") => Screen::Meetings,
        Some("live") => Screen::Live,
        Some("action-items") => Screen::ActionItems,
        Some("search") => Screen::Search,
        Some("analytics") => Screen::Analytics,
        Some("settings") => Screen::Settings,
        Some("first-run") => Screen::FirstRun,
        Some(id) => Screen::Meeting(id.parse()?),
    };
    let data_dir = PathBuf::from(
        env::var_os("PARLEY_DATA_DIR")
            .ok_or_else(|| io::Error::other("set PARLEY_DATA_DIR to a demo directory"))?,
    );
    let store = Arc::new(Store::open(data_dir.join("meetings.db"))?);
    let tokio = tokio::runtime::Runtime::new()?;
    let mut data = AppData::detached(store.clone(), data_dir, tokio.handle().clone())?;
    if let Ok(mode) = env::var("PARLEY_SCREENSHOT_THEME") {
        let choice = theme::ThemeChoice::parse(&mode).ok_or_else(|| {
            io::Error::other("PARLEY_SCREENSHOT_THEME must be system, dark or light")
        })?;
        data = data.with_theme_choice(choice);
    }
    data.state.bot = Some(Arc::new(DemoBot(store.clone())));
    if route == Screen::Settings {
        data.state.env.write().unwrap().settings.discord_client_id = DEMO_APP_ID.into();
    }
    if route == Screen::FirstRun {
        let mut env = data.state.env.write().unwrap();
        match env::var("PARLEY_SCREENSHOT_SETUP").as_deref() {
            Ok("credentials") => env.settings.discord_client_id = DEMO_APP_ID.into(),
            Ok("invite") => {
                env.settings = store::secrets::Settings::new(
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    "not-a-real-token".into(),
                    DEMO_APP_ID.into(),
                    String::new(),
                );
            }
            _ => {}
        }
    }
    data.guild_id = store
        .list_guilds()?
        .into_iter()
        .next()
        .map(|guild| guild.guild_id.into());
    let mut cx = HeadlessAppContext::with_platform(
        current_platform(true).text_system(),
        Arc::new(Icons),
        current_headless_renderer,
    );
    cx.update(|cx| -> gpui::Result<()> {
        theme::load_fonts(cx)?;
        theme::install_components(cx);
        bind_keys(cx);
        Ok(())
    })?;
    let dimensions = env::var("PARLEY_SCREENSHOT_SIZE").unwrap_or_else(|_| "1280x820".into());
    let (width, height) = dimensions
        .split_once('x')
        .ok_or_else(|| io::Error::other("PARLEY_SCREENSHOT_SIZE must be WxH"))?;
    let width: std::num::NonZeroU32 = width.parse()?;
    let height: std::num::NonZeroU32 = height.parse()?;
    let settings = env::var("PARLEY_SCREENSHOT_SETTINGS_TAB").ok();
    let transcript = env::var_os("PARLEY_SCREENSHOT_TRANSCRIPT").is_some();
    let mut selected = true;
    let window = cx.open_window(
        size(px(width.get() as f32), px(height.get() as f32)),
        |window, cx| {
            let shell = cx.new(|cx| AppShell::new(data, route, window, cx));
            shell.update(cx, |shell, cx| match route {
                Screen::Settings => {
                    if let Some(section) = &settings {
                        selected = shell.select_settings_section(section, cx);
                    }
                }
                Screen::Meeting(_) if transcript => shell.show_transcript(cx),
                _ => {}
            });
            cx.new(|cx| Root::new(shell, window, cx))
        },
    )?;
    cx.simulate_window_scale_factor_change(window.into(), 1.);
    if !selected {
        anyhow::bail!("Unknown Settings section: {}", settings.unwrap_or_default());
    }
    if route == Screen::Search
        && let Ok(query) = env::var("PARLEY_SCREENSHOT_QUERY")
    {
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            window.dispatch_keystroke(
                gpui::Keystroke {
                    key_char: Some(query),
                    ..Default::default()
                },
                cx,
            );
            window.dispatch_keystroke(gpui::Keystroke::parse("enter")?, cx);
            Ok::<_, gpui::InvalidKeystrokeError>(())
        })??;
    }
    let interaction = env::var("PARLEY_SCREENSHOT_INTERACTION").ok();
    // Let screens finish loads that run on the Tokio runtime.
    for _ in 0..20 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    cx.run_until_parked();
    if let Some(interaction) = interaction {
        let keys: &[_] = match interaction.as_str() {
            "palette" => &["secondary-k"],
            "shortcuts" => &["?"],
            "selected" => &["down"],
            "dialog" => &["down", "delete"],
            "toast" => &[],
            _ => anyhow::bail!("Unknown screenshot interaction: {interaction}"),
        };
        cx.update_window(window.into(), |_, window, cx| {
            if interaction == "toast" {
                window.push_notification(Notification::success("Meeting exported."), cx);
            }
            for key in keys {
                window.draw(cx).clear(cx);
                let key = gpui::Keystroke::parse_with_os(key, cx.platform_info().os)?;
                window.dispatch_keystroke(key, cx);
            }
            Ok::<_, gpui::InvalidKeystrokeError>(())
        })??;
        if interaction == "dialog" {
            for _ in 0..20 {
                cx.run_until_parked();
                if cx.update_window(window.into(), |_, window, cx| window.has_active_dialog(cx))? {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            anyhow::ensure!(
                cx.update_window(window.into(), |_, window, cx| window.has_active_dialog(cx))?,
                "No meeting deletion dialog opened"
            );
        }
        for _ in 0..20 {
            cx.advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))?;
        }
    }
    cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))?;
    cx.capture_screenshot(window.into())?.save(output)?;
    Ok(())
}

/// A connected bot whose live meetings are the seeded recording and processing meetings.
struct DemoBot(Arc<Store>);

#[async_trait]
impl BotControl for DemoBot {
    fn status(&self) -> Value {
        json!({"state":"ready","connected":true,"hasCreds":true,"user":{"tag":"Parley#0001","id":"demo"},"guildCount":1,"error":null})
    }
    async fn start(&self) -> Result<Value, String> {
        Ok(json!({"ok":true}))
    }
    async fn restart(&self) -> Result<Value, String> {
        self.start().await
    }
    async fn stop(&self) -> Result<Value, String> {
        self.start().await
    }
    fn live_meetings(&self) -> Vec<LiveMeeting> {
        self.0
            .find_orphaned_meetings()
            .unwrap_or_default()
            .into_iter()
            .map(|m| LiveMeeting {
                meeting_id: m.id,
                guild_id: m.guild_id.unwrap_or_default(),
                channel_id: m.channel_id.unwrap_or_default(),
                channel_name: m.channel_name.unwrap_or_default(),
                started_at: m.started_at.unwrap_or_default(),
                stopped_at: m.ended_at,
                phase: m.status,
            })
            .collect()
    }
    async fn stop_meeting(&self, _: &str, _: &str, _: Option<i64>) -> Result<Value, String> {
        Ok(json!({"ok":false,"error":"The demo bot cannot stop recordings."}))
    }
    fn guilds(&self) -> Vec<Channel> {
        self.0
            .get_guild_names()
            .unwrap_or_default()
            .into_iter()
            .map(|(id, name)| Channel { id, name })
            .collect()
    }
    fn voice_channels(&self, _: &str) -> Vec<Channel> {
        [
            ("901", "standup"),
            ("902", "playtest"),
            ("903", "afk"),
            ("904", "music"),
        ]
        .map(|(id, name)| Channel {
            id: id.into(),
            name: name.into(),
        })
        .into()
    }
    fn text_channels(&self, _: &str) -> Vec<Channel> {
        Vec::new()
    }
    fn voice_members(&self, _: &str, _: &str) -> Vec<VoiceMember> {
        Vec::new()
    }
    async fn deploy_commands(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    async fn deliver(
        &self,
        _: &store::Meeting,
        _: &GuildConfig,
        _: &summarizers::Notes,
        _: &[pipeline::TalkTime],
    ) -> Result<(), String> {
        Ok(())
    }
}
