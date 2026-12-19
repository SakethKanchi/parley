use gpui::{
    Context, Div, FontWeight, IntoElement, Render, Role, SharedString, Stateful, Window, div,
    prelude::*, px, rgb,
};

use crate::{icons::icon, meeting_rows::MeetingRow, screens::button, theme};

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
                .max_w(px(140.))
                .flex_shrink_0()
                .truncate()
                .px(px(6.))
                .rounded(px(theme::MARK))
                .bg(rgb(theme::RAIL))
                .text_color(rgb(theme::SECONDARY))
                .child(channel.clone()),
        );
    }
    let note = if let Some((label, attention)) = row.status {
        theme::META
            .style(div())
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .text_color(rgb(theme::SECONDARY))
            .when(attention && label == "Recording", |status| {
                status.child(div().size(px(8.)).rounded_full().bg(rgb(theme::RECORD_RED)))
            })
            .when(attention && label != "Recording", |status| {
                status.child(icon("warning", 14., theme::RECORD_RED))
            })
            .child(label)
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
        .child(attendees(&row.attendees, attendee_label.clone()))
        .child(
            div()
                .w(px(52.))
                .flex()
                .items_center()
                .justify_end()
                .gap(px(5.))
                .child(icon("action-items", 14., theme::MUTED))
                .child(row.actions.clone()),
        )
        .child(div().w(px(58.)).text_right().child(row.duration.clone()))
        .child(
            div()
                .w(px(96.))
                .text_right()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme::SECONDARY))
                .child(row.time.clone()),
        );

    button(("meeting-row", row.id as u64), row.title.clone())
        .aria_description(format!(
            "{}, {attendee_label}, actions open / total: {}, duration: {}, started: {}{}",
            row.channel.as_deref().unwrap_or("No channel"),
            row.actions,
            row.duration,
            row.time,
            row.status
                .map_or(String::new(), |(status, _)| format!(", {status}")),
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
        .when(!wide, |row| row.flex_col())
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .child(title)
                .child(note),
        )
        .child(metadata)
        .when(wide, |row| row.child(icon("chevron", 16., theme::MUTED)))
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
        .w(px(132.))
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

pub(in crate::screens) fn person_color(name: &str) -> u32 {
    let hash = name.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    theme::PENCIL[hash as usize % theme::PENCIL.len()]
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

fn initials(name: &str) -> String {
    let mut words = name.split_whitespace();
    let Some(first) = words.next() else {
        return String::new();
    };
    match words.next() {
        Some(second) => first
            .chars()
            .take(1)
            .chain(second.chars().take(1))
            .collect::<String>(),
        None => first.chars().take(2).collect(),
    }
    .to_uppercase()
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
