use gpui::{Context, Div, Entity, Subscription, Task, Window, prelude::*, px, rgb};
use gpui_component::{
    Disableable,
    input::{InputState, Textarea, TextareaState},
    select::{Select, SelectEvent},
};
use serde_json::{Map, Value, json};
use setup::provider_label;
use store::config::GuildConfig;
use summarizers::{CURATED_MODELS, DEFAULT_MODELS, SUMMARY_PROMPT, SUPPORTED_PROVIDERS};
use web_api::ops;

use crate::{theme, ui};

use super::{Settings, forms::*};

pub(super) struct NotesForm {
    provider: ChoiceState,
    model: Entity<InputState>,
    catalog: ChoiceState,
    fallback: ChoiceState,
    fallback_model: Entity<InputState>,
    language: ChoiceState,
    catalog_note: Option<&'static str>,
    catalog_request: Option<Task<()>>,
    _subscriptions: [Subscription; 3],
}

impl NotesForm {
    fn new(saved: &GuildConfig, window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let active = saved.summarizer_provider.as_deref().unwrap_or("gemini");
        let items = || {
            SUPPORTED_PROVIDERS
                .iter()
                .map(|&provider| Choice::new(provider, provider_label(provider)))
        };
        let provider = choices(items().collect(), Some(active), false, window, cx);
        let model = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(
                    saved
                        .summarizer_model
                        .as_deref()
                        .unwrap_or_default()
                        .to_owned(),
                )
                .placeholder("Provider default")
        });
        let catalog = choices(known_models(active), None, true, window, cx);
        let fallback = choices(
            std::iter::once(Choice::new("none", "None"))
                .chain(items())
                .collect(),
            Some(
                saved
                    .summarizer_fallback_provider
                    .as_deref()
                    .unwrap_or("none"),
            ),
            false,
            window,
            cx,
        );
        let fallback_model = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(
                    saved
                        .summarizer_fallback_model
                        .as_deref()
                        .unwrap_or_default()
                        .to_owned(),
                )
                .placeholder("Provider default")
        });
        let language = languages(
            saved.summary_language.as_deref().unwrap_or("en"),
            ("match", "Match spoken language"),
            window,
            cx,
        );
        let on_provider = cx.subscribe_in(
            &provider,
            window,
            |view, _, event: &SelectEvent<Choices>, window, cx| {
                if let SelectEvent::Confirm(Some(provider)) = event {
                    let form = view.notes.as_mut().expect("notes form is mounted");
                    form.model.update(cx, |state, cx| {
                        state.set_value(default_model(provider), window, cx)
                    });
                    form.replace_catalog(known_models(provider), window, cx);
                    view.fetch_catalog(false, window, cx);
                }
            },
        );
        let on_catalog = cx.subscribe_in(
            &catalog,
            window,
            |view, _, event: &SelectEvent<Choices>, window, cx| {
                if let SelectEvent::Confirm(Some(model)) = event {
                    let form = view.notes.as_ref().expect("notes form is mounted");
                    form.model
                        .update(cx, |state, cx| state.set_value(model.clone(), window, cx));
                    form.catalog
                        .update(cx, |state, cx| state.set_selected_index(None, window, cx));
                }
            },
        );
        let on_fallback = cx.subscribe_in(
            &fallback,
            window,
            |view, _, event: &SelectEvent<Choices>, window, cx| {
                if let SelectEvent::Confirm(Some(provider)) = event {
                    let form = view.notes.as_ref().expect("notes form is mounted");
                    form.fallback_model.update(cx, |state, cx| {
                        state.set_value(default_model(provider), window, cx)
                    });
                    cx.notify();
                }
            },
        );
        Self {
            provider,
            model,
            catalog,
            fallback,
            fallback_model,
            language,
            catalog_note: None,
            catalog_request: None,
            _subscriptions: [on_provider, on_catalog, on_fallback],
        }
    }

    fn replace_catalog(
        &mut self,
        items: Vec<Choice>,
        window: &mut Window,
        cx: &mut Context<Settings>,
    ) {
        self.catalog.update(cx, |state, cx| {
            state.set_items(Choices::new(items), window, cx);
            state.set_selected_index(None, window, cx);
        });
    }
}

impl Settings {
    pub(super) fn notes_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        if self.notes.is_none() {
            self.notes = Some(NotesForm::new(self.saved_config(), window, cx));
        }
        if self.note_prompt.is_none() {
            let prompt = self
                .saved_config()
                .summary_prompt
                .as_deref()
                .unwrap_or(SUMMARY_PROMPT)
                .to_owned();
            self.note_prompt =
                Some(cx.new(|cx| TextareaState::new(window, cx).default_value(prompt)));
        }
        let form = self.notes.as_ref().unwrap();
        let provider = selected(&form.provider, cx);
        let fallback = selected(&form.fallback, cx);
        let has_fallback = !matches!(fallback, "" | "none");
        let unconfigured = [provider, fallback]
            .into_iter()
            .filter(|provider| {
                !matches!(*provider, "" | "none") && !self.provider_configured(provider)
            })
            .map(provider_label)
            .collect::<Vec<_>>();
        let busy = self.busy.is_some();
        let loading = form.catalog_request.is_some();
        stack()
            .gap(px(theme::SPACE_6))
            .child(
                group()
                    .child(ui::section("Notes provider"))
                    .child(choice_field(
                        "notes-provider",
                        "Provider",
                        "",
                        &form.provider,
                        busy,
                    ))
                    .child(choice_field(
                        "notes-language",
                        "Summary language",
                        "",
                        &form.language,
                        busy,
                    ))
                    .child(field(
                        "Model",
                        "Enter a model name or pick one from the catalog.",
                        input("notes-model", "Model", &form.model, busy),
                    ))
                    .child(field(
                        "Model catalog",
                        "Browse available models for this provider.",
                        stack()
                            .child(
                                Select::new(&form.catalog)
                                    .id("notes-model-catalog")
                                    .accessibility_label("Model catalog")
                                    .placeholder("Browse models")
                                    .disabled(busy)
                                    .bg(rgb(theme::active().rail)),
                            )
                            .child(
                                ui::button("notes-refresh-models", ui::Variant::Quiet)
                                    .label("Refresh catalog")
                                    .self_end()
                                    .disabled(busy || loading)
                                    .loading(loading)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.fetch_catalog(true, window, cx)
                                    })),
                            ),
                    ))
                    .children(form.catalog_note.map(ui::meta))
                    .child(choice_field(
                        "notes-fallback",
                        "Fallback provider",
                        "Used when the primary provider cannot generate notes.",
                        &form.fallback,
                        busy,
                    ))
                    .when(has_fallback, |panel| {
                        panel.child(field(
                            "Fallback model",
                            "",
                            input(
                                "notes-fallback-model",
                                "Fallback model",
                                &form.fallback_model,
                                busy,
                            ),
                        ))
                    })
                    .when(!unconfigured.is_empty(), |panel| {
                        panel.child(
                            actions()
                                .child(ui::callout(
                                    "notes-provider-warning",
                                    format!("Not configured: {}.", unconfigured.join(", ")),
                                    ui::Severity::Warning,
                                ))
                                .child(self.keys_link(cx)),
                        )
                    })
                    .child(
                        save_actions().child(
                            ui::button("save-notes", ui::Variant::Primary)
                                .label("Save notes settings")
                                .disabled(busy)
                                .on_click(cx.listener(|view, _, _, cx| view.save_notes(cx))),
                        ),
                    ),
            )
            .child(
                group()
                    .child(
                        stack()
                            .child(ui::section("Summary prompt"))
                            .child(secondary(
                                "Instructions sent to the notes provider after each meeting.",
                            )),
                    )
                    .child(
                        Textarea::new(self.note_prompt.as_ref().unwrap())
                            .accessibility_id("notes-summary-prompt")
                            .aria_label("Summary prompt")
                            .h(px(156.))
                            .disabled(busy)
                            .bg(rgb(theme::active().rail)),
                    )
                    .child(
                        save_actions()
                            .child(
                                ui::button("save-summary-prompt", ui::Variant::Primary)
                                    .label("Save prompt")
                                    .disabled(busy)
                                    .on_click(
                                        cx.listener(|view, _, _, cx| view.save_prompt(false, cx)),
                                    ),
                            )
                            .child(
                                ui::button("discard-summary-prompt", ui::Variant::Quiet)
                                    .label("Discard changes")
                                    .disabled(busy)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.discard_prompt(window, cx)
                                    })),
                            )
                            .when(self.saved_config().summary_prompt.is_some(), |row| {
                                row.child(
                                    ui::button("reset-summary-prompt", ui::Variant::Danger)
                                        .label("Restore default")
                                        .disabled(busy)
                                        .on_click(
                                            cx.listener(|view, _, _, cx| {
                                                view.save_prompt(true, cx)
                                            }),
                                        ),
                                )
                            }),
                    ),
            )
    }

    fn fetch_catalog(&mut self, refresh: bool, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.data.state.clone();
        let form = self.notes.as_mut().unwrap();
        let provider = selected(&form.provider, cx).to_owned();
        let task = self
            .data
            .spawn(async move { ops::model_catalog(&state, &provider, refresh).await });
        form.catalog_note = None;
        form.catalog_request = Some(cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |view, window, cx| {
                let Some(form) = &mut view.notes else { return };
                form.catalog_request = None;
                match result {
                    Ok(Ok(catalog)) => {
                        let choices = catalog
                            .models
                            .into_iter()
                            .map(|model| Choice::new(model.id, model.label))
                            .collect();
                        form.replace_catalog(choices, window, cx);
                        form.catalog_note = catalog
                            .error
                            .map(|_| "Live catalog unavailable. Showing known models.");
                    }
                    _ => {
                        form.catalog_note =
                            Some("Could not refresh the catalog. You can still enter a model name.")
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn save_notes(&mut self, cx: &mut Context<Self>) {
        let form = self.notes.as_ref().unwrap();
        let values = NotesValues {
            provider: selected(&form.provider, cx),
            model: &form.model.read(cx).value(),
            fallback: selected(&form.fallback, cx),
            fallback_model: &form.fallback_model.read(cx).value(),
            language: selected(&form.language, cx),
        };
        match values.patch(self.saved_config()) {
            Ok(patch) if patch.as_object().is_some_and(Map::is_empty) => {
                self.report(Ok("No notes settings changed.".into()), cx)
            }
            Ok(patch) => {
                self.save_guild(patch, "Notes settings saved.", |view| view.notes = None, cx)
            }
            Err(error) => self.report(Err(error.into()), cx),
        }
    }

    fn save_prompt(&mut self, restore: bool, cx: &mut Context<Self>) {
        let value = if restore {
            Value::Null
        } else {
            self.note_prompt
                .as_ref()
                .unwrap()
                .read(cx)
                .value()
                .to_string()
                .into()
        };
        let message = if restore {
            "Default summary prompt restored."
        } else {
            "Summary prompt saved."
        };
        self.save_guild(
            json!({"summaryPrompt": value}),
            message,
            |view| {
                view.note_prompt = None;
            },
            cx,
        );
    }

    fn discard_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self
            .saved_config()
            .summary_prompt
            .as_deref()
            .unwrap_or(SUMMARY_PROMPT)
            .to_owned();
        self.note_prompt
            .as_ref()
            .unwrap()
            .update(cx, |state, cx| state.set_value(value, window, cx));
        self.report(Ok("Prompt changes discarded.".into()), cx);
    }
}

fn known_models(provider: &str) -> Vec<Choice> {
    CURATED_MODELS
        .iter()
        .find(|(name, _)| *name == provider)
        .into_iter()
        .flat_map(|(_, models)| models.iter().map(|&model| Choice::new(model, model)))
        .collect()
}

pub(super) fn default_model(provider: &str) -> &'static str {
    DEFAULT_MODELS
        .iter()
        .find_map(|&(name, model)| (provider == name).then_some(model))
        .unwrap_or_default()
}

pub(super) struct NotesValues<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub fallback: &'a str,
    pub fallback_model: &'a str,
    pub language: &'a str,
}

impl NotesValues<'_> {
    pub(super) fn patch(&self, saved: &GuildConfig) -> Result<Value, &'static str> {
        let mut patch = Map::new();
        let provider_changed = saved.summarizer_provider.as_deref() != Some(self.provider);
        let model = self.model.trim();
        if provider_changed {
            patch.insert("provider".into(), self.provider.into());
        }
        let model = if model.is_empty() {
            default_model(self.provider)
        } else {
            model
        };
        if !model.is_empty() && saved.summarizer_model.as_deref() != Some(model) {
            patch.insert("model".into(), model.into());
        }
        let previous = saved.summarizer_fallback_provider.as_deref();
        let mut fallback = (!matches!(self.fallback, "" | "none")).then_some(self.fallback);
        if fallback == Some(self.provider) {
            if provider_changed && fallback == previous {
                fallback = None;
            } else {
                return Err("Choose a fallback provider different from the primary provider.");
            }
        }
        if fallback != previous {
            patch.insert("fallbackProvider".into(), fallback.into());
        }
        if let Some(provider) = fallback {
            let model = self.fallback_model.trim();
            let model = if model.is_empty() {
                default_model(provider)
            } else {
                model
            };
            if !model.is_empty() && saved.summarizer_fallback_model.as_deref() != Some(model) {
                patch.insert("fallbackModel".into(), model.into());
            }
        }
        if saved.summary_language.as_deref() != Some(self.language) {
            patch.insert("summary_language".into(), self.language.into());
        }
        Ok(Value::Object(patch))
    }
}
