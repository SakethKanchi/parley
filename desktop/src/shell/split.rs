#[cfg(test)]
mod tests;

use std::{ops::Range, rc::Rc};

use gpui::{
    App, Context, Entity, IntoElement, Pixels, Role, Subscription, div, prelude::*, px, rgb,
};
use gpui_component::resizable::{
    ResizablePanelEvent, ResizablePanelGroup, ResizableState, h_resizable, resizable_panel,
};

use crate::theme;

use super::preferences::UiPreferences;

pub(super) fn rail_width(viewport: Pixels) -> Pixels {
    px(if viewport < px(theme::COMPACT) {
        theme::COMPACT_RAIL_WIDTH
    } else {
        theme::RAIL_WIDTH
    })
}

pub(super) fn content_width(viewport: Pixels) -> Pixels {
    (viewport - rail_width(viewport)).min(px(theme::CONTENT_MAX))
}

pub(crate) fn meetings_visible(viewport: Pixels) -> bool {
    content_width(viewport) >= px(theme::MEETINGS_SPLIT)
}

pub(crate) fn reading_visible(detail: Pixels) -> bool {
    detail >= px(theme::READING_SPLIT)
}

#[derive(Clone, Copy)]
pub(crate) enum Pane {
    Meetings,
    Notes,
}

impl Pane {
    fn range(self, available: Pixels) -> Range<Pixels> {
        let (min, max) = match self {
            Self::Meetings => (theme::MEETINGS_PANE_MIN, theme::MEETINGS_PANE_MAX),
            Self::Notes => (theme::NOTES_PANE_MIN, theme::NOTES_PANE_MAX),
        };
        let min = px(min);
        min..px(max).min(available - self.other_min()).max(min)
    }

    fn clamp(self, width: Pixels, available: Pixels) -> Pixels {
        let range = self.range(available);
        width.clamp(range.start, range.end)
    }

    fn other_min(self) -> Pixels {
        px(match self {
            Self::Meetings => theme::DETAIL_PANE_MIN,
            Self::Notes => theme::TRANSCRIPT_PANE_MIN,
        })
    }

    fn preferred(self, cx: &App) -> Pixels {
        let prefs = UiPreferences::get(cx);
        px(match self {
            Self::Meetings => prefs.meetings_width,
            Self::Notes => prefs.notes_width,
        })
    }
}

pub(crate) struct Split {
    pane: Pane,
    state: Entity<ResizableState>,
    _resized: Subscription,
}

impl Split {
    pub fn new<T: 'static>(pane: Pane, cx: &mut Context<T>) -> Self {
        let state = cx.new(|_| ResizableState::default());
        let resized = cx.subscribe(&state, move |_, state, _: &ResizablePanelEvent, cx| {
            if let Some(width) = state.read(cx).sizes().first().map(|width| width.as_f32()) {
                UiPreferences::update(cx, |prefs| match pane {
                    Pane::Meetings => prefs.meetings_width = width,
                    Pane::Notes => prefs.notes_width = width,
                });
            }
        });
        Self {
            pane,
            state,
            _resized: resized,
        }
    }

    pub fn first_width(&self, available: Pixels, cx: &App) -> Pixels {
        let state = self.state.read(cx);
        let width = state
            .sizes()
            .first()
            .copied()
            .unwrap_or_else(|| self.pane.preferred(cx));
        self.pane.clamp(width, available)
    }

    pub fn render(
        &self,
        available: Pixels,
        first: impl IntoElement,
        second: impl IntoElement,
        cx: &App,
    ) -> ResizablePanelGroup {
        let (id, label) = match self.pane {
            Pane::Meetings => ("meetings-split", "Resize meeting list"),
            Pane::Notes => ("reading-split", "Resize notes and transcript"),
        };
        let state = self.state.clone();
        let first_range = self.pane.range(available);
        h_resizable(id)
            .with_state(&self.state)
            .with_handle_appearance(Rc::new(move |_, _, _| {
                let state = state.clone();
                Some(
                    div()
                        .id("pane-divider")
                        .debug_selector(move || label.into())
                        .role(Role::Splitter)
                        .aria_label(label)
                        .aria_description("Use the Left and Right arrow keys to resize.")
                        .focusable()
                        .tab_stop(true)
                        .w(px(theme::PANE_DIVIDER_WIDTH))
                        .h_full()
                        .bg(rgb(theme::active().control_edge))
                        .hover(|style| style.bg(rgb(theme::active().amber)))
                        .focus_visible(|style| style.bg(rgb(theme::active().amber)))
                        .on_key_down(move |event, window, cx| {
                            let direction = match event.keystroke.key.as_str() {
                                "left" => -1.,
                                "right" => 1.,
                                _ => return,
                            };
                            cx.stop_propagation();
                            state.update(cx, |state, cx| {
                                if let Some(size) = state.sizes().first().copied() {
                                    state.resize_panel(
                                        0,
                                        size + px(theme::PANE_KEY_STEP * direction),
                                        window,
                                        cx,
                                    );
                                }
                            });
                        })
                        .into_any_element(),
                )
            }))
            .child(
                resizable_panel()
                    .size(self.pane.clamp(self.pane.preferred(cx), available))
                    .size_range(first_range)
                    .fixed()
                    .child(first),
            )
            .child(
                resizable_panel()
                    .size_range(self.pane.other_min()..Pixels::MAX)
                    .child(second),
            )
    }
}
