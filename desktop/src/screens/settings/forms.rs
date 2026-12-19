use gpui::{
    App, Context, Div, ElementId, Entity, IntoElement, Role, SharedString, Window, div, prelude::*,
    px, rgb,
};
use gpui_component::{
    Disableable, IndexPath,
    button::Button,
    input::{Input, InputState},
    select::{SearchableVec, Select, SelectItem, SelectState},
};

use crate::theme;

use super::Settings;

pub(super) fn panel() -> Div {
    theme::panel()
        .p(px(theme::SPACE_4))
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_4))
}

pub(super) fn stack() -> Div {
    div().flex().flex_col().gap(px(theme::SPACE_1))
}

pub(super) fn actions() -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(theme::SPACE_2))
}

pub(super) fn title(text: impl Into<SharedString>) -> Div {
    theme::TITLE.style(div()).child(text.into())
}

pub(super) fn secondary(text: impl Into<SharedString>) -> Div {
    div().text_color(rgb(theme::SECONDARY)).child(text.into())
}

pub(super) fn feedback(result: &Result<SharedString, String>) -> impl IntoElement {
    let (text, role, border) = match result {
        Ok(text) => (text.clone(), Role::Status, theme::RULE),
        Err(error) => (error.clone().into(), Role::Alert, theme::RECORD_RED),
    };
    div()
        .id("settings-feedback")
        .role(role)
        .border_1()
        .border_color(rgb(border))
        .rounded(px(theme::CONTROL))
        .px(px(theme::SPACE_3))
        .py(px(theme::SPACE_2))
        .child(text)
}

pub(super) fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    busy: bool,
) -> Button {
    Button::new(id).label(label).disabled(busy)
}

pub(super) fn field(label: &'static str, help: &'static str, control: impl IntoElement) -> Div {
    stack()
        .w_full()
        .max_w(px(480.))
        .child(label)
        .when(!help.is_empty(), |field| field.child(secondary(help)))
        .child(control)
}

pub(super) fn input(
    id: &'static str,
    label: &'static str,
    state: &Entity<InputState>,
    busy: bool,
) -> Input {
    Input::new(state)
        .id(id)
        .aria_label(label)
        .disabled(busy)
        .bg(rgb(theme::RAIL))
}

#[derive(Clone)]
pub(super) struct Choice {
    value: SharedString,
    title: SharedString,
}

impl Choice {
    pub(super) fn new(value: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            value: value.into(),
            title: title.into(),
        }
    }
}

impl SelectItem for Choice {
    type Value = SharedString;

    fn value(&self) -> &SharedString {
        &self.value
    }
    fn title(&self) -> SharedString {
        self.title.clone()
    }
}

pub(super) type Choices = SearchableVec<Choice>;
pub(super) type ChoiceState = Entity<SelectState<Choices>>;

pub(super) fn choices(
    items: Vec<Choice>,
    value: Option<&str>,
    searchable: bool,
    window: &mut Window,
    cx: &mut Context<Settings>,
) -> ChoiceState {
    let selected = value
        .and_then(|value| items.iter().position(|item| item.value == value))
        .map(IndexPath::new);
    cx.new(|cx| SelectState::new(Choices::new(items), selected, window, cx).searchable(searchable))
}

pub(super) fn choice_field(
    id: &'static str,
    label: &'static str,
    help: &'static str,
    state: &ChoiceState,
    busy: bool,
) -> Div {
    field(
        label,
        help,
        Select::new(state)
            .id(id)
            .accessibility_label(label)
            .disabled(busy)
            .bg(rgb(theme::RAIL)),
    )
}

pub(super) fn selected<'a>(state: &'a ChoiceState, cx: &'a App) -> &'a str {
    state
        .read(cx)
        .selected_value()
        .map_or("", SharedString::as_str)
}

pub(super) fn languages(
    value: &str,
    automatic: (&'static str, &'static str),
    window: &mut Window,
    cx: &mut Context<Settings>,
) -> ChoiceState {
    let items = std::iter::once(Choice::new(automatic.0, automatic.1))
        .chain(
            summarizers::LANGUAGES
                .iter()
                .map(|language| Choice::new(language.code, language.name)),
        )
        .collect();
    choices(items, Some(value), true, window, cx)
}
