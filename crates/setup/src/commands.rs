//! Validation for custom slash commands, shared by the dashboard and the bot.

use std::net::IpAddr;

use store::commands::{CommandKind, CommandSpec};
use url::{Host, Url};

use crate::{COMMAND_CATALOG, javascript::js_trim};

/// Discord allows 100 chat commands per server; this leaves room for the built-in ones.
pub const MAX_CUSTOM_COMMANDS: usize = 50;

/// Trims `spec`, drops the field its kind does not use, and checks Discord's limits.
pub fn validate_custom_command(spec: &mut CommandSpec) -> Result<(), &'static str> {
    spec.name = js_trim(&spec.name).to_lowercase();
    spec.description = js_trim(&spec.description).to_owned();
    let optional = |value: &Option<String>| {
        value
            .as_deref()
            .map(js_trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    spec.prompt = optional(&spec.prompt);
    spec.webhook_url = optional(&spec.webhook_url);
    spec.input_description = optional(&spec.input_description);

    let name_ok = (1..=32).contains(&spec.name.len())
        && spec.name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        });
    if !name_ok {
        return Err("Use 1 to 32 lowercase letters, digits, hyphens, or underscores for the name.");
    }
    if COMMAND_CATALOG
        .iter()
        .any(|command| command.name == spec.name)
    {
        return Err("This name belongs to a built-in Parley command.");
    }
    if !(1..=100).contains(&spec.description.chars().count()) {
        return Err("Enter a description of 1 to 100 characters.");
    }
    if spec
        .input_description
        .as_ref()
        .is_some_and(|label| label.chars().count() > 100)
    {
        return Err("Keep the input description to 100 characters.");
    }
    match spec.kind {
        CommandKind::Prompt => {
            spec.webhook_url = None;
            match &spec.prompt {
                None => return Err("Enter the prompt the AI should follow."),
                Some(prompt) if prompt.chars().count() > 4000 => {
                    return Err("Keep the prompt to 4000 characters.");
                }
                Some(_) => {}
            }
        }
        CommandKind::Webhook => {
            spec.prompt = None;
            let url = spec
                .webhook_url
                .as_deref()
                .ok_or("Enter the webhook URL.")?;
            webhook_url_ok(url)?;
        }
    }
    Ok(())
}

/// HTTPS anywhere, or plain HTTP to this machine for a local agent.
fn webhook_url_ok(value: &str) -> Result<(), &'static str> {
    const INVALID: &str = "Enter a valid webhook URL.";
    if value.len() > 2000 {
        return Err(INVALID);
    }
    let url = Url::parse(value).map_err(|_| INVALID)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Put webhook credentials in the signing secret, not the URL.");
    }
    let loopback = match url.host() {
        Some(Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(address)) => IpAddr::V4(address).is_loopback(),
        Some(Host::Ipv6(address)) => IpAddr::V6(address).is_loopback(),
        None => return Err(INVALID),
    };
    match url.scheme() {
        "https" => Ok(()),
        "http" if loopback => Ok(()),
        _ => Err("Use an https:// URL. Plain http:// works only for localhost."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::commands::CommandContext;

    fn spec(kind: CommandKind) -> CommandSpec {
        CommandSpec {
            name: " Standup-Digest ".into(),
            description: " Summarize the standup ".into(),
            kind,
            prompt: Some(" List blockers. ".into()),
            webhook_url: Some("https://agent.example.com/parley".into()),
            context: CommandContext::Meeting,
            input_description: Some("  ".into()),
            admin_only: false,
            private_reply: false,
        }
    }

    #[test]
    fn normalizes_and_keeps_only_the_field_the_kind_uses() {
        let mut prompt = spec(CommandKind::Prompt);
        validate_custom_command(&mut prompt).unwrap();
        assert_eq!(prompt.name, "standup-digest");
        assert_eq!(prompt.description, "Summarize the standup");
        assert_eq!(prompt.prompt.as_deref(), Some("List blockers."));
        assert_eq!(prompt.webhook_url, None);
        assert_eq!(prompt.input_description, None);

        let mut webhook = spec(CommandKind::Webhook);
        validate_custom_command(&mut webhook).unwrap();
        assert_eq!(webhook.prompt, None);
    }

    #[test]
    fn rejects_bad_names_and_unsafe_webhook_urls() {
        for name in ["join", "has space", "", "ümlaut", &"a".repeat(33)] {
            let mut command = spec(CommandKind::Prompt);
            command.name = name.into();
            assert!(validate_custom_command(&mut command).is_err(), "{name}");
        }
        for url in [
            "http://agent.example.com/hook",
            "ftp://agent.example.com",
            "https://user:pass@agent.example.com",
            "not a url",
        ] {
            let mut command = spec(CommandKind::Webhook);
            command.webhook_url = Some(url.into());
            assert!(validate_custom_command(&mut command).is_err(), "{url}");
        }
        for url in [
            "http://127.0.0.1:8787/hook",
            "http://localhost/hook",
            "http://[::1]/hook",
        ] {
            let mut command = spec(CommandKind::Webhook);
            command.webhook_url = Some(url.into());
            assert!(validate_custom_command(&mut command).is_ok(), "{url}");
        }
    }
}
