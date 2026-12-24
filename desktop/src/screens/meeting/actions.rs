use std::{cell::RefCell, collections::BTreeSet, future::Future, path::PathBuf, rc::Rc};

use gpui::{
    App, Context, IntoElement, Role, SharedString, WeakEntity, Window, div, prelude::*, px, rgb,
};
use gpui_component::{
    Disableable, Icon, WindowExt, checkbox::Checkbox, dialog::DialogEntrance,
    notification::Notification,
};
use store::TodoPatch;
use web_api::{AppState, ops};

use crate::{AppData, theme, ui};

use super::{
    Meeting, MeetingChange, Navigate, Screen,
    model::{Detail, message},
    secondary,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Work {
    Retry,
    Delete,
    Merge,
    Export,
}

#[derive(Default)]
pub(super) struct Ask {
    pub pending: bool,
    pub answer: Option<Result<SharedString, SharedString>>,
}

impl Meeting {
    pub(crate) fn open_row_action(
        data: AppData,
        id: i64,
        action: super::Id,
        window: &mut Window,
        cx: &mut App,
        on_change: impl Fn(MeetingChange, &mut App) + 'static,
    ) -> WeakEntity<Self> {
        let handle = window.window_handle();
        let view = cx.new(|cx| {
            let mut view = Self::unloaded(data.clone(), id, cx);
            view.list_changed = Some(Box::new(on_change));
            view.window = Some(handle);
            view
        });
        let pending = view.downgrade();
        if action == super::Id::Export {
            view.update(cx, |view, cx| view.export(cx));
        } else {
            let task = data.spawn(Detail::load(data.state.clone(), id, None));
            window
                .spawn(cx, async move |cx| {
                    let result = task
                        .await
                        .map_err(anyhow::Error::from)
                        .and_then(|result| result);
                    let _ = cx.update(|window, cx| {
                        view.update(cx, |view, cx| match result {
                            Ok(Some(detail)) if detail.can_manage => {
                                view.detail = Some(detail);
                                view.run_action(action, window, cx);
                            }
                            Ok(_) => view.report_error(
                                "This meeting is no longer available for that action.",
                                cx,
                            ),
                            Err(error) => view.report_error(error.to_string(), cx),
                        })
                    });
                })
                .detach();
        }
        pending
    }

    fn report_error(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        if self.list_changed.is_some() {
            ui::notify(self.window, Notification::error(message), cx);
        } else {
            self.error = Some(message.into());
        }
        cx.notify();
    }

    pub(crate) fn action_available(&self, id: super::Id) -> bool {
        self.work.is_none()
            && self.detail.as_ref().is_some_and(|detail| match id {
                super::Id::Export => true,
                super::Id::Merge | super::Id::DeleteMeeting => detail.can_manage,
                _ => false,
            })
    }

    pub(crate) fn run_action(
        &mut self,
        id: super::Id,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.action_available(id) {
            match id {
                super::Id::Export => self.export(cx),
                super::Id::Merge => self.confirm_merge(window, cx),
                super::Id::DeleteMeeting => self.confirm_delete(window, cx),
                _ => {}
            }
        }
    }

    pub(super) fn header_actions(&self, detail: &Detail, cx: &Context<Self>) -> impl IntoElement {
        let busy = self.work.is_some();
        div()
            .id("meeting-actions")
            .role(Role::Group)
            .aria_label("Meeting actions")
            .flex()
            .items_center()
            .gap(px(theme::SPACE_1))
            .flex_shrink_0()
            .child(
                ui::button("meeting-export", ui::Variant::Quiet)
                    .icon(Icon::empty().path(super::app_actions::entry(super::Id::Export).icon))
                    .label("Export")
                    .tooltip(super::app_actions::entry(super::Id::Export).tip())
                    .accessibility_label("Export meeting as Markdown")
                    .loading(self.work == Some(Work::Export))
                    .disabled(busy)
                    .debug_selector(|| "export-meeting".into())
                    .on_click(cx.listener(|view, _, _, cx| view.export(cx))),
            )
            .when(detail.can_manage, |actions| {
                actions
                    .child(
                        ui::button("meeting-merge", ui::Variant::Quiet)
                            .icon(
                                Icon::empty()
                                    .path(super::app_actions::entry(super::Id::Merge).icon),
                            )
                            .label("Merge")
                            .tooltip(super::app_actions::entry(super::Id::Merge).tip())
                            .disabled(busy)
                            .loading(self.work == Some(Work::Merge))
                            .debug_selector(|| "open-merge-meeting".into())
                            .on_click(
                                cx.listener(|view, _, window, cx| view.confirm_merge(window, cx)),
                            ),
                    )
                    .child(
                        ui::button("meeting-delete", ui::Variant::quiet_danger(cx))
                            .icon(
                                Icon::empty()
                                    .path(super::app_actions::entry(super::Id::DeleteMeeting).icon),
                            )
                            .label("Delete")
                            .tooltip(super::app_actions::entry(super::Id::DeleteMeeting).label)
                            .disabled(busy)
                            .loading(self.work == Some(Work::Delete))
                            .debug_selector(|| "open-delete-meeting".into())
                            .on_click(
                                cx.listener(|view, _, window, cx| view.confirm_delete(window, cx)),
                            ),
                    )
            })
    }

    pub(super) fn retry(&mut self, cx: &mut Context<Self>) {
        self.run(
            Work::Retry,
            ops::start_retry(self.data.state.clone(), self.id),
            None,
            cx,
        );
    }

    fn run(
        &mut self,
        work: Work,
        operation: impl Future<Output = ops::Result<()>> + Send + 'static,
        change: Option<MeetingChange>,
        cx: &mut Context<Self>,
    ) {
        if self.work.is_some() {
            return;
        }
        self.work = Some(work);
        self.error = None;
        let task = self.data.spawn(operation);
        let keep_alive = self.list_changed.as_ref().map(|_| cx.entity());
        cx.spawn(async move |view, cx| {
            let _keep_alive = keep_alive;
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result.map_err(message));
            let _ = view.update(cx, |view, cx| {
                view.work = None;
                match result {
                    Ok(()) => {
                        let message = match work {
                            Work::Merge => "Meetings merged.",
                            Work::Delete => "Meeting deleted.",
                            _ => "Retry started.",
                        };
                        ui::notify(view.window, Notification::success(message), cx);
                        if let Some(changed) = &view.list_changed {
                            if let Some(change) = change {
                                changed(change, cx);
                            }
                        } else if work == Work::Delete {
                            cx.emit(Navigate(Screen::Meetings));
                        } else {
                            view.reload(cx);
                        }
                    }
                    Err(error) => view.report_error(error.to_string(), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_delete(&self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        let keep_alive = self.list_changed.as_ref().map(|_| cx.entity());
        let entrance = if keep_alive.is_some() {
            DialogEntrance::None
        } else {
            DialogEntrance::SlideDown
        };
        let title = self
            .detail
            .as_ref()
            .expect("delete requires a meeting")
            .title
            .clone();
        window.open_dialog(cx, move |dialog, _, _| {
            // The dialog owns the off-screen view until it closes.
            let _ = &keep_alive;
            let view = view.clone();
            dialog.title("Delete this meeting?").entrance(entrance)
                .child(secondary(format!("Delete {title}, its transcript, notes, action items and saved audio. This cannot be undone.")))
                .footer(div().flex().justify_end().gap(px(theme::SPACE_2))
                    .child(ui::button("cancel-meeting-delete", ui::Variant::Default).label("Cancel")
                        .on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(ui::button("confirm-meeting-delete", ui::Variant::Danger).label("Delete meeting")
                        .debug_selector(|| "confirm-delete-meeting".into())
                        .on_click(move |_, window, cx| {
                            let _ = view.update(cx, |meeting, cx| {
                                let state = meeting.data.state.clone();
                                let id = meeting.id;
                                meeting.run(Work::Delete, async move { ops::remove_dashboard_meeting(&state, id).await }, Some(MeetingChange::Deleted(id)), cx);
                            });
                            window.close_dialog(cx);
                        })))
        });
    }

    fn confirm_merge(&self, window: &mut Window, cx: &mut Context<Self>) {
        let detail = self.detail.as_ref().expect("merge requires a meeting");
        let links = detail.links.sources.clone();
        let title = format!("Merge into {}", detail.title);
        let selected = Rc::new(RefCell::new(BTreeSet::new()));
        let view = cx.weak_entity();
        let keep_alive = self.list_changed.as_ref().map(|_| cx.entity());
        let entrance = if keep_alive.is_some() {
            DialogEntrance::None
        } else {
            DialogEntrance::SlideDown
        };
        window.open_dialog(cx, move |dialog, _, _| {
            let _ = &keep_alive;
            let cancel = ui::button("cancel-meeting-merge", ui::Variant::Default).label("Cancel")
                .on_click(|_, window, cx| window.close_dialog(cx));
            let dialog = dialog.title(title.clone()).entrance(entrance);
            if links.is_empty() {
                return dialog.child(secondary("There are no other finished meetings in this server to merge."))
                    .footer(div().flex().justify_end().child(cancel));
            }
            let checked = selected.borrow();
            let list = div().id("merge-meeting-sources").role(Role::Group).aria_label("Meetings to merge")
                .max_h(px(240.)).overflow_y_scroll().children(links.iter().map(|link| {
                    let selected = selected.clone();
                    let id = link.id;
                    Checkbox::new(("merge-meeting-source", id as u64))
                        .w_full().py(px(theme::SPACE_2)).border_b_1().border_color(rgb(theme::active().rule))
                        .accessibility_label(link.title.clone()).checked(checked.contains(&id))
                        .debug_selector(|| format!("merge-source-{id}"))
                        .child(div().min_w_0().flex().flex_col().child(link.title.clone())
                            .when(link.date != link.title, |row| row.child(theme::META.style(div()).text_color(rgb(theme::active().muted)).child(link.date.clone()))))
                        .on_change(move |checked, window, _| {
                            if *checked { selected.borrow_mut().insert(id); } else { selected.borrow_mut().remove(&id); }
                            window.refresh();
                        })
                }));
            let submit = {
                let view = view.clone();
                let selected = selected.clone();
                ui::button("confirm-meeting-merge", ui::Variant::Danger).label("Merge selected meetings")
                    .disabled(checked.is_empty()).debug_selector(|| "confirm-merge-meeting".into())
                    .on_click(move |_, window, cx| {
                        let _ = view.update(cx, |meeting, cx| {
                            let sources = selected.borrow();
                            let target = meeting.id;
                            let state = meeting.data.state.clone();
                            let change = meeting.list_changed.as_ref().map(|_| MeetingChange::Merged {
                                target,
                                sources: sources.iter().copied().collect(),
                            });
                            meeting.run(
                                Work::Merge,
                                ops::start_merge(state, target, sources.iter().copied().map(Ok).collect()),
                                change,
                                cx,
                            );
                        });
                        window.close_dialog(cx);
                    })
            };
            dialog.child(div().flex().flex_col().gap(px(theme::SPACE_3))
                .child(secondary("Transcripts and attendees move here from the selected meetings. Parley deletes their notes and untouched action items and regenerates the notes for this meeting. This cannot be undone."))
                .child(list))
                .footer(div().flex().justify_end().gap(px(theme::SPACE_2)).child(cancel).child(submit))
        });
    }

    pub(super) fn toggle(&mut self, id: i64, done: bool, cx: &mut Context<Self>) {
        if !self.pending_todos.insert(id) {
            return;
        }
        let store = self.data.store.clone();
        let task = cx.background_spawn(async move {
            ops::apply_patch(
                &store,
                id,
                &TodoPatch {
                    done: Some(done),
                    ..Default::default()
                },
            )
        });
        self.error = None;
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                view.pending_todos.remove(&id);
                match result {
                    Ok(updated) => {
                        if let Some(todo) = view
                            .detail
                            .iter_mut()
                            .flat_map(|detail| &mut detail.todos)
                            .find(|todo| todo.id == id)
                        {
                            *todo = updated;
                        }
                    }
                    Err(error) => {
                        view.error = Some(
                            format!("Could not update the action item: {}", error.message()).into(),
                        )
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn ask_question(&mut self, question: String, cx: &mut Context<Self>) {
        if self.ask.pending {
            return;
        }
        if question.is_empty() {
            self.ask.answer = Some(Err("Type a question first.".into()));
            cx.notify();
            return;
        }
        let state = self.data.state.clone();
        let id = self.id;
        let task = self
            .data
            .spawn(async move { ops::ask_recording(&state, id, Ok(question)).await });
        self.ask.pending = true;
        self.ask.answer = None;
        cx.spawn(async move |view, cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result.map_err(message));
            let _ = view.update(cx, |view, cx| {
                view.ask = Ask {
                    pending: false,
                    answer: Some(
                        result
                            .map(Into::into)
                            .map_err(|error| error.to_string().into()),
                    ),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        if self.work.is_some() {
            return;
        }
        let Some(home) = dirs::home_dir() else {
            self.report_error("Parley could not find your home folder.", cx);
            return;
        };
        let downloads = dirs::download_dir().unwrap_or_else(|| home.join("Downloads"));
        let initial_folder = if downloads.is_dir() {
            &downloads
        } else {
            &home
        };
        let name = format!("meeting-{}.md", self.id);
        let dialog = cx.prompt_for_new_path(initial_folder, Some(&name));
        let state = self.data.state.clone();
        let id = self.id;
        let data = self.data.clone();
        self.work = Some(Work::Export);
        self.error = None;
        let keep_alive = self.list_changed.as_ref().map(|_| cx.entity());
        cx.spawn(async move |view, cx| {
            let _keep_alive = keep_alive;
            let saved = match dialog.await {
                Ok(Ok(None)) => None,
                Ok(Ok(Some(path))) => Some(data.spawn(save_markdown(state, id, path, false)).await),
                _ => Some(
                    data.spawn(save_markdown(state, id, downloads.join(name), true))
                        .await,
                ),
            };
            let _ = view.update(cx, |view, cx| {
                view.work = None;
                if let Some(result) = saved {
                    match result
                        .map_err(anyhow::Error::from)
                        .and_then(|result| result)
                    {
                        Ok(path) => ui::notify(
                            view.window,
                            Notification::success(format!("Saved Markdown to {}", path.display())),
                            cx,
                        ),
                        Err(error) => {
                            view.report_error(format!("Could not export Markdown: {error}"), cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

pub(super) async fn save_markdown(
    state: AppState,
    id: i64,
    path: PathBuf,
    downloads_fallback: bool,
) -> anyhow::Result<PathBuf> {
    let markdown = ops::download_markdown(&state, id).await.map_err(message)?;
    tokio::task::spawn_blocking(move || {
        if downloads_fallback && let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(&path, markdown)?;
        Ok(path)
    })
    .await?
}
