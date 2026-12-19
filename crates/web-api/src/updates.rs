//! Checks GitHub for a newer Parley release on the schedule chosen in Settings.

use serde::Deserialize;
use std::{
    sync::{Mutex, MutexGuard},
    time::Duration,
};
use tokio::sync::Notify;

use crate::{AppState, Error, Result};

/// The version this binary was built from. Release tags are `v` plus this version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPOSITORY: &str = "https://github.com/SakethKanchi/parley";
const LATEST_RELEASE: &str = "https://api.github.com/repos/SakethKanchi/parley/releases/latest";
const DAY: u64 = 24 * 60 * 60;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Frequency {
    Daily,
    Weekly,
    Monthly,
    Off,
}

impl Frequency {
    pub const ALL: [Self; 4] = [Self::Daily, Self::Weekly, Self::Monthly, Self::Off];

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|frequency| frequency.slug() == value)
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
            Self::Off => "off",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Daily => "Every day",
            Self::Weekly => "Every week",
            Self::Monthly => "Every month",
            Self::Off => "Never",
        }
    }

    fn interval(self) -> Option<Duration> {
        let days = match self {
            Self::Daily => 1,
            Self::Weekly => 7,
            Self::Monthly => 30,
            Self::Off => return None,
        };
        Some(Duration::from_secs(days * DAY))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Normalized `major.minor.patch`, without the tag's `v`.
    pub version: String,
}

impl Release {
    pub fn url(&self) -> String {
        format!("{REPOSITORY}/releases/tag/v{}", self.version)
    }
}

#[derive(Clone, Default)]
pub(crate) struct Status {
    /// The latest published release; `None` before the first check or when none exists.
    pub latest: Option<Release>,
    /// ISO time of the last finished check.
    pub checked_at: Option<String>,
    pub failed: bool,
}

pub struct Updates {
    source: String,
    frequency: Mutex<Frequency>,
    status: Mutex<Status>,
    changed: Notify,
}

impl Updates {
    pub fn new(frequency: Frequency) -> Self {
        Self {
            source: LATEST_RELEASE.into(),
            frequency: Mutex::new(frequency),
            status: Mutex::default(),
            changed: Notify::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_source(frequency: Frequency, source: String) -> Self {
        Self {
            source,
            ..Self::new(frequency)
        }
    }

    pub fn frequency(&self) -> Frequency {
        *lock(&self.frequency)
    }

    pub(crate) fn set_frequency(&self, frequency: Frequency) {
        *lock(&self.frequency) = frequency;
        self.changed.notify_one();
    }

    pub(crate) fn status(&self) -> Status {
        lock(&self.status).clone()
    }

    /// The latest published release, once a check has found one.
    pub fn latest(&self) -> Option<Release> {
        lock(&self.status).latest.clone()
    }

    /// The latest release when it is newer than this build.
    pub fn available(&self) -> Option<Release> {
        lock(&self.status)
            .latest
            .clone()
            .filter(|release| newer(&release.version, VERSION))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Checks on the saved schedule until the process exits. A schedule change restarts the wait.
// shortcut: the schedule restarts with the process, so each restart checks once; persist the last check time if restarts become frequent.
pub async fn run(state: AppState) {
    loop {
        let changed = state.updates.changed.notified();
        match state.updates.frequency().interval() {
            Some(interval) => {
                if check(&state).await.is_err() {
                    eprintln!("[updates] could not check GitHub for a new release");
                }
                let _ = tokio::time::timeout(interval, changed).await;
            }
            None => changed.await,
        }
    }
}

pub async fn check(state: &AppState) -> Result<()> {
    let result = fetch(&state.updates.source).await;
    let checked_at = chrono::DateTime::from_timestamp_millis((state.clock)() as i64)
        .map(|time| time.to_rfc3339());
    let mut status = lock(&state.updates.status);
    status.checked_at = checked_at;
    status.failed = result.is_err();
    match result {
        Ok(latest) => {
            status.latest = latest;
            Ok(())
        }
        Err(_) => Err(Error::upstream("Could not reach GitHub. Try again later.")),
    }
}

async fn fetch(source: &str) -> reqwest::Result<Option<Release>> {
    #[derive(Deserialize)]
    struct Latest {
        tag_name: String,
    }
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(concat!("parley/", env!("CARGO_PKG_VERSION")))
        .build()?
        .get(source)
        .header("accept", "application/vnd.github+json")
        .send()
        .await?;
    // GitHub answers 404 until the first release is published.
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let latest: Latest = response.error_for_status()?.json().await?;
    // Ignore tags that are not plain `vX.Y.Z`; the tag also builds the release link.
    Ok(
        parse(&latest.tag_name).map(|[major, minor, patch]| Release {
            version: format!("{major}.{minor}.{patch}"),
        }),
    )
}

fn parse(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.strip_prefix('v').unwrap_or(version).split('.');
    let mut numbers = [0; 3];
    for number in &mut numbers {
        *number = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(numbers)
}

fn newer(candidate: &str, current: &str) -> bool {
    matches!((parse(candidate), parse(current)), (Some(candidate), Some(current)) if candidate > current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_release_versions_numerically() {
        assert!(newer("v3.0.1", "3.0.0"));
        assert!(newer("3.10.0", "3.9.9"));
        assert!(newer("v4.0.0", "3.99.99"));
        assert!(!newer("v3.0.0", "3.0.0"));
        assert!(!newer("v2.9.9", "3.0.0"));
        assert!(!newer("v3.1.0-rc.1", "3.0.0"));
        assert!(!newer("v3.1", "3.0.0"));
        assert!(!newer("latest", "3.0.0"));
    }
}
