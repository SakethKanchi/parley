use gpui::{
    Context, FontWeight, IntoElement, Role, SharedString, Toggled, Window, div, prelude::*, px, rgb,
};

use crate::{icons::icon, screens::Screen, theme, ui};

use super::{AppShell, Guild};

const NAV: [(Screen, &str); 6] = [
    (Screen::Meetings, "meetings"),
    (Screen::Live, "live"),
    (Screen::ActionItems, "action-items"),
    (Screen::Search, "search"),
    (Screen::Analytics, "analytics"),
    (Screen::Settings, "settings"),
];

pub(super) fn render(
    shell: &AppShell,
    window: &Window,
    cx: &Context<AppShell>,
) -> impl IntoElement {
    let width = if window.viewport_size().width < px(theme::COMPACT) {
        theme::COMPACT_RAIL_WIDTH
    } else {
        theme::RAIL_WIDTH
    };
    div()
        .id("workspace-rail")
        .role(Role::Navigation)
        .aria_label("Workspace")
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_6))
        .px(px(theme::SPACE_3))
        .py(px(theme::SPACE_4))
        .when(cfg!(target_os = "macos"), |rail| {
            rail.pt(px(theme::TOOLBAR_HEIGHT))
        })
        .bg(rgb(theme::RAIL))
        .border_r_1()
        .border_color(rgb(theme::RULE))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_3))
                .child(theme::wordmark().px(px(10.)))
                .child(guild_switcher(shell, cx)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(NAV.into_iter().map(|(route, glyph)| {
                    let current = shell.route == route
                        || (route == Screen::Meetings && matches!(shell.route, Screen::Meeting(_)));
                    let recording = route == Screen::Live && shell.recording;
                    ui::control(glyph, route.title())
                        .when(recording, |row| {
                            row.aria_description("Recording in progress")
                        })
                        .h(px(theme::NAV_HEIGHT))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .gap(px(theme::SPACE_3))
                        .rounded(px(theme::CONTROL))
                        .text_color(rgb(theme::SECONDARY))
                        .aria_toggled(if current {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                        .when(current, |row| {
                            row.bg(rgb(theme::SURFACE))
                                .border_color(rgb(theme::RULE))
                                .text_color(rgb(theme::PAPER))
                        })
                        .child(icon(
                            glyph,
                            18.,
                            if current {
                                theme::AMBER
                            } else {
                                theme::SECONDARY
                            },
                        ))
                        .child(route.title())
                        .when(recording, |row| {
                            row.child(
                                div()
                                    .ml_auto()
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(rgb(theme::RECORD_RED)),
                            )
                        })
                        .on_click(cx.listener(move |shell, _, _, cx| shell.navigate(route, cx)))
                })),
        )
}

fn guild_switcher(shell: &AppShell, cx: &Context<AppShell>) -> impl IntoElement {
    let current = shell
        .guilds
        .iter()
        .find(|guild| Some(&guild.id) == shell.data.guild_id.as_ref());
    let mut picker = div()
        .id("guild-picker")
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1));
    let Some(current) = current else {
        return if shell.loading_guilds {
            picker.child(ui::loading(
                "icons/building-2.svg",
                "Fetching Discord servers",
                1,
            ))
        } else {
            picker.child(
                ui::meta(if shell.guild_load_failed {
                    "Could not load Discord servers"
                } else {
                    "No Discord server yet"
                })
                .px(px(10.)),
            )
        };
    };
    let label: SharedString = format!("Discord server: {}", current.name).into();
    if shell.guilds.len() == 1 {
        return picker.child(guild_face(
            theme::panel().id("current-guild").aria_label(label),
            current,
            false,
        ));
    }

    picker = picker.child(guild_face(
        ui::control("switch-guild", label.clone())
            .debug_selector(|| label.to_string())
            .aria_expanded(shell.guild_menu_open)
            .bg(rgb(theme::SURFACE))
            .border_color(rgb(theme::CONTROL_EDGE))
            .on_click(cx.listener(|shell, _, _, cx| {
                shell.guild_menu_open = !shell.guild_menu_open;
                cx.notify();
            })),
        current,
        true,
    ));
    if shell.guild_menu_open {
        picker = picker
            .on_mouse_down_out(cx.listener(|shell, _, _, cx| shell.dismiss_guild_menu(cx)))
            .child(
                theme::panel()
                    .id("guild-options")
                    .role(Role::Group)
                    .aria_label("Discord servers")
                    .border_color(rgb(theme::CONTROL_EDGE))
                    .rounded(px(theme::CONTROL))
                    .flex()
                    .flex_col()
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .p(px(theme::SPACE_1))
                    .children(shell.guilds.iter().map(|guild| {
                        let id = guild.id.clone();
                        ui::control(id.clone(), guild.name.clone())
                            .debug_selector(|| guild.name.to_string())
                            .aria_toggled(if guild.id == current.id {
                                Toggled::True
                            } else {
                                Toggled::False
                            })
                            .h(px(32.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .px(px(theme::SPACE_2))
                            .rounded(px(theme::MARK))
                            .text_color(rgb(if guild.id == current.id {
                                theme::PAPER
                            } else {
                                theme::SECONDARY
                            }))
                            .child(div().truncate().child(guild.name.clone()))
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                shell.select_guild(Some(id.clone()), cx);
                                cx.notify();
                            }))
                    })),
            );
    }
    picker
}

fn guild_face<E: Styled + ParentElement + FluentBuilder>(
    element: E,
    guild: &Guild,
    interactive: bool,
) -> E {
    let initial: SharedString = guild
        .name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .collect::<String>()
        .into();
    element
        .h(px(40.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .rounded(px(theme::CONTROL))
        .child(
            theme::SPEAKER
                .style(div())
                .size(px(24.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(theme::MARK))
                .bg(rgb(if interactive {
                    theme::AMBER
                } else {
                    theme::SECONDARY
                }))
                .text_color(rgb(theme::ON_AMBER))
                .child(initial),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(guild.name.clone()),
        )
        .when(interactive, |element| {
            element.child(icon("switch", 16., theme::SECONDARY))
        })
}
