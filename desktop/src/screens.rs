pub mod action_items;
pub mod analytics;
pub mod first_run;
pub mod live;
pub mod meeting;
pub mod meetings;
pub mod search;
pub mod settings;

use gpui::{Div, FontWeight, Role, div, prelude::*, px, rgb};

use crate::theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Meetings,
    Meeting(i64),
    Live,
    ActionItems,
    Search,
    Analytics,
    Settings,
    FirstRun,
}

impl Screen {
    pub fn title(self) -> &'static str {
        match self {
            Self::Meetings => "Meetings",
            Self::Meeting(_) => "Meeting",
            Self::Live => "Live",
            Self::ActionItems => "Action items",
            Self::Search => "Search",
            Self::Analytics => "Analytics",
            Self::Settings => "Settings",
            Self::FirstRun => "Set up Discord",
        }
    }
}

/// A screen emits this event to request a route change from the shell.
pub struct Navigate(pub Screen);

pub(crate) fn op_error(error: web_api::ops::Error) -> String {
    error.message().to_owned()
}

pub fn heading(label: &'static str) -> impl gpui::IntoElement {
    theme::HEADLINE
        .style(div().id("screen-heading").role(Role::Heading).aria_level(1))
        .child(label)
}

fn coming(title: impl Into<gpui::SharedString>, message: &'static str) -> Div {
    theme::panel()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_2))
        .p(px(theme::SPACE_6))
        .child(theme::TITLE.style(div()).child(title.into()))
        .child(div().text_color(rgb(theme::SECONDARY)).child(message))
}

pub fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .focusable()
        .tab_stop(true)
        .role(Role::Button)
        .aria_label(label)
        .cursor_pointer()
        .border_1()
        .border_color(gpui::transparent_black())
        .font_weight(FontWeight::MEDIUM)
        .focus_visible(|style| style.border_color(rgb(theme::AMBER)))
        .hover(|style| style.bg(rgb(theme::HOVER)))
}

#[cfg(test)]
mod test_support {
    use std::{
        fs,
        path::PathBuf,
        sync::{Arc, LazyLock},
        time::{SystemTime, UNIX_EPOCH},
    };

    use crate::AppData;

    pub(super) struct TempDir(pub PathBuf);

    impl TempDir {
        pub(super) fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("parley-screen-test-{}-{nonce}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        pub(super) fn app_data(&self) -> AppData {
            static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .unwrap()
            });
            AppData::detached(
                Arc::new(store::Store::open(":memory:").unwrap()),
                self.0.clone(),
                RUNTIME.handle().clone(),
            )
            .unwrap()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
