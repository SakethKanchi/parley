#[cfg(test)]
mod tests;
mod view;

use std::{fs, time::Duration};

use gpui::{AppContext, Context, Entity, EventEmitter, SharedString, Task, Window};
use gpui_component::input::InputState;
use web_api::ops::{CONNECTION_ERROR, discord_invite_url, save_connection, setup_credentials};

use crate::AppData;

use super::{Navigate, Screen};

const COMPLETE: &str = ".first-run-complete";
const COMPLETION_ERROR: &str =
    "Could not save setup progress. Check that Parley can write to its data folder.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Create,
    Credentials,
    Invite,
}

impl Step {
    fn from_credentials(token_set: bool, client_id: &str) -> Self {
        if token_set && discord_invite_url(client_id).is_some() {
            Self::Invite
        } else if token_set || !client_id.is_empty() {
            Self::Credentials
        } else {
            Self::Create
        }
    }
}

fn credentials(data: &AppData) -> (bool, String) {
    let env = data.state.env.read().unwrap();
    (
        !env.settings.discord_token().is_empty(),
        env.settings.discord_client_id.clone(),
    )
}

pub fn initial_screen(data: &AppData, keychain_unavailable: bool) -> Screen {
    let (token_set, client_id) = credentials(data);
    let marker = data.state.data_dir.join(COMPLETE);
    if marker.is_file() {
        if Step::from_credentials(token_set, &client_id) == Step::Invite {
            return Screen::Meetings;
        }
        if !keychain_unavailable {
            // Missing credentials are intentional only when the keychain could be read.
            if let Err(error) = fs::remove_file(marker) {
                eprintln!("Could not reset setup progress: {error}");
            }
        }
    }
    Screen::FirstRun
}

struct Form {
    token: Entity<InputState>,
    client_id: Entity<InputState>,
    _subscriptions: [gpui::Subscription; 2],
}

pub struct FirstRun {
    data: AppData,
    step: Step,
    token_set: bool,
    client_id: String,
    form: Option<Form>,
    issue: Option<SharedString>,
    busy: bool,
    _status_poll: Task<()>,
}

impl FirstRun {
    pub fn new(data: AppData, _route: Screen, cx: &mut Context<Self>) -> Self {
        let (token_set, client_id) = credentials(&data);
        let executor = cx.background_executor().clone();
        let poll = cx.spawn(async move |this, cx| {
            loop {
                executor.timer(Duration::from_secs(2)).await;
                if this
                    .update(cx, |setup, cx| {
                        if setup.step == Step::Invite {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            data,
            step: Step::from_credentials(token_set, &client_id),
            token_set,
            client_id,
            form: None,
            issue: None,
            busy: false,
            _status_poll: poll,
        }
    }

    fn show(&mut self, step: Step, cx: &mut Context<Self>) {
        self.step = step;
        self.issue = None;
        if step != Step::Credentials {
            self.form = None;
        }
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_ref().filter(|_| !self.busy) else {
            return;
        };
        let token = form.token.read(cx).value();
        let client_id = form.client_id.read(cx).value();
        let patch = match setup_credentials(&token, &client_id, self.token_set) {
            Ok(patch) => patch,
            Err(issue) => {
                self.issue = Some(issue.message.into());
                let input = if issue.field == "token" {
                    &form.token
                } else {
                    &form.client_id
                };
                input.update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
                return;
            }
        };
        self.busy = true;
        self.issue = None;
        cx.notify();
        let task = self
            .data
            .spawn(save_connection(self.data.state.clone(), patch));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |setup, window, cx| {
                setup.busy = false;
                match result {
                    Ok(Ok(update)) => {
                        setup.token_set = update.connection.discord_token.set;
                        setup.client_id = update.connection.discord_client_id.value;
                        setup.show(Step::Invite, cx);
                        if update.bot_result["ok"] != true {
                            setup.issue = Some(CONNECTION_ERROR.into());
                        }
                        if cx.has_global::<crate::secrets::KeychainUnavailable>() {
                            cx.remove_global::<crate::secrets::KeychainUnavailable>();
                        }
                    }
                    Ok(Err(error)) if error.status().as_u16() == 400 => {
                        setup.issue = Some(error.message().to_owned().into());
                        if error.message() == "Value contains illegal control characters."
                            && let Some(form) = &setup.form
                        {
                            form.token.update(cx, |input, cx| input.focus(window, cx));
                        }
                    }
                    _ => setup.issue = Some(CONNECTION_ERROR.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        let marker = self.data.state.data_dir.join(COMPLETE);
        let task = cx.background_spawn(async move { fs::File::create(marker) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |setup, cx| {
                setup.busy = false;
                if result.is_ok() {
                    cx.emit(Navigate(Screen::Meetings));
                } else {
                    setup.issue = Some(COMPLETION_ERROR.into());
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl EventEmitter<Navigate> for FirstRun {}
