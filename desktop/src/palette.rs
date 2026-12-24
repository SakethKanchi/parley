use gpui::{
    Context, Entity, IntoElement, Render, SharedString, Task, WeakEntity, Window, div, prelude::*,
    px,
};
use gpui_component::{
    WindowExt,
    command::{Command, CommandItem, CommandState},
    dialog::DialogEntrance,
};

use crate::{
    AppData, AppShell, Screen,
    actions::{self, Id},
    meeting_rows::meeting_title,
    theme, ui,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
enum Choice {
    Action(Id),
    Meeting(i64),
}

struct Palette {
    command: Entity<CommandState>,
    shell: WeakEntity<AppShell>,
    actions: Vec<Id>,
    meetings: Vec<(i64, SharedString, String)>,
    load: Option<Task<()>>,
    failed: bool,
}

pub(crate) fn open(
    data: &AppData,
    shell: WeakEntity<AppShell>,
    actions: Vec<Id>,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) {
    let command = cx.new(|cx| CommandState::new(window, cx));
    let palette = cx.new(|cx: &mut Context<Palette>| {
        let mut palette = Palette {
            command: command.clone(),
            shell,
            actions,
            meetings: Vec::new(),
            load: None,
            failed: false,
        };
        if let Some(guild) = data.guild_id.clone() {
            let store = data.store.clone();
            let load = cx.background_spawn(async move {
                let today = chrono::Local::now().date_naive();
                store.list_recent_rich(&guild, Some(-1)).map(|meetings| {
                    meetings
                        .into_iter()
                        .map(|record| {
                            let title = meeting_title(&record, today);
                            let folded = title.to_lowercase();
                            (record.meeting.id, title, folded)
                        })
                        .collect()
                })
            });
            palette.load = Some(cx.spawn(async move |this, cx| {
                let result = load.await;
                let _ = this.update(cx, |this, cx| {
                    match result {
                        Ok(meetings) => this.meetings = meetings,
                        Err(_) => this.failed = true,
                    }
                    this.load = None;
                    cx.notify();
                });
            }));
        }
        palette
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title("Command palette")
            .width(px(theme::PALETTE_WIDTH))
            .entrance(DialogEntrance::None)
            .shadow_none()
            .close_button(false)
            .child(palette.clone())
    });
    command.update(cx, |command, cx| command.focus(window, cx));
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.command.read(cx).query(cx).trim().to_lowercase();
        let mut choices = Vec::new();
        for &id in &self.actions {
            let entry = actions::entry(id);
            if let Some(rank) = score(&query, &entry.label.to_lowercase()) {
                choices.push((rank, Choice::Action(id), SharedString::from(entry.label)));
            }
        }
        if !query.is_empty() {
            choices.extend(self.meetings.iter().filter_map(|(id, title, folded)| {
                score(&query, folded).map(|rank| (rank, Choice::Meeting(*id), title.clone()))
            }));
            choices.sort_by_key(|(rank, _, _)| *rank);
        } else {
            let after_navigation = choices
                .iter()
                .take_while(|(_, choice, _)| matches!(choice, Choice::Action(Id::Navigate(_))))
                .count();
            choices.splice(
                after_navigation..after_navigation,
                self.meetings
                    .iter()
                    .take(5)
                    .map(|(id, title, _)| (Rank::default(), Choice::Meeting(*id), title.clone())),
            );
        }
        choices.truncate(40);
        let shell = self.shell.clone();
        let palette = cx.weak_entity();
        let loading = self.load.is_some();
        let failed = self.failed;
        let items = choices
            .iter()
            .map(|(_, choice, label)| {
                let entry = actions::entry(match choice {
                    Choice::Action(id) => *id,
                    Choice::Meeting(_) => Id::OpenMeeting,
                });
                let label = label.clone();
                CommandItem::new()
                    .label(label.clone())
                    .child(move |_, _| entry.row(label.clone(), false))
            })
            .collect::<Vec<_>>();
        div()
            .id("command-palette")
            .key_context("ParleyPalette")
            .on_action(|_: &actions::DismissPalette, window, cx| window.close_dialog(cx))
            .debug_selector(|| "command-palette".into())
            .child(
                Command::new(&self.command)
                    .placeholder("Find a command or meeting…")
                    .aria_label("Find a command or meeting")
                    .filterable(false)
                    .max_h(px(theme::PALETTE_LIST_HEIGHT))
                    .on_query(move |_, _, cx| {
                        let _ = palette.update(cx, |_, cx| cx.notify());
                    })
                    .empty(move |_, _, _| {
                        if loading {
                            ui::loading("meetings", "Fetching meetings", 2).into_any_element()
                        } else {
                            ui::meta("No matches")
                                .p(px(theme::SPACE_2))
                                .into_any_element()
                        }
                    })
                    .footer(move |_, _, _| {
                        ui::meta(if failed {
                            "Could not load meetings"
                        } else {
                            "↑ ↓ Select   ·   Enter Run   ·   Esc Close"
                        })
                        .px(px(theme::SPACE_2))
                        .py(px(theme::SPACE_1))
                    })
                    .items(items)
                    .on_confirm(move |index, window, cx| {
                        let Some((_, choice, _)) = choices.get(index.row) else {
                            return;
                        };
                        window.close_dialog(cx);
                        let _ = shell.update(cx, |shell, cx| match *choice {
                            Choice::Action(id) => shell.run_action(id, window, cx),
                            Choice::Meeting(id) => {
                                shell.navigate_to(Screen::Meeting(id), window, cx)
                            }
                        });
                    }),
            )
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Rank(u8, usize, usize);

fn score(query: &str, title: &str) -> Option<Rank> {
    if query.is_empty() || query == title {
        return Some(Rank(0, 0, 0));
    }
    if title.starts_with(query) {
        return Some(Rank(1, 0, title.len()));
    }
    if let Some(index) = title.match_indices(query).find_map(|(index, _)| {
        (!title[..index]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric))
        .then_some(index)
    }) {
        return Some(Rank(2, index, title.len()));
    }
    if let Some(index) = title.find(query) {
        return Some(Rank(3, index, title.len()));
    }
    let mut chars = title.char_indices();
    let mut first = None;
    let mut last = 0;
    for needle in query.chars().filter(|ch| !ch.is_whitespace()) {
        let (index, _) = chars.find(|&(_, ch)| ch == needle)?;
        first.get_or_insert(index);
        last = index;
    }
    let first = first?;
    Some(Rank(4, last - first, first))
}
