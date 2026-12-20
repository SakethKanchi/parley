use std::{borrow::Cow, cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use gpui::App;
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};
use web_api::BotControl;

use super::{Availability, Request, icon_bgra, status_text};

const ICON_SIZE: i32 = 32;

/// Shows the tray icon. Windows delivers its clicks through the message loop of the
/// thread that created it, and GPUI's loop on the main thread dispatches them.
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

    let rgba = icon_bgra(ICON_SIZE)?
        .into_iter()
        .flat_map(|[b, g, r, a]| [r, g, b, a])
        .collect();
    let icon = TrayIconBuilder::new()
        .with_id("parley-desktop")
        .with_tooltip("Parley")
        .with_icon(Icon::from_rgba(rgba, ICON_SIZE as u32, ICON_SIZE as u32)?)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;

    let (open_id, quit_id) = (open.id().clone(), quit.id().clone());
    let menu_requests = requests.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if event.id == open_id {
            let _ = menu_requests.send(Request::Open);
        } else if event.id == quit_id {
            let _ = menu_requests.send(Request::Quit);
        }
    })));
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
