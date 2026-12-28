use std::time::Duration;

use serenity::all::{
    AutocompleteChoice, CommandDataOptionValue, CommandInteraction, CreateAutocompleteResponse,
    CreateInteractionResponse, Http,
};
use store::{
    Store,
    config::{GuildConfig, get_guild_config},
};
use summarizers::{CatalogOptions, Env, Model, format_context, list_models, search_models};

const MAX_CHOICES: usize = 25;
const MAX_NAME: usize = 100;

pub(super) fn provider_for_option<'a>(
    option: &str,
    picked_provider: Option<&'a str>,
    picked_fallback: Option<&'a str>,
    cfg: Option<&'a GuildConfig>,
) -> Option<&'a str> {
    let nonempty = |value: Option<&'a str>| value.filter(|text| !text.is_empty());
    let primary = nonempty(cfg.and_then(|cfg| cfg.summarizer_provider.as_deref()));
    match option {
        "model" => nonempty(picked_provider).or(primary),
        "fallback_model" => nonempty(picked_fallback)
            .or_else(|| nonempty(cfg.and_then(|cfg| cfg.summarizer_fallback_provider.as_deref())))
            .or(primary)
            .filter(|provider| *provider != "none"),
        _ => None,
    }
}

fn utf16_prefix(text: &str, limit: usize) -> String {
    String::from_utf16_lossy(&text.encode_utf16().take(limit).collect::<Vec<_>>())
}

fn model_choice_name(model: &Model) -> String {
    let context = format_context(model.context.as_ref().and_then(|context| context.as_f64()));
    let suffix = if context.is_empty() {
        String::new()
    } else {
        format!(" · {context}")
    };
    let room = MAX_NAME - suffix.encode_utf16().count();
    let id = if model.id.encode_utf16().count() > room {
        format!("{}…", utf16_prefix(&model.id, room - 1))
    } else {
        model.id.clone()
    };
    format!("{id}{suffix}")
}

async fn model_choices(
    provider: Option<&str>,
    query: &str,
    env: &Env,
    refresh: bool,
) -> Vec<AutocompleteChoice> {
    let Some(provider) = provider else {
        return Vec::new();
    };
    let catalog = list_models(
        provider,
        env,
        CatalogOptions {
            timeout: Duration::from_secs(2),
            refresh,
        },
    )
    .await;
    search_models(&catalog.models, query, MAX_CHOICES)
        .into_iter()
        .map(|model| {
            AutocompleteChoice::new(model_choice_name(model), utf16_prefix(&model.id, MAX_NAME))
        })
        .collect()
}

async fn interaction_choices(
    store: &Store,
    interaction: &CommandInteraction,
    env: &Env,
    refresh: bool,
) -> anyhow::Result<Vec<AutocompleteChoice>> {
    let focused = interaction
        .data
        .options
        .iter()
        .find_map(|option| match &option.value {
            CommandDataOptionValue::Autocomplete { value, .. } => {
                Some((option.name.as_str(), value.as_str()))
            }
            _ => None,
        })
        .ok_or_else(|| anyhow::anyhow!("No focused autocomplete option."))?;
    let cfg = interaction
        .guild_id
        .map(|guild| get_guild_config(store, &guild.to_string()))
        .transpose()?;
    let picked = |name| {
        interaction
            .data
            .options
            .iter()
            .find(|option| option.name == name)
            .and_then(|option| option.value.as_str())
    };
    let provider = provider_for_option(
        focused.0,
        picked("provider"),
        picked("fallback_provider"),
        cfg.as_ref(),
    );
    Ok(model_choices(provider, focused.1, env, refresh).await)
}

pub(super) async fn handle_autocomplete(
    http: &Http,
    store: &Store,
    interaction: &CommandInteraction,
    env: &Env,
) {
    let result = async {
        let choices = interaction_choices(store, interaction, env, false).await?;
        respond(http, interaction, choices).await?;
        anyhow::Ok(())
    }
    .await;
    if let Err(error) = result {
        tracing::error!(%error, "autocomplete error");
        let _ = respond(http, interaction, Vec::new()).await;
    }
}

async fn respond(
    http: &Http,
    interaction: &CommandInteraction,
    choices: Vec<AutocompleteChoice>,
) -> serenity::Result<()> {
    interaction
        .create_response(
            http,
            CreateInteractionResponse::Autocomplete(
                CreateAutocompleteResponse::new().set_choices(choices),
            ),
        )
        .await
}

#[cfg(test)]
mod tests;
