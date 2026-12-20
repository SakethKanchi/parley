use std::{borrow::Cow, sync::Arc, time::Duration};

use ksni::{
    Icon, OfflineReason, ToolTip, Tray, TrayMethods,
    menu::{MenuItem, StandardItem},
};
use tokio::{sync::mpsc::UnboundedSender, time};
use web_api::BotControl;

use super::{Availability, ICON_SVG, Request, render_bgra, status_text};

struct ParleyTray {
    requests: UnboundedSender<Request>,
    availability: Arc<Availability>,
    pixmaps: Vec<Icon>,
    status: Cow<'static, str>,
}

impl Tray for ParleyTray {
    fn id(&self) -> String {
        "parley-desktop".into()
    }

    fn title(&self) -> String {
        "Parley".into()
    }

    // Use only the embedded mark: KDE also ships an icon named "parley".
    fn icon_pixmap(&self) -> Vec<Icon> {
        self.pixmaps.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        let mut description = String::with_capacity(self.status.len());
        for ch in self.status.chars() {
            match ch {
                '&' => description.push_str("&amp;"),
                '<' => description.push_str("&lt;"),
                '>' => description.push_str("&gt;"),
                _ => description.push(ch),
            }
        }
        ToolTip {
            title: self.title(),
            description,
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.requests.send(Request::Open);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Open Parley".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.requests.send(Request::Open);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.status.replace('_', "__"),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit Parley".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.requests.send(Request::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }

    fn watcher_online(&self) {
        self.availability.set_online();
    }

    fn watcher_offline(&self, _reason: OfflineReason) -> bool {
        self.availability.set_offline();
        true
    }
}

pub async fn run(
    requests: UnboundedSender<Request>,
    availability: Arc<Availability>,
    bot: Option<Arc<dyn BotControl>>,
) -> anyhow::Result<()> {
    let mut status = Cow::Borrowed("Idle");
    let handle = ParleyTray {
        requests,
        availability: availability.clone(),
        pixmaps: raster_icons()?,
        status: status.clone(),
    }
    .spawn()
    .await?;
    // ksni only calls watcher_online on re-registration; a callback can race startup.
    availability.set_online_if_pending();

    let mut refresh = time::interval(Duration::from_secs(3));
    refresh.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    loop {
        refresh.tick().await;
        if handle.is_closed() {
            break;
        }
        let meetings = bot
            .as_ref()
            .map_or_else(Vec::new, |bot| bot.live_meetings());
        let next = status_text(&meetings);
        if next != status {
            status = next;
            if handle
                .update(|tray| tray.status = status.clone())
                .await
                .is_none()
            {
                break;
            }
        }
    }
    availability.set_offline();
    Ok(())
}

fn raster_icons() -> anyhow::Result<Vec<Icon>> {
    [22, 32, 48]
        .into_iter()
        .map(|px| {
            // StatusNotifierItem expects ARGB in network byte order.
            let data = render_bgra(ICON_SVG, px)?
                .into_iter()
                .flat_map(|[b, g, r, a]| [a, r, g, b])
                .collect();
            Ok(Icon {
                width: px,
                height: px,
                data,
            })
        })
        .collect()
}
