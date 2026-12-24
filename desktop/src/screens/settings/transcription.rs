use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use gpui::{Context, Div, Role, Subscription, Task, Window, div, prelude::*, px, rgb};
use gpui_component::{Disableable, progress::Progress, select::SelectEvent};
use serde_json::{Map, Value, json};
use store::config::GuildConfig;
use stt_client::{
    STT_PROVIDERS,
    whisper::{
        CancellationToken, DEFAULT_WHISPER_MODEL, WHISPER_MODELS, WhisperModel,
        download_whisper_model, list_whisper_models, remove_whisper_model, whisper_model,
    },
};

use crate::{theme, ui};

use super::{Settings, forms::*};

pub(super) struct SpeechForm {
    mode: ChoiceState,
    language: ChoiceState,
    cloud_model: ChoiceState,
    installed: Option<Result<Vec<&'static WhisperModel>, String>>,
    download: Option<Download>,
    _mode_change: Subscription,
}

struct Download {
    model: &'static WhisperModel,
    cancel: CancellationToken,
    done: Arc<AtomicU64>,
    _poll: Task<()>,
}

impl Drop for Download {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Settings {
    fn whisper_dir(&self) -> PathBuf {
        stt_client::whisper_models_dir(&self.data.state.data_dir)
    }

    pub(super) fn transcription_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.speech.is_none() {
            let saved = self.saved_config();
            let mode = choices(
                vec![
                    Choice::new("whisper", "Built-in Whisper"),
                    Choice::new("openai", "OpenAI-compatible cloud"),
                ],
                Some(if saved.stt_provider.as_deref() == Some("openai") {
                    "openai"
                } else {
                    "whisper"
                }),
                false,
                window,
                cx,
            );
            let cloud_models = STT_PROVIDERS
                .iter()
                .find(|provider| provider.provider == "openai")
                .unwrap()
                .models;
            let cloud_model = saved
                .stt_model
                .as_deref()
                .filter(|model| cloud_models.contains(model))
                .unwrap_or(cloud_models[0]);
            let cloud_model = choices(
                cloud_models
                    .iter()
                    .map(|&model| Choice::new(model, model))
                    .collect(),
                Some(cloud_model),
                false,
                window,
                cx,
            );
            let language = languages(
                saved.language.as_deref().unwrap_or("auto"),
                ("auto", "Auto-detect"),
                window,
                cx,
            );
            let mode_change = cx.subscribe_in(
                &mode,
                window,
                |_: &mut Self, _, _: &SelectEvent<Choices>, _, cx| cx.notify(),
            );
            self.speech = Some(SpeechForm {
                mode,
                language,
                cloud_model,
                installed: None,
                download: None,
                _mode_change: mode_change,
            });
            self.refresh_models(cx);
        }
        let form = self.speech.as_ref().unwrap();
        let cloud = selected(&form.mode, cx) == "openai";
        let cloud_available = self.provider_configured("openai");
        let busy = self.busy.is_some();
        let saved = self.saved_config();
        stack().gap(px(theme::SPACE_6))
            .child(group()
                .child(choice_field("transcription-mode", "Mode", "Transcribe on this device or send audio to an OpenAI-compatible endpoint.", &form.mode, busy))
                .when(saved.stt_provider.as_deref() == Some("sidecar"), |panel| panel.child(secondary("This server used a local sidecar. Choose an installed Whisper model or cloud transcription to switch.")))
                .child(choice_field("transcription-language", "Spoken language", "Hint the primary language spoken in voice channels.", &form.language, busy))
                .when(cloud, |panel| panel
                    .child(choice_field("transcription-cloud-model", "Cloud model", "Uses the shared OpenAI API key.", &form.cloud_model, busy))
                    .when(!cloud_available, |panel| panel.child(actions().child(secondary("OpenAI is not configured.")).child(self.keys_link(cx)))))
                .child(save_actions().child(ui::button("save-transcription", ui::Variant::Primary).label("Save transcription").disabled(busy)
                    .on_click(cx.listener(|view, _, _, cx| view.save_transcription(cx))))))
            .when(!cloud, |body| body.child(self.whisper_models(cx)))
    }

    fn save_transcription(&mut self, cx: &mut Context<Self>) {
        let form = self.speech.as_ref().unwrap();
        let saved = self.saved_config();
        let cloud = selected(&form.mode, cx) == "openai";
        let model = if cloud {
            selected(&form.cloud_model, cx)
        } else {
            selected_whisper(saved)
        };
        let patch = speech_patch(saved, cloud, model, selected(&form.language, cx));
        if patch.as_object().is_some_and(Map::is_empty) {
            self.report(Ok("No transcription settings changed.".into()), cx);
            return;
        }
        self.save_guild(patch, "Transcription settings saved.", |_| {}, cx);
    }

    fn whisper_models(&self, cx: &Context<Self>) -> Div {
        let form = self.speech.as_ref().unwrap();
        let saved = self.saved_config();
        let mut area = group().child(stack().child(ui::section("Whisper models")).child(
            secondary(
                "Downloads are shared across servers. Choose a model to use for this server.",
            ),
        ));
        if let Some(Err(error)) = &form.installed {
            return area.child(secondary(error.clone())).child(
                actions().child(
                    ui::button("retry-whisper-models", ui::Variant::Default)
                        .label("Retry")
                        .disabled(self.busy.is_some())
                        .on_click(cx.listener(|view, _, _, cx| view.refresh_models(cx))),
                ),
            );
        }
        let Some(Ok(installed)) = &form.installed else {
            return area.child(ui::loading(
                "icons/audio-lines.svg",
                "Checking downloaded models",
                3,
            ));
        };
        let current =
            (saved.stt_provider.as_deref() == Some("whisper")).then(|| selected_whisper(saved));
        for (index, model) in WHISPER_MODELS.iter().enumerate() {
            let active = current == Some(model.id);
            let on_disk = installed.contains(&model);
            let download = form
                .download
                .as_ref()
                .filter(|download| download.model.id == model.id);
            let busy = self.busy.is_some() || form.download.is_some();
            let state = if download.is_some() {
                "Downloading"
            } else if on_disk {
                "Downloaded"
            } else {
                "Not downloaded"
            };
            let metadata = format!("{} · {}", model_size(model.size_bytes), state);
            area = area.child(stack().gap(px(theme::SPACE_2)).border_t_1().border_color(rgb(theme::active().rule)).pt(px(theme::SPACE_2))
                .child(actions().justify_between()
                    .child(stack().min_w_0().flex_1()
                        .child(actions().child(ui::section(model.id)).child(theme::META.style(div()).text_color(rgb(theme::active().secondary)).child(metadata))
                            .when(active, |labels| labels.child(theme::META.style(div()).text_color(rgb(theme::active().amber)).child("Selected"))))
                        .child(secondary(model.description)))
                    .child(if let Some(download) = download {
                        actions().child(ui::button(("cancel-model", index), ui::Variant::Default).label(if download.cancel.is_cancelled() { "Cancelling…" } else { "Cancel" }).disabled(download.cancel.is_cancelled())
                            .accessibility_label(format!("Cancel {} download", model.id))
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(download) = view.speech.as_ref().and_then(|form| form.download.as_ref()) { download.cancel.cancel(); }
                                cx.notify();
                            })))
                    } else if on_disk {
                        actions().child(ui::button(("use-model", index), ui::Variant::Default).label("Use this model").disabled(busy || active)
                            .accessibility_label(format!("Use {} for this server", model.id))
                            .on_click(cx.listener(move |view, _, _, cx| view.use_whisper(model.id, cx))))
                            .child(ui::button(("remove-model", index), ui::Variant::Danger).label("Remove").disabled(busy).accessibility_label(format!("Remove {}", model.id))
                                .on_click(cx.listener(move |view, _, window, cx| view.confirm(window, cx, format!("Remove {}?", model.id),
                                    "This removes the model from this device. Any server using it needs another model or a new download before it can transcribe.",
                                    "Remove model", move |view, cx| view.remove_model(model.id, cx)))))
                    } else {
                        actions().child(ui::button(("download-model", index), ui::Variant::Default).label("Download").disabled(busy).accessibility_label(format!("Download {}", model.id))
                            .on_click(cx.listener(move |view, _, _, cx| view.download_model(model, cx))))
                    }))
                .children(download.map(|download| {
                    let done = download.done.load(Ordering::Relaxed);
                    let percent = progress_percent(done, model.size_bytes);
                    stack().child(Progress::new("whisper-download-progress").value(percent).loading(done == 0 && !download.cancel.is_cancelled())
                        .accessibility_label(format!("{} download progress", model.id)).color(rgb(theme::active().amber)))
                        .child(theme::META.style(div().id("whisper-progress-status").role(Role::Status)).text_color(rgb(theme::active().secondary))
                            .child(format!("{} of {} · {percent:.0}%", model_size(done), model_size(model.size_bytes))))
                })));
        }
        area
    }

    fn refresh_models(&mut self, cx: &mut Context<Self>) {
        let dir = self.whisper_dir();
        let task = cx.background_spawn(async move { model_inventory(dir) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                if let Some(form) = &mut view.speech {
                    form.installed = Some(result);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn download_model(&mut self, model: &'static WhisperModel, cx: &mut Context<Self>) {
        let dir = self.whisper_dir();
        let form = self.speech.as_mut().unwrap();
        if form.download.is_some() || self.busy.is_some() {
            return;
        }
        let token = CancellationToken::new();
        let cancel = token.clone();
        let done = Arc::new(AtomicU64::new(0));
        let progress = done.clone();
        let task = self.data.spawn(async move {
            let result = download_whisper_model(&dir, model.id, &cancel, |bytes, _| {
                progress.store(bytes, Ordering::Relaxed)
            })
            .await;
            let cancelled = cancel.is_cancelled();
            let installed = tokio::task::spawn_blocking(move || model_inventory(dir))
                .await
                .unwrap_or_else(|_| Err("Could not check downloaded Whisper models.".into()));
            (result, cancelled, installed)
        });
        let executor = cx.background_executor().clone();
        let poll = cx.spawn(async move |view, cx| {
            loop {
                executor.timer(Duration::from_millis(125)).await;
                if view
                    .update(cx, |view, cx| {
                        if view.section == super::Section::Transcription {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        form.download = Some(Download {
            model,
            cancel: token,
            done,
            _poll: poll,
        });
        let section = self.section;
        self.error = None;
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                let form = view.speech.as_mut().unwrap();
                form.download = None;
                let feedback = match result {
                    Ok((result, cancelled, installed)) => {
                        form.installed = Some(installed);
                        match result {
                            Ok(()) => Ok(format!("{} downloaded.", model.id).into()),
                            Err(_) if cancelled => Ok("Download cancelled.".into()),
                            Err(error) => Err(error.to_string()),
                        }
                    }
                    Err(_) => Err("The Whisper download ended unexpectedly.".into()),
                };
                view.finish_feedback(section, feedback, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn use_whisper(&mut self, model: &'static str, cx: &mut Context<Self>) {
        self.save_guild(
            json!({"sttProvider": "whisper", "sttModel": model}),
            "Whisper model selected.",
            |_| {},
            cx,
        );
    }

    fn remove_model(&mut self, model: &'static str, cx: &mut Context<Self>) {
        let dir = self.whisper_dir();
        self.run(
            cx,
            async move {
                tokio::task::spawn_blocking(move || {
                    remove_whisper_model(&dir, model).map_err(|error| error.to_string())?;
                    Ok(model_inventory(dir))
                })
                .await
                .map_err(|_| "Could not remove the Whisper model.".to_owned())?
            },
            |view, inventory| {
                view.speech.as_mut().unwrap().installed = Some(inventory);
                Ok("Whisper model removed.".into())
            },
        );
    }
}

fn model_inventory(dir: PathBuf) -> Result<Vec<&'static WhisperModel>, String> {
    list_whisper_models(&dir)
        .map_err(|error| format!("Could not read downloaded Whisper models: {error}"))
}

fn selected_whisper(saved: &GuildConfig) -> &str {
    saved
        .stt_model
        .as_deref()
        .filter(|id| whisper_model(id).is_some())
        .unwrap_or(DEFAULT_WHISPER_MODEL)
}

pub(super) fn speech_patch(saved: &GuildConfig, cloud: bool, model: &str, language: &str) -> Value {
    let mut patch = Map::new();
    let mode = if cloud { "openai" } else { "whisper" };
    if saved.stt_provider.as_deref() != Some(mode) {
        patch.insert("sttProvider".into(), mode.into());
        patch.insert("sttModel".into(), model.into());
    } else if cloud && saved.stt_model.as_deref() != Some(model) {
        patch.insert("sttModel".into(), model.into());
    }
    if saved.language.as_deref() != Some(language) {
        patch.insert("language".into(), language.into());
    }
    Value::Object(patch)
}

fn model_size(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.;
    if mb >= 1024. {
        format!("{:.1} GB", mb / 1024.)
    } else {
        format!("{mb:.0} MB")
    }
}

pub(super) fn progress_percent(bytes: u64, total: u64) -> f32 {
    if total == 0 {
        0.
    } else {
        100. * bytes.min(total) as f32 / total as f32
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::TestAppContext;
    use store::config::{get_guild_config, set_guild_config};

    use super::*;
    use crate::screens::{
        settings::{Section, tests::open_settings},
        test_support::TempDir,
    };

    #[gpui::test]
    async fn using_a_whisper_model_does_not_save_an_unsaved_language(cx: &mut TestAppContext) {
        let dir = TempDir::new();
        let mut data = dir.app_data();
        data.guild_id = Some("guild".into());
        let store = data.store.clone();
        let saved = json!({"language": "en"});
        set_guild_config(&store, "guild", saved.as_object().unwrap()).unwrap();

        let model = whisper_model("tiny").unwrap();
        let models = dir.0.join("models/whisper");
        fs::create_dir_all(&models).unwrap();
        fs::File::create(models.join(model.file_name))
            .unwrap()
            .set_len(model.size_bytes)
            .unwrap();

        let (mut window, settings) = open_settings(cx, data);
        cx.condition(&settings, |view, _| view.config.is_some())
            .await;
        window.update(|window, cx| {
            settings.update(cx, |view, cx| {
                view.show(Section::Transcription, cx);
                let _ = view.transcription_view(window, cx);
                view.speech.as_mut().unwrap().language =
                    languages("de", ("auto", "Auto-detect"), window, cx);
                view.use_whisper(model.id, cx);
            });
        });
        cx.condition(&settings, |view, _| view.busy.is_none()).await;

        let saved = get_guild_config(&store, "guild").unwrap();
        assert_eq!(saved.stt_provider.as_deref(), Some("whisper"));
        assert_eq!(saved.stt_model.as_deref(), Some("tiny"));
        assert_eq!(saved.language.as_deref(), Some("en"));
    }
}
