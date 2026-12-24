use gpui::{
    Context, Div, FontWeight, IntoElement, Render, Role, SharedString, Stateful, Window, div,
    prelude::*, px, rgb,
};

use web_api::ops::{initials, person_index};

use crate::{
    icons::icon,
    meeting_rows::{MeetingRow, person_color},
    theme, ui,
};

pub(super) fn render(
    row: &MeetingRow,
    first: bool,
    last: bool,
    wide: bool,
    split: bool,
    open: bool,
) -> Stateful<Div> {
    let channel = || {
        row.channel.as_ref().map(|channel| {
            theme::CAPTION
                .style(div())
                .font_weight(FontWeight::MEDIUM)
                .max_w(px(if split {
                    theme::COMPACT_ROW_TAG_MAX
                } else {
                    theme::MEETING_CHANNEL_TAG_MAX
                }))
                .flex_shrink_0()
                .truncate()
                .px(px(theme::SPACE_1))
                .rounded(px(theme::MARK))
                .bg(rgb(theme::active().rail))
                .text_color(rgb(theme::active().secondary))
                .child(channel.clone())
        })
    };
    let title = div()
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .min_w_0()
        .when(open, |title| {
            title.child(
                icon(
                    "icons/check.svg",
                    theme::ACTION_ICON_SIZE,
                    theme::active().amber,
                )
                .flex_shrink_0(),
            )
        })
        .child(
            theme::LEAD
                .style(div())
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .child(row.title.clone()),
        )
        .when(!split, |title| title.children(channel()));
    let status = row.status;
    let note = if !status.label.is_empty() {
        theme::META
            .style(div())
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .text_color(rgb(theme::active().secondary))
            .when(status.recording, |status| {
                status.child(
                    div()
                        .size(px(8.))
                        .rounded_full()
                        .bg(rgb(theme::active().record_red)),
                )
            })
            .when(status.warning, |status| {
                status.child(icon("warning", 14., theme::active().record_red))
            })
            .child(status.label)
    } else {
        div()
            .truncate()
            .text_color(rgb(if row.summary.is_some() {
                theme::active().secondary
            } else {
                theme::active().muted
            }))
            .child(
                row.summary
                    .clone()
                    .unwrap_or_else(|| "No summary yet".into()),
            )
    };
    let attendee_label = attendee_label(&row.attendees);
    let metadata = theme::META
        .style(div())
        .flex()
        .items_center()
        .gap(px(if split {
            theme::SPACE_2
        } else {
            theme::SPACE_3
        }))
        .flex_shrink_0()
        .text_color(rgb(theme::active().muted))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_1))
                .when(!wide, |column| column.mr_auto())
                .child(attendees(&row.attendees, attendee_label.clone(), split))
                .when(!split && !row.talk_share.is_empty(), |column| {
                    column.child(talk_share(&row.talk_share))
                }),
        )
        .child(
            div()
                .w(px(if split {
                    theme::COMPACT_MEETING_ACTION_COUNT_WIDTH
                } else {
                    theme::MEETING_ACTION_COUNT_WIDTH
                }))
                .flex()
                .items_center()
                .justify_end()
                .gap(px(5.))
                .child(icon("action-items", 14., theme::active().muted))
                .child(row.actions.clone()),
        )
        .child(
            div()
                .w(px(if split {
                    theme::COMPACT_MEETING_DURATION_WIDTH
                } else {
                    theme::MEETING_DURATION_WIDTH
                }))
                .text_right()
                .child(row.duration.clone()),
        )
        .child(
            div()
                .w(px(if split {
                    theme::COMPACT_MEETING_TIME_WIDTH
                } else {
                    theme::MEETING_TIME_WIDTH
                }))
                .text_right()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme::active().secondary))
                .child(row.time.clone()),
        );

    ui::control(("meeting-row", row.id as u64), row.title.clone())
        .aria_description(format!(
            "{}{}, {attendee_label}, actions open / total: {}, duration: {}, started: {}{}",
            if open { "Open meeting. " } else { "" },
            row.channel.as_deref().unwrap_or("No channel"),
            row.actions,
            row.duration,
            row.time,
            if status.label.is_empty() {
                String::new()
            } else {
                format!(", {}", status.label)
            },
        ))
        .w_full()
        .flex()
        .gap(px(theme::SPACE_2))
        .px(px(theme::SPACE_4))
        .py(px(theme::SPACE_3))
        .bg(rgb(if open {
            theme::active().selected
        } else {
            theme::active().surface
        }))
        .border_color(rgb(theme::active().rule))
        .when(!first, |row| row.border_t_0())
        .when(first, |row| {
            row.rounded_tl(px(theme::PANEL))
                .rounded_tr(px(theme::PANEL))
        })
        .when(last, |row| {
            row.rounded_bl(px(theme::PANEL))
                .rounded_br(px(theme::PANEL))
        })
        .when(wide, |row| row.items_center().gap(px(theme::SPACE_4)))
        .items_center()
        .child(
            div()
                .flex()
                .min_w_0()
                .flex_1()
                .gap(px(theme::SPACE_2))
                .when(wide, |content| {
                    content.items_center().gap(px(theme::SPACE_4))
                })
                .when(!wide, |content| content.flex_col())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .flex_1()
                        .child(title)
                        .child(if split {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(theme::SPACE_2))
                                .child(note.min_w_0().flex_1())
                                .children(channel())
                        } else {
                            note
                        }),
                )
                .child(metadata),
        )
}

fn talk_share(shares: &[(String, f64)]) -> Div {
    let width = theme::TALK_SHARE_WIDTH;
    let available = (width - shares.len().saturating_sub(1) as f32).max(0.);
    div()
        .w(px(width))
        .h(px(theme::TALK_SHARE_HEIGHT))
        .flex()
        .gap(px(1.))
        .overflow_hidden()
        .rounded(px(theme::MARK))
        .bg(rgb(theme::active().rail))
        .children(shares.iter().map(|(name, percent)| {
            div()
                .h_full()
                .w(px(available * (*percent as f32 / 100.)))
                .bg(rgb(person_color(name)))
                .rounded(px(theme::MARK))
        }))
}
fn attendee_label(names: &[SharedString]) -> SharedString {
    let Some((first, others)) = names.split_first() else {
        return "No attendees".into();
    };
    let mut label = format!("Attendees: {first}");
    for name in others {
        label.push_str(", ");
        label.push_str(name);
    }
    label.into()
}

fn attendees(names: &[SharedString], label: SharedString, split: bool) -> impl IntoElement {
    let count = names.len();
    let shown = if split { 2 } else { 4 };
    div()
        .id("attendees")
        .role(Role::Group)
        .aria_label(label.clone())
        .w(px(if split {
            theme::COMPACT_MEETING_ATTENDEES_WIDTH
        } else {
            theme::MEETING_ATTENDEES_WIDTH
        }))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(2.))
        .children(names.iter().take(shown).map(|name| avatar(name, 24.)))
        .when(count > shown, |attendees| {
            attendees.child(div().ml(px(3.)).child(format!("+{}", count - shown)))
        })
        .when(count == 0, |attendees| attendees.child("—"))
        .tooltip(move |_, cx| cx.new(|_| AttendeeTooltip(label.clone())).into())
}

pub(in crate::screens) fn avatar(name: &str, size: f32) -> Div {
    theme::CAPTION
        .style(div())
        .font_weight(FontWeight::SEMIBOLD)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded_full()
        .bg(rgb(theme::active().avatar[person_index(name)]))
        .text_color(rgb(theme::active().on_avatar))
        .child(initials(name))
}

struct AttendeeTooltip(SharedString);

impl Render for AttendeeTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        theme::META
            .style(theme::panel())
            .max_w(px(320.))
            .p(px(theme::SPACE_2))
            .text_color(rgb(theme::active().paper))
            .child(self.0.clone())
    }
}
