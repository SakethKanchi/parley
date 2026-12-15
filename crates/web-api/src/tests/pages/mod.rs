//! Route tests for the server-rendered dashboard. One file per page; shared setup lives here.

mod account;
mod action_items;
mod analytics;
mod auth;
mod first_run;
mod live;
mod meeting;
mod meetings;
mod search;
mod settings;
mod shell;

use super::*;

const FORM: (&str, &str) = ("content-type", "application/x-www-form-urlencoded");

/// A state with the dashboard switched on and two named servers.
async fn dashboard() -> AppState {
    let mut state = state().await;
    state.dashboard_next = true;
    state.store.upsert_guild("g1", Some("Avengers")).unwrap();
    state.store.upsert_guild("g2", Some("Defenders")).unwrap();
    state
}

impl Client {
    async fn form(&self, path: &str, body: &str) -> TestResponse {
        self.raw("POST", path, Some(body), &[FORM]).await
    }
}

fn stylesheet(html: &str) -> &str {
    let start = html.find("/static/app.").expect("stylesheet link");
    let end = start + html[start..].find('"').unwrap();
    &html[start..end]
}
