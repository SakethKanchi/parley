use std::{borrow::Cow, cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use gpui::App;
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::{
    Icon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};
#[cfg(windows)]
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
use web_api::BotControl;

#[cfg(windows)]
use super::ICON_SVG;
use super::{Availability, Request, render_bgra, status_text};

#[cfg(windows)]
const ICON_SIZE: i32 = 32;
// 18 points at 2x, the menu bar's icon height.
#[cfg(target_os = "macos")]
const ICON_SIZE: i32 = 36;

/// The mark's bars without the dark tile. macOS draws a template image from its alpha in
/// the menu bar's own color.
#[cfg(target_os = "macos")]
const TEMPLATE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="43 43 170 170"><rect x="47" y="65" width="99" height="27" rx="13.5"/><rect x="83" y="114.5" width="126" height="27" rx="13.5"/><rect x="47" y="164" width="72" height="27" rx="13.5"/></svg>"#;

/// Shows the tray icon on Windows or the menu bar icon on macOS. Both deliver clicks
/// through the main thread's event loop, which GPUI runs.
pub fn start(
    cx: &mut App,
    requests: UnboundedSender<Request>,
    availability: Arc<Availability>,
    bot: Option<Arc<dyn BotControl>>,
) -> anyhow::Result<()> {
    let open = MenuItem::new("Open Parley", true, None);
    let status = MenuItem::new("Idle", false, None);
    let quit = MenuItem::new("Quit Parley", true, None);
    let menu = Menu::new();
    menu.append_items(&[&open, &status, &PredefinedMenuItem::separator(), &quit])?;

    #[cfg(windows)]
    let rgba = render_bgra(ICON_SVG, ICON_SIZE)?
        .into_iter()
        .flat_map(|[b, g, r, a]| [r, g, b, a])
        .collect();
    #[cfg(target_os = "macos")]
    let rgba = render_bgra(TEMPLATE_SVG, ICON_SIZE)?
        .into_iter()
        .flat_map(|[_, _, _, a]| [0, 0, 0, a])
        .collect();
    let image = Icon::from_rgba(rgba, ICON_SIZE as u32, ICON_SIZE as u32)?;
    let builder = TrayIconBuilder::new()
        .with_id("parley-desktop")
        .with_tooltip("Parley")
        .with_menu(Box::new(menu));
    // On Windows a click opens the window; a Mac status item opens its menu on click.
    #[cfg(windows)]
    let builder = builder.with_icon(image).with_menu_on_left_click(false);
    #[cfg(target_os = "macos")]
    let builder = builder.with_icon_templated(image);
    let icon = builder.build()?;

    let (open_id, quit_id) = (open.id().clone(), quit.id().clone());
    let menu_requests = requests.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if event.id == open_id {
            let _ = menu_requests.send(Request::Open);
        } else if event.id == quit_id {
            let _ = menu_requests.send(Request::Quit);
        }
    })));
    #[cfg(windows)]
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let _ = requests.send(Request::Open);
        }
    }));
    availability.set_online();

    // Remove the icon on quit, or Windows keeps a dead one until the pointer passes over it.
    let icon = Rc::new(RefCell::new(Some(icon)));
    cx.on_app_quit({
        let icon = icon.clone();
        move |_| {
            icon.borrow_mut().take();
            availability.set_offline();
            async {}
        }
    })
    .detach();

    cx.spawn(async move |cx| {
        let mut current = Cow::Borrowed("Idle");
        loop {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let meetings = match bot.clone() {
                Some(bot) => {
                    cx.background_executor()
                        .spawn(async move { bot.live_meetings() })
                        .await
                }
                None => Vec::new(),
            };
            let next = status_text(&meetings);
            if next == current {
                continue;
            }
            let icon = icon.borrow();
            let Some(icon) = icon.as_ref() else {
                break;
            };
            status.set_text(&next);
            let _ = icon.set_tooltip(Some(format!("Parley: {next}")));
            current = next;
        }
    })
    .detach();
    Ok(())
}
