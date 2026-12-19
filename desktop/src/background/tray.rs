use std::{
    borrow::Cow,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

use gpui::{DevicePixels, SvgRenderer, SvgSize, size};
use ksni::{
    Icon, OfflineReason, ToolTip, Tray, TrayMethods,
    menu::{MenuItem, StandardItem},
};
use tokio::{sync::mpsc::UnboundedSender, time};
use web_api::{BotControl, LiveMeeting};

use crate::Icons;

pub enum Request {
    Open,
    Quit,
}

#[derive(Default)]
pub struct Availability(AtomicU8);

impl Availability {
    const PENDING: u8 = 0;
    const ONLINE: u8 = 1;
    const OFFLINE: u8 = 2;

    pub fn is_online(&self) -> bool {
        self.0.load(Ordering::Relaxed) == Self::ONLINE
    }
}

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
        self.availability
            .0
            .store(Availability::ONLINE, Ordering::Relaxed);
    }

    fn watcher_offline(&self, _reason: OfflineReason) -> bool {
        self.availability
            .0
            .store(Availability::OFFLINE, Ordering::Relaxed);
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
    let _ = availability.0.compare_exchange(
        Availability::PENDING,
        Availability::ONLINE,
        Ordering::Relaxed,
        Ordering::Relaxed,
    );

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
    availability
        .0
        .store(Availability::OFFLINE, Ordering::Relaxed);
    Ok(())
}

fn status_text(meetings: &[LiveMeeting]) -> Cow<'static, str> {
    if let Some(meeting) = meetings.iter().find(|meeting| meeting.phase == "recording") {
        if meeting.channel_name.trim().is_empty() {
            "Recording in Unknown channel".into()
        } else {
            format!("Recording in #{}", meeting.channel_name).into()
        }
    } else if meetings.iter().any(|meeting| meeting.phase == "processing") {
        "Processing a meeting".into()
    } else {
        "Idle".into()
    }
}

fn raster_icons() -> anyhow::Result<Vec<Icon>> {
    let renderer = SvgRenderer::new(Arc::new(Icons));
    let svg = renderer.parse_svg(include_bytes!("../../../crates/web-api/assets/icon.svg"))?;
    [22, 32, 48]
        .into_iter()
        .map(|px| {
            let image = renderer.render_parsed(
                &svg,
                SvgSize::ExactSize(size(DevicePixels(px), DevicePixels(px))),
            )?;
            // GPUI returns BGRA, while StatusNotifierItem expects ARGB in network byte order.
            let data = image
                .as_bytes(0)
                .expect("an SVG raster has one frame")
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|&[b, g, r, a]| [a, r, g, b])
                .collect();
            Ok(Icon {
                width: px,
                height: px,
                data,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meeting(phase: &str, channel_name: &str) -> LiveMeeting {
        LiveMeeting {
            meeting_id: 1,
            guild_id: "guild".into(),
            channel_id: "channel".into(),
            channel_name: channel_name.into(),
            started_at: "2026-12-19T00:00:00Z".into(),
            stopped_at: None,
            phase: phase.into(),
        }
    }

    #[test]
    fn recording_takes_priority_over_processing() {
        assert_eq!(
            status_text(&[
                meeting("processing", "retro"),
                meeting("recording", "standup")
            ]),
            "Recording in #standup"
        );
    }

    #[test]
    fn status_falls_back_to_processing_then_idle() {
        assert_eq!(
            status_text(&[meeting("processing", "retro")]),
            "Processing a meeting"
        );
        assert_eq!(status_text(&[meeting("done", "retro")]), "Idle");
        assert_eq!(status_text(&[]), "Idle");
    }

    #[test]
    fn an_unnamed_recording_channel_matches_the_live_screen() {
        assert_eq!(
            status_text(&[meeting("recording", " ")]),
            "Recording in Unknown channel"
        );
    }
}
