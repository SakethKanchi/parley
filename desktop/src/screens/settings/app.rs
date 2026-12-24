use gpui::{Context, Div, Role, div, prelude::*};
use gpui_component::{Disableable, switch::Switch};

use crate::{
    background::{autostart, launch_path},
    shell::preferences::UiPreferences,
    theme::{self, ThemeChoice},
    ui,
};

use super::{Section, Settings, forms::*};

fn appearance(cx: &Context<Settings>) -> Div {
    let current = UiPreferences::get(cx).theme;
    row(
        stack()
            .min_w_0()
            .flex_1()
            .child("Appearance")
            .child(ui::meta("System follows this computer’s appearance.")),
        actions()
            .id("appearance-options")
            .role(Role::Group)
            .aria_label("Appearance")
            .children(ThemeChoice::ALL.map(|choice| {
                let id = format!("appearance-{}", choice.slug());
                ui::filter_chip(id.clone(), choice.label(), current == choice)
                    .debug_selector(move || id.clone())
                    .child(choice.label())
                    .on_click(cx.listener(move |_, _, window, cx| {
                        UiPreferences::update(cx, |prefs| prefs.theme = choice);
                        theme::set_choice(choice, window, cx);
                        cx.notify();
                    }))
            })),
    )
}

impl Settings {
    pub(super) fn load_autostart(&mut self, cx: &mut Context<Self>) {
        if self.busy == Some(Section::App) {
            return;
        }
        let Some(location) = self.autostart.clone() else {
            return;
        };
        self.autostart_enabled = None;
        let read = cx
            .background_executor()
            .spawn(async move { autostart::is_enabled(&location) });
        self._autostart_load = Some(cx.spawn(async move |view, cx| {
            let enabled = read.await;
            let _ = view.update(cx, |view, cx| {
                view.autostart_enabled = Some(enabled);
                cx.notify();
            });
        }));
    }

    pub(super) fn app_view(&self, cx: &mut Context<Self>) -> Div {
        let available = self.autostart.is_some();
        group().child(appearance(cx)).child(row(
            stack()
                .flex_1()
                .child("Start Parley when I log in")
                .child(ui::meta(
                    "Opens Parley in the tray when you sign in to this computer.",
                ))
                .when(!available, |row| {
                    row.child(ui::meta("No user configuration directory is available."))
                }),
            div().debug_selector(|| "app-autostart".to_owned()).child(
                Switch::new("app-autostart")
                    .accessibility_label("Start Parley when I log in")
                    .checked(self.autostart_enabled.unwrap_or(false))
                    .disabled(!available || self.autostart_enabled.is_none() || self.busy.is_some())
                    .on_change(
                        cx.listener(|view, enabled, _, cx| view.save_autostart(*enabled, cx)),
                    ),
            ),
        ))
    }

    fn save_autostart(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(location) = self.autostart.clone() else {
            return;
        };
        self.run(
            cx,
            async move {
                tokio::task::spawn_blocking(move || {
                    let exe = launch_path(std::env::var_os("APPIMAGE"), std::env::current_exe())?;
                    autostart::set_enabled(&location, &exe, enabled)
                })
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| format!("Could not change start at login: {error}"))
            },
            move |view, ()| {
                view.autostart_enabled = Some(enabled);
                Ok("Login setting saved.".into())
            },
        );
    }
}
