use gpui::{
    Context, FontWeight, IntoElement, Role, SharedString, Toggled, Window, div, prelude::*, px, rgb,
};

use chrono::Utc;
use gpui_component::tooltip::Tooltip;

use crate::{
    actions::{self, Id},
    icons::icon,
    screens::Screen,
    theme, ui,
};

use super::{AppShell, Guild};

const NAV: [Screen; 5] = [
    Screen::Meetings,
    Screen::Live,
    Screen::ActionItems,
    Screen::Search,
    Screen::Analytics,
];

pub(super) fn render(
    shell: &AppShell,
    window: &Window,
    cx: &Context<AppShell>,
) -> impl IntoElement {
    let width = super::split::rail_width(window.viewport_size().width);
    div()
        .id("workspace-rail")
        .role(Role::Navigation)
        .aria_label("Workspace")
        .w(width)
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
        .bg(rgb(theme::active().rail))
        .border_r_1()
        .border_color(rgb(theme::active().rule))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_3))
                .child(theme::wordmark().px(px(10.)))
                .child(guild_switcher(shell, cx))
                .child({
                    let entry = actions::entry(Id::FocusSearch);
                    ui::control("sidebar-search", "Search transcripts")
                        .tooltip(move |_, cx| {
                            cx.new(|_| {
                                Tooltip::new(format!(
                                    "Search transcripts ({})",
                                    actions::key_label(entry.keys[0])
                                ))
                            })
                            .into()
                        })
                        .h(px(theme::NAV_HEIGHT))
                        .px(px(theme::SPACE_2))
                        .flex()
                        .items_center()
                        .gap(px(theme::SPACE_2))
                        .bg(rgb(theme::active().ground))
                        .border_color(rgb(theme::active().control_edge))
                        .rounded(px(theme::CONTROL))
                        .child(icon(
                            entry.icon,
                            theme::ACTION_ICON_SIZE,
                            theme::active().muted,
                        ))
                        .child(div().flex_1().min_w_0().truncate().child(
                            if width == px(theme::RAIL_WIDTH) {
                                "Search transcripts"
                            } else {
                                "Search"
                            },
                        ))
                        .child(ui::kbd("/").flex_shrink_0())
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.run_action(Id::FocusSearch, window, cx)
                        }))
                }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(NAV.into_iter().map(|route| nav(shell, route, cx))),
        )
        .child(
            div()
                .mt_auto()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_2))
                .border_t_1()
                .border_color(rgb(theme::active().rule))
                .pt(px(theme::SPACE_2))
                .child(nav(shell, Screen::Settings, cx))
                .child(
                    div()
                        .px(px(theme::SPACE_2))
                        .flex()
                        .items_center()
                        .gap(px(theme::SPACE_2))
                        .child(status_dot(if shell.rail.connected {
                            theme::active().secondary
                        } else {
                            theme::active().control_edge
                        }))
                        .child(ui::meta(if shell.rail.connected {
                            "Bot connected"
                        } else {
                            "Bot disconnected"
                        })),
                ),
        )
}

fn nav(shell: &AppShell, route: Screen, cx: &Context<AppShell>) -> impl IntoElement {
    let entry = actions::entry(Id::Navigate(route));
    let current = shell.route == route
        || (route == Screen::Meetings && matches!(shell.route, Screen::Meeting(_)));
    let elapsed = shell
        .rail
        .recording_since
        .filter(|_| route == Screen::Live)
        .map(|start| {
            let elapsed = (Utc::now() - start).num_seconds().max(0);
            web_api::ops::offset(elapsed * 1000)
        });
    let count = match route {
        Screen::Meetings => shell
            .rail
            .meetings_today
            .map(|count| (count, "meetings today")),
        Screen::ActionItems => shell
            .rail
            .open_items
            .map(|count| (count, "open action items")),
        _ => None,
    };
    ui::control(entry.label, entry.label)
        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(entry.tip())).into())
        .when_some(count, |row, (count, label)| {
            row.aria_description(format!("{count} {label}"))
        })
        .when(elapsed.is_some(), |row| {
            row.aria_description("Recording in progress")
        })
        .h(px(theme::NAV_HEIGHT))
        .px(px(theme::SPACE_2))
        .flex()
        .items_center()
        .gap(px(theme::SPACE_2))
        .rounded(px(theme::CONTROL))
        .text_color(rgb(theme::active().secondary))
        .aria_toggled(if current {
            Toggled::True
        } else {
            Toggled::False
        })
        .when(current, |row| {
            row.bg(rgb(theme::active().surface))
                .border_color(rgb(theme::active().rule))
                .text_color(rgb(theme::active().paper))
        })
        .child(icon(
            entry.icon,
            theme::ACTION_ICON_SIZE,
            if current {
                theme::active().amber
            } else {
                theme::active().secondary
            },
        ))
        .child(div().min_w_0().flex_1().truncate().child(entry.label))
        .when_some(count, |row, (count, _)| {
            row.child(ui::meta(count.to_string()))
        })
        .when_some(elapsed, |row, elapsed| {
            row.child(status_dot(theme::active().record_red))
                .child(ui::meta(elapsed))
        })
        .on_click(cx.listener(move |shell, _, window, cx| shell.navigate_to(route, window, cx)))
}

fn status_dot(color: u32) -> impl IntoElement {
    div()
        .size(px(theme::SPACE_2))
        .flex_shrink_0()
        .rounded_full()
        .bg(rgb(color))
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
            .bg(rgb(theme::active().surface))
            .border_color(rgb(theme::active().control_edge))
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
                    .border_color(rgb(theme::active().control_edge))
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
                                theme::active().paper
                            } else {
                                theme::active().secondary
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
                    theme::active().amber_fill
                } else {
                    theme::active().secondary
                }))
                .text_color(rgb(if interactive {
                    theme::active().on_amber
                } else {
                    theme::active().on_badge
                }))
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
            element.child(icon("switch", 16., theme::active().secondary))
        })
}
