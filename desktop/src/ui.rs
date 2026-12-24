use gpui::{
    AnyElement, AnyWindowHandle, App, ClickEvent, Div, ElementId, FontWeight, MouseButton, Role,
    SharedString, Stateful, Toggled, Window, div, prelude::*, px, rgb,
};
use gpui_component::{
    Icon, Sizable, WindowExt,
    button::{Button, ButtonCustomVariant, ButtonVariants},
    dialog::{Cancel, Confirm, DialogFooter},
    notification::Notification,
};

use crate::{icons::icon, theme as t};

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
                .foreground(rgb(t::SECONDARY).into())
                .hover_foreground(rgb(t::PAPER).into())
                .hover(rgb(t::DANGER_HOVER).into())
                .active(rgb(t::DANGER_ACTIVE).into()),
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
        Variant::Quiet => base.ghost().text_color(rgb(t::SECONDARY)),
        Variant::QuietDanger(style) => base.custom(style),
        Variant::Danger => base
            .danger()
            .border_1()
            .border_color(rgb(t::RECORD_RED).opacity(0.65)),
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
        .focus_visible(|style| style.border_color(rgb(t::AMBER)))
        .hover(|style| style.bg(rgb(t::HOVER)))
}

pub(crate) fn toolbar(title: impl IntoElement, actions: impl IntoElement) -> Div {
    div()
        .h(px(t::TOOLBAR_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(t::SPACE_3))
        .px(px(t::CONTENT_INSET))
        .bg(rgb(t::GROUND))
        .border_b_1()
        .border_color(rgb(t::RULE))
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
        .border_color(rgb(t::CONTROL_EDGE))
        .text_color(rgb(t::SECONDARY))
        .aria_toggled(if selected {
            Toggled::True
        } else {
            Toggled::False
        })
        .when(selected, |chip| {
            chip.border_color(rgb(t::AMBER).opacity(0.7))
                .bg(rgb(t::AMBER).opacity(0.12))
                .text_color(rgb(t::AMBER))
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
        .text_color(rgb(t::MUTED))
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
        Severity::Error => ("warning", t::RECORD_RED, Role::Alert),
        Severity::Warning => ("warning", t::AMBER, Role::Alert),
        Severity::Info => ("icons/info.svg", t::CONTROL_EDGE, Role::Status),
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
        .child(icon(glyph, 22., t::SECONDARY))
        .child(section(title))
        .child(div().text_color(rgb(t::SECONDARY)).child(body.into()))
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
                .border_color(rgb(t::RULE))
                .child(icon(glyph, 16., t::CONTROL_EDGE))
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
                                .bg(rgb(t::HOVER)),
                        )
                        .child(
                            div()
                                .w(px(112.))
                                .h(px(6.))
                                .rounded(px(t::MARK))
                                .bg(rgb(t::SURFACE)),
                        ),
                )
        }))
}

pub(crate) fn kbd(key: impl Into<SharedString>) -> Div {
    meta(key)
        .bg(rgb(t::RAIL))
        .border_1()
        .border_color(rgb(t::CONTROL_EDGE))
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
        .border_color(rgb(if checked { t::AMBER } else { t::CONTROL_EDGE }))
        .bg(rgb(if checked { t::AMBER } else { t::RAIL }))
        .when(checked, |mark| {
            mark.child(icon("icons/check.svg", 12., t::ON_AMBER))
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
                            .border_color(rgb(t::AMBER))
                            .bg(rgb(t::AMBER).opacity(0.12))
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
