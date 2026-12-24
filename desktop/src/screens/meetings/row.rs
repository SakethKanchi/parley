use gpui::{
    Context, Div, FontWeight, IntoElement, Render, Role, SharedString, Stateful, Window, div,
    prelude::*, px, rgb,
};

use web_api::ops::initials;

use crate::{
    icons::icon,
    meeting_rows::{MeetingRow, person_color},
    theme, ui,
};

pub(super) fn render(row: &MeetingRow, first: bool, last: bool, wide: bool) -> Stateful<Div> {
    let mut title = div()
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .min_w_0()
        .child(
            theme::LEAD
                .style(div())
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .child(row.title.clone()),
        );
    if let Some(channel) = &row.channel {
        title = title.child(
            theme::CAPTION
                .style(div())
                .font_weight(FontWeight::MEDIUM)
                .max_w(px(theme::MEETING_CHANNEL_TAG_MAX))
                .flex_shrink_0()
                .truncate()
                .px(px(6.))
                .rounded(px(theme::MARK))
                .bg(rgb(theme::RAIL))
                .text_color(rgb(theme::SECONDARY))
                .child(channel.clone()),
        );
    }
    let status = row.status;
    let note = if !status.label.is_empty() {
        theme::META
            .style(div())
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .text_color(rgb(theme::SECONDARY))
            .when(status.recording, |status| {
                status.child(div().size(px(8.)).rounded_full().bg(rgb(theme::RECORD_RED)))
            })
            .when(status.warning, |status| {
                status.child(icon("warning", 14., theme::RECORD_RED))
            })
            .child(status.label)
    } else {
        div()
            .truncate()
            .text_color(rgb(if row.summary.is_some() {
                theme::SECONDARY
            } else {
                theme::MUTED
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
        .gap(px(theme::SPACE_3))
        .flex_shrink_0()
        .text_color(rgb(theme::MUTED))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_1))
                .when(!wide, |column| column.mr_auto())
                .child(attendees(&row.attendees, attendee_label.clone()))
                .when(!row.talk_share.is_empty(), |column| {
                    column.child(talk_share(&row.talk_share))
                }),
        )
        .child(
            div()
                .w(px(theme::MEETING_ACTION_COUNT_WIDTH))
                .flex()
                .items_center()
                .justify_end()
                .gap(px(5.))
                .child(icon("action-items", 14., theme::MUTED))
                .child(row.actions.clone()),
        )
        .child(
            div()
                .w(px(theme::MEETING_DURATION_WIDTH))
                .text_right()
                .child(row.duration.clone()),
        )
        .child(
            div()
                .w(px(theme::MEETING_TIME_WIDTH))
                .text_right()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme::SECONDARY))
                .child(row.time.clone()),
        );

    ui::control(("meeting-row", row.id as u64), row.title.clone())
        .aria_description(format!(
            "{}, {attendee_label}, actions open / total: {}, duration: {}, started: {}{}",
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
        .bg(rgb(theme::SURFACE))
        .border_color(rgb(theme::RULE))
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
                        .child(note),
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
        .bg(rgb(theme::RAIL))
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

fn attendees(names: &[SharedString], label: SharedString) -> impl IntoElement {
    let count = names.len();
    div()
        .id("attendees")
        .role(Role::Group)
        .aria_label(label.clone())
        .w(px(theme::MEETING_ATTENDEES_WIDTH))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(2.))
        .children(names.iter().take(4).map(|name| avatar(name, 24.)))
        .when(count > 4, |attendees| {
            attendees.child(div().ml(px(3.)).child(format!("+{}", count - 4)))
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
        .bg(rgb(person_color(name)))
        .text_color(rgb(theme::GROUND))
        .child(initials(name))
}

struct AttendeeTooltip(SharedString);

impl Render for AttendeeTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        theme::META
            .style(theme::panel())
            .max_w(px(320.))
            .p(px(theme::SPACE_2))
            .text_color(rgb(theme::PAPER))
            .child(self.0.clone())
    }
}
