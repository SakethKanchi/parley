use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, DismissEvent, ElementId, Entity, Focusable, IntoElement, MouseButton,
    Pixels, Point, RenderOnce, Subscription, Window, anchored, deferred, div, point, prelude::*,
    px, rgb,
};
use gpui_component::{
    Icon,
    menu::{PopupMenu, PopupMenuItem, ShowContextMenu},
};

use super::{RowAction, RowHandler, actions, t};

#[derive(IntoElement)]
pub(super) struct RowMenu {
    pub(super) id: ElementId,
    pub(super) row: AnyElement,
    pub(super) actions: Rc<Vec<RowAction>>,
    pub(super) handler: RowHandler,
}

struct OpenMenu {
    at: Point<Pixels>,
    view: Entity<PopupMenu>,
    _dismiss: Subscription,
}

impl RenderOnce for RowMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state((self.id.clone(), "open"), cx, |_, _| None::<OpenMenu>);
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let open = Rc::new({
            let state = state.downgrade();
            move |at, window: &mut Window, cx: &mut App| {
                let Some(state) = state.upgrade() else {
                    return;
                };
                let focused = window.focused(cx);
                let view = PopupMenu::build(window, cx, |menu, _, _| {
                    let menu = if let Some(focus) = focused {
                        menu.action_context(focus)
                    } else {
                        menu
                    };
                    self.actions.iter().fold(menu, |menu, action| {
                        let handler = self.handler.clone();
                        let id = action.id;
                        menu.item(
                            PopupMenuItem::new(action.label)
                                .icon(Icon::empty().path(actions::entry(id).icon))
                                .disabled(action.disabled)
                                .on_click(move |_, window, cx| {
                                    let handler = handler.clone();
                                    window.defer(cx, move |window, cx| handler(id, window, cx));
                                }),
                        )
                    })
                });
                let weak = state.downgrade();
                let dismiss = window.subscribe(&view, cx, move |_, _: &DismissEvent, _, cx| {
                    let _ = weak.update(cx, |open, cx| {
                        *open = None;
                        cx.notify();
                    });
                });
                view.focus_handle(cx).focus(window, cx);
                state.update(cx, |open, cx| {
                    *open = Some(OpenMenu {
                        at,
                        view,
                        _dismiss: dismiss,
                    });
                    cx.notify();
                });
            }
        });
        let viewport = window.viewport_size();
        let surface = state.read(cx).as_ref().map(|menu| {
            let origin = point(px(0.), px(0.));
            div().absolute().top_0().left_0().child(deferred(
                div()
                    .child(
                        anchored().position(origin).child(
                            div()
                                .w(viewport.width)
                                .h(viewport.height)
                                .occlude()
                                .on_scroll(|_, _, cx| cx.stop_propagation()),
                        ),
                    )
                    .child(
                        anchored()
                            .position(menu.at)
                            .snap_to_window_with_margin(px(t::SPACE_2))
                            // The stock menu owns interaction; this clips its built-in elevation.
                            .child(
                                div()
                                    .id("flat-row-menu")
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(rgb(t::active().control_edge))
                                    .rounded(px(t::CONTROL))
                                    .child(menu.view.clone()),
                            ),
                    ),
            ))
        });
        div()
            .on_children_prepainted({
                let bounds = bounds.clone();
                move |children, _, _| {
                    if let Some(row) = children.first() {
                        bounds.set(*row);
                    }
                }
            })
            .id(self.id)
            .relative()
            .on_mouse_down(MouseButton::Right, {
                let open = open.clone();
                move |event, window, cx| {
                    cx.stop_propagation();
                    open(event.position, window, cx);
                }
            })
            .on_action(move |_: &ShowContextMenu, window, cx| {
                let bounds = bounds.get();
                open(point(bounds.left(), bounds.bottom()), window, cx);
            })
            .child(self.row)
            .children(surface)
    }
}
