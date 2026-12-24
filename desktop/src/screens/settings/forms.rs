use gpui::{
    App, Context, Div, Entity, FontWeight, IntoElement, SharedString, Window, div, prelude::*, px,
    relative, rgb,
};
use gpui_component::{
    IndexPath,
    input::{Input, InputState},
    select::{SearchableVec, Select, SelectItem, SelectState},
};

use crate::{theme, ui};

use super::Settings;

pub(super) fn group() -> Div {
    div().flex().flex_col().gap(px(theme::SPACE_2))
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

pub(super) fn save_actions() -> Div {
    actions().mt(px(theme::SPACE_2))
}

pub(super) fn secondary(text: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(theme::active().secondary))
        .child(text.into())
}

pub(super) fn field(
    label: impl Into<SharedString>,
    help: impl Into<SharedString>,
    control: impl IntoElement,
) -> Div {
    let help = help.into();
    row(
        stack()
            .min_w_0()
            .flex_1()
            .child(div().font_weight(FontWeight::MEDIUM).child(label.into()))
            .when(!help.is_empty(), |labels| labels.child(ui::meta(help))),
        div()
            .w(relative(theme::SETTINGS_CONTROL_SHARE))
            .max_w(px(theme::SETTINGS_CONTROL_WIDTH))
            .child(control),
    )
}

pub(super) fn row(label: impl IntoElement, control: impl IntoElement) -> Div {
    div()
        .w_full()
        .flex()
        .items_start()
        .justify_between()
        .gap(px(theme::SPACE_4))
        .border_b_1()
        .border_color(rgb(theme::active().rule))
        .py(px(theme::SPACE_3))
        .child(label)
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
        .bg(rgb(theme::active().rail))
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
            .bg(rgb(theme::active().rail)),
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
