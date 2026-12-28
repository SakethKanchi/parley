use std::{
    borrow::Cow,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

use gpui::{DevicePixels, SvgRenderer, SvgSize, size};
use web_api::LiveMeeting;

use crate::Icons;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::run;

#[cfg(any(windows, target_os = "macos"))]
mod native;
#[cfg(any(windows, target_os = "macos"))]
pub use native::start;

pub enum Request {
    Open,
    Quit,
}

/// Whether a tray icon is showing, so closing the window can keep Parley running.
#[derive(Default)]
pub struct Availability(AtomicU8);

impl Availability {
    #[cfg(target_os = "linux")]
    const PENDING: u8 = 0;
    const ONLINE: u8 = 1;
    const OFFLINE: u8 = 2;

    pub fn is_online(&self) -> bool {
        self.0.load(Ordering::Relaxed) == Self::ONLINE
    }

    fn set_online(&self) {
        self.0.store(Self::ONLINE, Ordering::Relaxed);
    }

    fn set_offline(&self) {
        self.0.store(Self::OFFLINE, Ordering::Relaxed);
    }

    #[cfg(target_os = "linux")]
    fn set_online_if_pending(&self) {
        let _ = self.0.compare_exchange(
            Self::PENDING,
            Self::ONLINE,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }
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

/// The app icon: the mark's bars on its dark tile.
#[cfg(any(target_os = "linux", windows))]
const ICON_SVG: &[u8] = include_bytes!("../../../crates/web-api/assets/icon.svg");

/// An SVG as square BGRA pixels, the order GPUI renders.
fn render_bgra(svg: &[u8], px: i32) -> anyhow::Result<Vec<[u8; 4]>> {
    let renderer = SvgRenderer::new(Arc::new(Icons));
    let svg = renderer.parse_svg(svg)?;
    let image = renderer.render_parsed(
        &svg,
        SvgSize::ExactSize(size(DevicePixels(px), DevicePixels(px))),
    )?;
    Ok(image
        .as_bytes(0)
        .expect("an SVG raster has one frame")
        .as_chunks::<4>()
        .0
        .to_vec())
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
