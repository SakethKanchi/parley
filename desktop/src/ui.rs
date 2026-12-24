use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, AnyWindowHandle, App, ClickEvent, Div, ElementId, FocusHandle, FontWeight,
    MouseButton, RenderOnce, Role, ScrollHandle, SharedString, Stateful, Toggled, Window, div,
    prelude::*, px, rgb,
};
use gpui_component::{
    Icon, Sizable, WindowExt,
    button::{Button, ButtonCustomVariant, ButtonVariants},
    dialog::{Cancel, Confirm, DialogFooter},
    notification::Notification,
};

use crate::{
    actions::{self, Id},
    icons::icon,
    theme as t,
};

mod row_menu;

#[derive(Clone, Copy)]
pub(crate) struct RowAction {
    pub id: Id,
    pub label: &'static str,
    pub disabled: bool,
}

impl RowAction {
    pub(crate) fn new(id: Id) -> Self {
        Self {
            id,
            label: actions::entry(id).label,
            disabled: false,
        }
    }
}

pub(crate) fn move_selection(
    rows: impl Iterator<Item = (usize, i64)>,
    selected: Option<i64>,
    forward: bool,
) -> Option<(usize, i64)> {
    let mut previous = None;
    let mut first = None;
    for row in rows {
        first.get_or_insert(row);
        if forward && previous.is_some_and(|(_, id)| Some(id) == selected) {
            return Some(row);
        }
        if !forward && Some(row.1) == selected {
            return previous.or(Some(row));
        }
        previous = Some(row);
    }
    if forward && previous.is_some_and(|(_, id)| Some(id) == selected) {
        previous
    } else if forward {
        first
    } else {
        previous
    }
}

pub(crate) fn keep_selection(
    ids: impl Iterator<Item = i64>,
    selected: Option<i64>,
    position: Option<usize>,
) -> Option<i64> {
    let mut replacement = None;
    for (index, id) in ids.enumerate() {
        if Some(id) == selected {
            return selected;
        }
        if position.is_some_and(|position| index <= position) {
            replacement = Some(id);
        }
    }
    replacement
}

const ROW_ACTIONS: &str = "row-actions";

#[derive(Clone, Copy)]
pub(crate) enum StripPlacement {
    Inline,
    Meeting { wide: bool, split: bool, open: bool },
    Item { wide: bool },
}

impl StripPlacement {
    fn highlighted(self, selected: bool) -> bool {
        selected || matches!(self, Self::Meeting { open: true, .. })
    }

    fn place(self, strip: Stateful<Div>, fill: u32) -> Stateful<Div> {
        let (wide, inset, cover) = match self {
            Self::Inline => return strip,
            Self::Meeting {
                wide, split: true, ..
            } => (
                wide,
                t::SPACE_4,
                t::COMPACT_MEETING_ACTION_COUNT_WIDTH
                    + t::COMPACT_MEETING_DURATION_WIDTH
                    + t::COMPACT_MEETING_TIME_WIDTH
                    + 2. * t::SPACE_2,
            ),
            Self::Meeting {
                wide, split: false, ..
            } => (
                wide,
                t::SPACE_4,
                t::MEETING_ACTION_COUNT_WIDTH
                    + t::MEETING_DURATION_WIDTH
                    + t::MEETING_TIME_WIDTH
                    + 2. * t::SPACE_3,
            ),
            Self::Item { wide } => (wide, t::SPACE_3, t::ACTION_SOURCE_WIDTH),
        };
        strip
            .absolute()
            .right(px(inset))
            .min_w(px(cover))
            .h(px(t::BUTTON_HEIGHT))
            .justify_end()
            .when(wide, |strip| strip.my_auto().top_0().bottom_0())
            .when(!wide, |strip| strip.bottom(px(t::SPACE_1)))
            .bg(rgb(fill))
            .rounded(px(t::MARK))
            .on_click(|_, _, cx| cx.stop_propagation())
    }
}

type RowHandler = Rc<dyn Fn(Id, &mut Window, &mut App)>;

#[derive(Default)]
pub(crate) struct RevealRow {
    pub scroll: ScrollHandle,
    pending: Rc<Cell<Option<i64>>>,
}

impl RevealRow {
    pub(crate) fn select(&self, id: i64) {
        self.pending.set(Some(id));
    }

    pub(crate) fn track(&self, id: i64, row: Div) -> Div {
        if self.pending.get() != Some(id) {
            return row;
        }
        let scroll = self.scroll.clone();
        let pending = self.pending.clone();
        row.on_children_prepainted(move |children, window, _| {
            let Some(row) = children.first() else {
                return;
            };
            if pending.get() != Some(id) {
                return;
            }
            pending.set(None);
            let viewport = scroll.bounds();
            let delta = if row.top() < viewport.top() || row.size.height > viewport.size.height {
                viewport.top() - row.top()
            } else if row.bottom() > viewport.bottom() {
                viewport.bottom() - row.bottom()
            } else {
                return;
            };
            let scroll = scroll.clone();
            window.on_next_frame(move |window, _| {
                let mut offset = scroll.offset();
                offset.y += delta;
                scroll.set_offset(offset);
                window.refresh();
            });
        })
    }
}

#[derive(IntoElement)]
struct RowStrip {
    actions: Rc<Vec<RowAction>>,
    selected: bool,
    selection_focus: FocusHandle,
    placement: StripPlacement,
    handler: RowHandler,
    row_id: i64,
    row_title: SharedString,
    fill: u32,
}

impl RenderOnce for RowStrip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_component::Disableable;
        let focus = window.use_keyed_state("row-action-focus", cx, |_, cx| cx.focus_handle());
        let focus = focus.read(cx);
        let visible = window.last_input_was_keyboard()
            && (focus.contains_focused(window, cx)
                || (self.selected && self.selection_focus.is_focused(window)));
        let strip = div()
            .id(ROW_ACTIONS)
            .track_focus(focus)
            .role(Role::Group)
            .aria_label("Row actions")
            .flex()
            .flex_shrink_0()
            .items_center()
            .opacity(if visible { 1. } else { 0. })
            .group_hover(ROW_ACTIONS, |style| style.opacity(1.).bg(rgb(self.fill)))
            .children(self.actions.iter().copied().map(|action| {
                let entry = actions::entry(action.id);
                let handler = self.handler.clone();
                let row_id = self.row_id;
                let variant = if matches!(action.id, Id::DeleteItem | Id::DeleteMeeting) {
                    Variant::quiet_danger(cx)
                } else {
                    Variant::Quiet
                };
                let selector = match action.id {
                    Id::ToggleItem => "check",
                    Id::EditItem => "edit",
                    Id::ReassignItem => "reassign",
                    Id::DeleteItem => "delete",
                    _ => action.label,
                };
                icon_button(action.label, entry.icon, action.label, variant)
                    .accessibility_label(format!("{}: {}", action.label, self.row_title))
                    .tooltip(
                        entry
                            .keys
                            .first()
                            .map_or_else(|| action.label.to_owned(), |_| entry.tip()),
                    )
                    .debug_selector(move || format!("{selector}-{row_id}"))
                    .disabled(action.disabled)
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        handler(action.id, window, cx);
                    })
            }));
        let fill = if self.placement.highlighted(self.selected) {
            self.fill
        } else {
            t::active().surface
        };
        self.placement.place(strip, fill)
    }
}

pub(crate) fn row_actions(
    row: Stateful<Div>,
    (row_id, row_title): (i64, SharedString),
    selected: bool,
    actions: Vec<RowAction>,
    selection_focus: &FocusHandle,
    placement: StripPlacement,
    handler: impl Fn(Id, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let handler: RowHandler = Rc::new(handler);
    let actions = Rc::new(actions);
    let highlighted = placement.highlighted(selected);
    let fill = if highlighted {
        t::active().selected
    } else {
        t::active().hover
    };
    let row = row
        .relative()
        .group(ROW_ACTIONS)
        .hover(|style| style.bg(rgb(fill)))
        .when(highlighted, |row| {
            row.bg(rgb(fill))
                .border_t_1()
                .border_color(rgb(t::active().amber))
        })
        .child(RowStrip {
            actions: actions.clone(),
            selected,
            selection_focus: selection_focus.clone(),
            placement,
            handler: handler.clone(),
            row_id,
            row_title,
            fill,
        });
    row_menu::RowMenu {
        id: ("row-menu", row_id as u64).into(),
        row: row.into_any_element(),
        actions,
        handler,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Variant {
    Default,
    Primary,
    Quiet,
    QuietDanger(ButtonCustomVariant),
    Danger,
}

impl Variant {
    pub(crate) fn quiet_danger(cx: &App) -> Self {
        Self::QuietDanger(
            ButtonCustomVariant::new(cx)
                .foreground(rgb(t::active().secondary).into())
                .hover_foreground(rgb(t::active().paper).into())
                .hover(rgb(t::active().danger_hover).into())
                .active(rgb(t::active().danger_active).into()),
        )
    }
}

pub(crate) fn button(id: impl Into<ElementId>, variant: Variant) -> Button {
    let base = t::BODY
        .style(Button::new(id))
        // The component reapplies its size to the inner label. Large is one rem (14 px).
        .large()
        .font_weight(FontWeight::MEDIUM)
        .h(px(t::BUTTON_HEIGHT))
        .px(px(14.));
    match variant {
        Variant::Default => base,
        Variant::Primary => base.primary().font_weight(FontWeight::SEMIBOLD),
        Variant::Quiet => base.ghost().text_color(rgb(t::active().secondary)),
        Variant::QuietDanger(style) => base.custom(style),
        Variant::Danger => base
            .danger()
            .border_1()
            .border_color(rgb(t::active().record_red)),
    }
}

pub(crate) fn confirm_footer(label: &'static str, variant: Variant) -> DialogFooter {
    DialogFooter::new()
        .child(
            button("cancel", Variant::Default)
                .label("Cancel")
                .on_click(|_, window, cx| window.dispatch_action(Box::new(Cancel), cx)),
        )
        .child(
            button("confirm", variant)
                .label(label)
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(Confirm { secondary: false }), cx)
                }),
        )
}

pub(crate) fn icon_button(
    id: impl Into<ElementId>,
    path: &'static str,
    label: impl Into<SharedString>,
    variant: Variant,
) -> Button {
    let label = label.into();
    button(id, variant)
        .w(px(t::BUTTON_HEIGHT))
        .px_0()
        .icon(Icon::empty().path(path))
        .accessibility_label(label.clone())
        .tooltip(label)
}

/// Focusable rows, tabs and navigation entries have their own layout and semantic role.
pub(crate) fn control(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    row_control(id, label).hover(|style| style.bg(rgb(t::active().hover)))
}

pub(crate) fn row_control(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    t::BODY
        .style(div().id(id))
        .focusable()
        .tab_stop(true)
        .role(Role::Button)
        .aria_label(label)
        .cursor_pointer()
        .border_1()
        .border_color(gpui::transparent_black())
        .font_weight(FontWeight::MEDIUM)
        .focus_visible(|style| style.border_color(rgb(t::active().amber)))
}

pub(crate) fn toolbar(title: impl IntoElement, actions: impl IntoElement) -> Div {
    div()
        .h(px(t::TOOLBAR_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(t::SPACE_3))
        .px(px(t::CONTENT_INSET))
        .bg(rgb(t::active().ground))
        .border_b_1()
        .border_color(rgb(t::active().rule))
        .child(title)
        .child(
            div()
                .h_full()
                .flex_1()
                .when(cfg!(target_os = "macos"), |drag| {
                    drag.window_control_area(gpui::WindowControlArea::Drag)
                }),
        )
        .child(actions)
}

pub(crate) fn filter_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    control(id, label)
        .h(px(t::BUTTON_HEIGHT))
        .px(px(t::SPACE_3))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(t::SPACE_2))
        .rounded(px(t::CONTROL))
        .border_color(rgb(t::active().control_edge))
        .text_color(rgb(t::active().secondary))
        .aria_toggled(if selected {
            Toggled::True
        } else {
            Toggled::False
        })
        .when(selected, |chip| {
            let palette = t::active();
            chip.border_color(rgb(palette.amber).opacity(palette.active_chip_edge_opacity))
                .bg(rgb(palette.amber).opacity(0.12))
                .text_color(rgb(palette.amber))
        })
}

pub(crate) fn toolbar_title(title: impl Into<SharedString>) -> Stateful<Div> {
    t::TOOLBAR_TITLE
        .style(div().id("screen-heading").role(Role::Heading).aria_level(1))
        .truncate()
        .child(title.into())
}

pub(crate) fn scroll_page(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .size_full()
        .flex()
        .flex_col()
        .gap(px(t::SPACE_4))
        .py(px(t::SPACE_6))
        .pl(px(t::CONTENT_INSET))
        .pr(px(t::CONTENT_INSET + t::SCROLL_GUTTER))
}

pub(crate) fn section(title: impl Into<SharedString>) -> Stateful<Div> {
    let title = title.into();
    t::TITLE
        .style(div().id(title.clone()).role(Role::Heading).aria_level(2))
        .child(title)
}

pub(crate) fn meta(text: impl Into<SharedString>) -> Div {
    t::META
        .style(div())
        .text_color(rgb(t::active().muted))
        .child(text.into())
}

#[derive(Clone, Copy)]
pub(crate) enum Severity {
    Error,
    Warning,
    Info,
}

pub(crate) fn callout(
    id: &'static str,
    text: impl Into<SharedString>,
    level: Severity,
) -> Stateful<Div> {
    let (glyph, edge, role) = match level {
        Severity::Error => ("warning", t::active().record_red, Role::Alert),
        Severity::Warning => ("warning", t::active().amber, Role::Alert),
        Severity::Info => ("icons/info.svg", t::active().control_edge, Role::Status),
    };
    t::BODY
        .style(div().id(id).role(role))
        .flex()
        .items_start()
        .gap(px(t::SPACE_2))
        .border_1()
        .border_color(rgb(edge).opacity(0.55))
        .bg(rgb(edge).opacity(0.08))
        .rounded(px(t::CONTROL))
        .px(px(t::SPACE_3))
        .py(px(t::SPACE_2))
        .child(icon(glyph, 16., edge))
        .child(div().min_w_0().child(text.into()))
}

pub(crate) fn empty_state(
    glyph: &'static str,
    title: impl Into<SharedString>,
    body: impl Into<SharedString>,
    action: Option<AnyElement>,
) -> Div {
    t::panel()
        .flex()
        .flex_col()
        .items_start()
        .flex_shrink_0()
        .gap(px(t::SPACE_2))
        .p(px(t::SPACE_6))
        .child(icon(glyph, 22., t::active().secondary))
        .child(section(title))
        .child(
            div()
                .text_color(rgb(t::active().secondary))
                .child(body.into()),
        )
        .children(action)
}

pub(crate) fn loading(glyph: &'static str, label: &'static str, rows: usize) -> Stateful<Div> {
    div()
        .id("skeleton")
        .role(Role::Status)
        .aria_label(label)
        .flex()
        .flex_col()
        .flex_shrink_0()
        .children((0..rows).map(|index| {
            div()
                .flex()
                .items_center()
                .gap(px(t::SPACE_3))
                .h(px(t::SKELETON_ROW))
                .border_b_1()
                .border_color(rgb(t::active().rule))
                .child(icon(glyph, 16., t::active().control_edge))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(t::SPACE_2))
                        .child(
                            div()
                                .w(px(176. - 16. * (index % 3) as f32))
                                .h(px(10.))
                                .rounded(px(t::MARK))
                                .bg(rgb(t::active().hover)),
                        )
                        .child(
                            div()
                                .w(px(112.))
                                .h(px(6.))
                                .rounded(px(t::MARK))
                                .bg(rgb(t::active().surface)),
                        ),
                )
        }))
}

pub(crate) fn kbd(key: impl Into<SharedString>) -> Div {
    meta(key)
        .bg(rgb(t::active().rail))
        .border_1()
        .border_color(rgb(t::active().control_edge))
        .rounded(px(t::MARK))
        .px(px(t::SPACE_1))
}

pub(crate) fn notify(window: Option<AnyWindowHandle>, notification: Notification, cx: &mut App) {
    if let Some(window) = window {
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                window.push_notification(notification, cx)
            });
        });
    }
}

pub(crate) fn checkbox(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    content: Option<AnyElement>,
    click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let has_content = content.is_some();
    let indicator = div()
        .size(px(16.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .when(has_content, |mark| mark.mt(px(2.)))
        .rounded(px(t::MARK))
        .border_1()
        .border_color(rgb(if checked {
            t::active().amber
        } else {
            t::active().control_edge
        }))
        .bg(rgb(if checked {
            t::active().amber_fill
        } else {
            t::active().rail
        }))
        .when(checked, |mark| {
            mark.child(icon("icons/check.svg", 12., t::active().on_amber))
        });
    div()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(label)
        .aria_toggled(if checked {
            Toggled::True
        } else {
            Toggled::False
        })
        .flex()
        .items_start()
        .gap(px(t::SPACE_2))
        .rounded(px(t::MARK))
        .when(!has_content, |mark| {
            mark.size(px(18.))
                .border_1()
                .border_color(gpui::transparent_black())
        })
        .child(indicator)
        .children(content)
        .when_else(
            disabled,
            |mark| mark.opacity(0.5).aria_description("Unavailable"),
            |mark| {
                mark.focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .focus_visible(|style| {
                        style
                            .border_color(rgb(t::active().amber))
                            .bg(rgb(t::active().amber).opacity(0.12))
                    })
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(click)
            },
        )
}

#[cfg(test)]
mod tests {
    use gpui::{
        Context, IntoElement, Render, TestAppContext, VisualTestContext, Window, div, prelude::*,
        px, size,
    };
    use gpui_component::Root;

    #[test]
    fn keeps_a_selection_when_the_row_first_appears() {
        assert_eq!(
            super::keep_selection([2, 7, 9].into_iter(), Some(7), None),
            Some(7)
        );
        assert_eq!(
            super::keep_selection([2, 9].into_iter(), Some(7), None),
            None
        );
    }

    struct ButtonSize;

    #[derive(IntoElement)]
    struct LabelSizeProbe;

    impl gpui::RenderOnce for LabelSizeProbe {
        fn render(self, window: &mut Window, _: &mut gpui::App) -> impl IntoElement {
            let size = window.text_style().font_size.to_pixels(window.rem_size());
            div().debug_selector(move || format!("button-label-size:{}", size.as_f32()))
        }
    }

    impl Render for ButtonSize {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            super::button("font-test", super::Variant::Default)
                .label("Open Settings")
                .child(LabelSizeProbe)
        }
    }

    #[gpui::test]
    fn button_renders_its_label_at_fourteen_pixels(cx: &mut TestAppContext) {
        cx.update(crate::theme::install_components);
        let window = cx.open_window(size(px(420.), px(200.)), |window, cx| {
            let content = cx.new(|_| ButtonSize);
            Root::new(content, window, cx)
        });
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("button-label-size:14").is_some());
    }
}
