use gpui::{
    Action, App, IntoElement, KeyBinding, KeyBindingContextPredicate, Menu, MenuItem, OsMenu,
    OwnedMenu, OwnedMenuItem, Window, actions, div, prelude::*, px,
};
use gpui_component::{WindowExt, dialog::DialogEntrance};

use crate::{icons::icon, screens::Screen, theme, ui};

#[cfg(test)]
mod tests;

actions!(parley, [NextControl, PreviousControl, DismissPalette]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Id {
    Navigate(Screen),
    Previous,
    Next,
    Open,
    Back,
    FocusSearch,
    Palette,
    Shortcuts,
    Export,
    Merge,
    DeleteMeeting,
    OpenMeeting,
    CopyLine,
    ToggleItem,
    EditItem,
    ReassignItem,
    DeleteItem,
}

#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = parley, no_json)]
pub(crate) struct Run(pub(crate) Id);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Scope {
    Workspace,
    Plain,
    List,
    Meeting,
    Item,
    Hit,
}

pub(crate) struct Entry {
    pub id: Id,
    pub label: &'static str,
    pub icon: &'static str,
    pub keys: &'static [&'static str],
    pub context: Scope,
}

use Id::*;
use Scope::*;

macro_rules! entry {
    ($id:expr, $label:literal, $icon:literal, $scope:ident $(, $key:literal)*) => {
        Entry { id: $id, label: $label, icon: concat!("icons/", $icon, ".svg"), keys: &[$($key),*], context: $scope }
    };
}

pub(crate) const TABLE: &[Entry] = &[
    entry!(
        Navigate(Screen::Meetings),
        "Meetings",
        "meetings",
        Workspace,
        "secondary-1"
    ),
    entry!(
        Navigate(Screen::Live),
        "Live",
        "live",
        Workspace,
        "secondary-2"
    ),
    entry!(
        Navigate(Screen::ActionItems),
        "Action items",
        "action-items",
        Workspace,
        "secondary-3"
    ),
    entry!(
        Navigate(Screen::Search),
        "Search",
        "search",
        Workspace,
        "secondary-4"
    ),
    entry!(
        Navigate(Screen::Analytics),
        "Analytics",
        "analytics",
        Workspace,
        "secondary-5"
    ),
    entry!(
        Navigate(Screen::Settings),
        "Settings",
        "settings",
        Workspace,
        "secondary-6"
    ),
    entry!(
        Previous,
        "Select previous row",
        "chevron-up",
        List,
        "up",
        "k"
    ),
    entry!(Next, "Select next row", "chevron-down", List, "down", "j"),
    entry!(Open, "Open selected row", "arrow-up-right", List, "enter"),
    entry!(Back, "Go back or close", "arrow-left", Workspace, "escape"),
    entry!(
        FocusSearch,
        "Focus search",
        "search",
        Plain,
        "secondary-f",
        "/"
    ),
    entry!(
        Palette,
        "Command palette",
        "command",
        Workspace,
        "secondary-k"
    ),
    entry!(Shortcuts, "Keyboard shortcuts", "keyboard", Plain, "?"),
    entry!(Export, "Export meeting", "download", Meeting, "secondary-e"),
    entry!(Merge, "Merge meeting", "merge", Meeting),
    entry!(
        DeleteMeeting,
        "Delete meeting",
        "trash",
        Meeting,
        "backspace",
        "delete"
    ),
    entry!(OpenMeeting, "Open meeting", "arrow-up-right", Hit),
    entry!(CopyLine, "Copy line", "copy", Hit),
    entry!(ToggleItem, "Complete or reopen", "check", Item),
    entry!(EditItem, "Edit text", "pencil", Item),
    entry!(ReassignItem, "Reassign", "user-round-pen", Item),
    entry!(
        DeleteItem,
        "Delete action item",
        "trash",
        Item,
        "backspace",
        "delete"
    ),
];

pub(crate) fn entry(id: Id) -> &'static Entry {
    TABLE
        .iter()
        .find(|entry| entry.id == id)
        .expect("every action has metadata")
}

fn context(entry: &Entry, key: &str) -> &'static str {
    match (entry.context, key) {
        (List, _) => "ParleyList && !Input && !PopupMenu && !Command && !ParleyMenu",
        (Item, _) => "ParleyItems && !Input && !PopupMenu && !Command && !ParleyMenu",
        (Meeting, "backspace" | "delete") => {
            "ParleyMeetings && !Input && !PopupMenu && !Command && !ParleyMenu"
        }
        (Meeting, _) => "(ParleyDetail || ParleyMeetings) && !PopupMenu && !Command && !ParleyMenu",
        (Plain, "secondary-f") => {
            "(Parley || Parley > Input) && !PopupMenu && !Command && !ParleyMenu"
        }
        (_, "escape") => "Parley && !PopupMenu && !Command",
        (Plain, _) => "Parley && !Input && !PopupMenu && !Command && !ParleyMenu",
        _ => "Parley && !PopupMenu && !Command && !ParleyMenu",
    }
}

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NextControl, None),
        KeyBinding::new("shift-tab", PreviousControl, None),
        KeyBinding::new("escape", DismissPalette, Some("ParleyPalette > Input")),
    ]);
    let bindings: Vec<_> = TABLE
        .iter()
        .flat_map(|entry| entry.keys.iter().map(move |key| (entry, *key)))
        .map(|(entry, key)| {
            KeyBinding::load(
                key,
                Box::new(Run(entry.id)),
                Some(
                    KeyBindingContextPredicate::parse(context(entry, key))
                        .expect("valid action context")
                        .into(),
                ),
                false,
                None,
                cx,
            )
            .expect("valid default key")
        })
        .collect();
    cx.bind_keys(bindings);
}

pub(crate) fn key_label(key: &str) -> String {
    if let Some(key) = key.strip_prefix("secondary-") {
        let modifier = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        return format!("{modifier}{}", key.to_ascii_uppercase());
    }
    match key {
        "up" => "↑",
        "down" => "↓",
        "enter" => "↵",
        "escape" => "Esc",
        "backspace" if cfg!(target_os = "macos") => "⌫",
        "backspace" => "Backspace",
        "delete" => "Delete",
        _ => key,
    }
    .to_owned()
}

impl Entry {
    pub(crate) fn tip(&self) -> String {
        self.keys.first().map_or_else(
            || self.label.to_owned(),
            |key| format!("{} ({})", self.label, key_label(key)),
        )
    }

    pub(crate) fn row(
        &self,
        label: impl Into<gpui::SharedString>,
        all_keys: bool,
    ) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .w_full()
            .child(icon(
                self.icon,
                theme::ACTION_ICON_SIZE,
                theme::active().secondary,
            ))
            .child(div().flex_1().min_w_0().truncate().child(label.into()))
            .children(
                self.keys
                    .iter()
                    .take(if all_keys { self.keys.len() } else { 1 })
                    .map(|key| ui::kbd(key_label(key))),
            )
            .when(self.keys.is_empty() && !all_keys, |row| {
                row.child(ui::kbd(key_label("enter")))
            })
            .when(self.keys.is_empty() && all_keys, |row| {
                row.child(ui::meta("Palette"))
            })
    }
}

pub(crate) fn show_shortcuts(window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, |dialog, _, _| {
        dialog
            .title("Keyboard shortcuts")
            .width(px(theme::SHORTCUTS_WIDTH))
            .entrance(DialogEntrance::None)
            .shadow_none()
            .close_button(false)
            .on_ok(|_, _, _| false)
            .child(
                div()
                    .id("keyboard-shortcuts")
                    .debug_selector(|| "keyboard-shortcuts".into())
                    .flex()
                    .gap(px(theme::SPACE_4))
                    .children(TABLE.chunks(TABLE.len().div_ceil(2)).map(|entries| {
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .children(entries.iter().map(|entry| {
                                div()
                                    .py(px(theme::SPACE_1))
                                    .child(entry.row(entry.label, true))
                            }))
                    })),
            )
            .footer(
                div().flex().justify_end().child(
                    ui::button("close-shortcuts", ui::Variant::Default)
                        .label("Close")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    });
}

pub(crate) fn install_menu(cx: &App) {
    if cfg!(target_os = "macos")
        && let Some(menus) = cx.get_menus()
        && let Some(menus) = with_action_menu(menus)
    {
        cx.set_menus(menus);
    }
}

fn with_action_menu(menus: Vec<OwnedMenu>) -> Option<Vec<Menu>> {
    if menus.iter().any(|menu| menu.name == "Actions") {
        return None;
    }
    let mut menus: Vec<_> = menus.into_iter().map(restore_menu).collect();
    let position = menus
        .iter()
        .position(|menu| menu.name == "Window")
        .unwrap_or(menus.len());
    // Bare list keys belong to the focused window, never to the native menu bar.
    menus.insert(
        position,
        Menu::new("Actions").items(
            TABLE
                .iter()
                .filter(|entry| {
                    entry
                        .keys
                        .first()
                        .is_some_and(|key| key.starts_with("secondary-"))
                })
                .map(|entry| MenuItem::action(entry.label, Run(entry.id))),
        ),
    );
    Some(menus)
}

fn restore_menu(menu: OwnedMenu) -> Menu {
    Menu::new(menu.name)
        .disabled(menu.disabled)
        .items(menu.items.into_iter().map(|item| match item {
            OwnedMenuItem::Separator => MenuItem::Separator,
            OwnedMenuItem::Submenu(menu) => MenuItem::Submenu(restore_menu(menu)),
            OwnedMenuItem::SystemMenu(menu) => MenuItem::SystemMenu(OsMenu {
                name: menu.name,
                menu_type: menu.menu_type,
            }),
            OwnedMenuItem::Action {
                name,
                action,
                os_action,
                checked,
                disabled,
            } => MenuItem::Action {
                name: name.into(),
                action,
                os_action,
                checked,
                disabled,
            },
        }))
}
