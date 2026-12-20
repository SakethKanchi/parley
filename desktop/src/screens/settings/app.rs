use gpui::{Context, Div, div, prelude::*};
use gpui_component::{Disableable, switch::Switch};

use crate::background::{autostart, launcher};

use super::{Section, Settings, forms::*};

impl Settings {
    pub(super) fn load_autostart(&mut self, cx: &mut Context<Self>) {
        if self.busy == Some(Section::App) {
            return;
        }
        let Some(dir) = self.autostart_dir.clone() else {
            return;
        };
        self.autostart_enabled = None;
        let read = cx
            .background_executor()
            .spawn(async move { autostart::is_enabled(&dir) });
        self._autostart_load = Some(cx.spawn(async move |view, cx| {
            let enabled = read.await;
            let _ = view.update(cx, |view, cx| {
                view.autostart_enabled = Some(enabled);
                cx.notify();
            });
        }));
    }

    pub(super) fn app_view(&self, cx: &mut Context<Self>) -> Div {
        let available = self.autostart_dir.is_some();
        panel().child(
            stack()
                .child(
                    div()
                        .self_start()
                        .debug_selector(|| "app-autostart".to_owned())
                        .child(
                            Switch::new("app-autostart")
                                .label("Start Parley when I log in")
                                .checked(self.autostart_enabled.unwrap_or(false))
                                .disabled(
                                    !available
                                        || self.autostart_enabled.is_none()
                                        || self.busy.is_some(),
                                )
                                .on_change(cx.listener(|view, enabled, _, cx| {
                                    view.save_autostart(*enabled, cx);
                                })),
                        ),
                )
                .child(secondary(
                    "Opens Parley in the tray when you sign in to this computer.",
                ))
                .when(!available, |row| {
                    row.child(secondary("No user configuration directory is available."))
                }),
        )
    }

    fn save_autostart(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(dir) = self.autostart_dir.clone() else {
            return;
        };
        self.run(
            cx,
            async move {
                tokio::task::spawn_blocking(move || {
                    let exe = launcher::launch_path(
                        std::env::var_os("APPIMAGE"),
                        std::env::current_exe(),
                    )?;
                    autostart::set_enabled(&dir, &exe, enabled)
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
