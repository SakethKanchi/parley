use crate::{Error, Result, js_trim};
use serde::Serialize;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs,
    io::{ErrorKind, Write},
    net::{Ipv4Addr, Ipv6Addr},
    path::Path,
};
use url::{Host, Url};

pub const PROVIDER_SECRETS: [(&str, &str); 4] = [
    ("gemini", "GEMINI_API_KEY"),
    ("openai", "OPENAI_API_KEY"),
    ("opencode", "OPENCODE_API_KEY"),
    ("openrouter", "OPENROUTER_API_KEY"),
];
pub const CONNECTION_SETTINGS: [(&str, &str); 3] = [
    ("discordToken", "DISCORD_TOKEN"),
    ("discordClientId", "DISCORD_CLIENT_ID"),
    ("sttUrl", "STT_URL"),
];
const DEFAULT_STT_URL: &str = "http://127.0.0.1:8000";

pub struct Settings {
    provider_keys: [String; 4],
    discord_token: String,
    /// Signs requests to custom webhook commands; never sent to the browser.
    command_webhook_secret: String,
    pub discord_client_id: String,
    pub stt_url: String,
}

impl Settings {
    pub fn new(
        gemini: String,
        openai: String,
        opencode: String,
        openrouter: String,
        discord_token: String,
        discord_client_id: String,
        stt_url: String,
    ) -> Self {
        Self {
            provider_keys: [gemini, openai, opencode, openrouter],
            discord_token,
            command_webhook_secret: String::new(),
            discord_client_id,
            stt_url,
        }
    }

    pub fn discord_token(&self) -> &str {
        &self.discord_token
    }

    /// Loads the secret read from the environment at boot.
    pub fn load_command_webhook_secret(&mut self, secret: String) {
        self.command_webhook_secret = secret;
    }

    pub fn command_webhook_secret(&self) -> &str {
        &self.command_webhook_secret
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::new(
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            DEFAULT_STT_URL.into(),
        )
    }
}

#[derive(Debug, Serialize)]
pub struct SecretStatus {
    pub gemini: bool,
    pub openai: bool,
    pub opencode: bool,
    pub openrouter: bool,
}

#[derive(Debug, Serialize)]
pub struct Presence {
    pub set: bool,
}

#[derive(Debug, Serialize)]
pub struct SettingStatus {
    pub set: bool,
    pub value: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionStatus {
    pub discord_token: Presence,
    pub discord_client_id: SettingStatus,
    pub stt_url: SettingStatus,
}

pub fn is_secret_provider(provider: &str) -> bool {
    PROVIDER_SECRETS.iter().any(|(name, _)| *name == provider)
}

pub fn secret_status(env: &Settings) -> SecretStatus {
    let [gemini, openai, opencode, openrouter] =
        env.provider_keys.each_ref().map(|key| !key.is_empty());
    SecretStatus {
        gemini,
        openai,
        opencode,
        openrouter,
    }
}

pub fn connection_status(env: &Settings) -> ConnectionStatus {
    let status = |value: &str| SettingStatus {
        set: !value.is_empty(),
        value: value.to_owned(),
    };
    ConnectionStatus {
        discord_token: Presence {
            set: !env.discord_token().is_empty(),
        },
        discord_client_id: status(&env.discord_client_id),
        stt_url: status(&env.stt_url),
    }
}

pub fn upsert_env_line(text: &str, key: &str, value: &str) -> String {
    let prefix = format!("{key}=");
    let mut start = 0;
    for line in text.split_inclusive(['\n', '\r', '\u{2028}', '\u{2029}']) {
        let content = line
            .strip_suffix(['\n', '\r', '\u{2028}', '\u{2029}'])
            .unwrap_or(line);
        if content.starts_with(&prefix) {
            let mut out = String::from(&text[..start]);
            out.push_str(&prefix);
            out.push_str(value);
            out.push_str(&text[start + content.len()..]);
            return out;
        }
        start += line.len();
    }
    let sep = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{text}{sep}{prefix}{value}\n")
}

fn assert_env_safe(value: &str) -> Result<()> {
    if value
        .chars()
        .any(|ch| ch < '\u{20}' || matches!(ch, '\u{2028}' | '\u{2029}'))
    {
        return Err(Error::Invalid("Value contains illegal control characters."));
    }
    Ok(())
}

fn persist_env(path: &Path, values: &[(&str, &str)]) -> Result<()> {
    let path = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(err) if err.kind() == ErrorKind::NotFound => path.to_owned(),
        Err(err) => return Err(err.into()),
    };
    let mut text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err.into()),
    };
    for &(key, value) in values {
        text = upsert_env_line(&text, key, value);
    }
    let temp = path.with_file_name(format!(".env-{:032x}.tmp", rand::random::<u128>()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temp)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = written {
        let _ = fs::remove_file(&temp);
        return Err(err.into());
    }
    if fs::rename(&temp, &path).is_err() {
        fs::remove_file(&temp)?;
        // A single-file bind mount cannot be replaced by rename.
        options
            .create_new(false)
            .create(true)
            .truncate(true)
            .open(path)?
            .write_all(text.as_bytes())?;
    }
    Ok(())
}

pub const COMMAND_WEBHOOK_SECRET: &str = "COMMAND_WEBHOOK_SECRET";

/// Saves the secret that signs webhook command requests. An empty value removes it.
pub fn set_command_webhook_secret(env: &mut Settings, env_path: &Path, value: &str) -> Result<()> {
    let value = js_trim(value);
    assert_env_safe(value)?;
    if !value.is_empty() && value.chars().count() < 16 {
        return Err(Error::Invalid(
            "Use a signing secret of at least 16 characters.",
        ));
    }
    persist_env(env_path, &[(COMMAND_WEBHOOK_SECRET, value)])?;
    env.command_webhook_secret = value.to_owned();
    Ok(())
}

/// Saves how often the dashboard checks for a new release. The caller validates `frequency`.
pub fn set_update_check(env_path: &Path, frequency: &str) -> Result<()> {
    persist_env(env_path, &[("UPDATE_CHECK", frequency)])
}

pub fn set_provider_key(
    env: &mut Settings,
    env_path: &Path,
    provider: &str,
    value: &str,
) -> Result<SecretStatus> {
    let Some(index) = PROVIDER_SECRETS
        .iter()
        .position(|(name, _)| *name == provider)
    else {
        return Err(Error::Invalid("Provider has no editable API key."));
    };
    let value = js_trim(value);
    assert_env_safe(value)?;
    persist_env(env_path, &[(PROVIDER_SECRETS[index].1, value)])?;
    env.provider_keys[index] = value.to_owned();
    Ok(secret_status(env))
}

pub fn set_connection(
    env: &mut Settings,
    env_path: &Path,
    patch: &[(&str, Option<&str>)],
) -> Result<ConnectionStatus> {
    let mut values = Vec::new();
    for &(key, value) in patch {
        let Some(&(_, var)) = CONNECTION_SETTINGS.iter().find(|(name, _)| *name == key) else {
            continue;
        };
        let value = js_trim(value.unwrap_or_default());
        assert_env_safe(value)?;
        if var == "STT_URL" {
            assert_stt_url_safe(
                value,
                std::env::var("ALLOW_REMOTE_STT").as_deref() == Ok("1"),
            )?;
        }
        values.push((var, value));
    }
    if !values.is_empty() {
        persist_env(env_path, &values)?;
    }
    for (var, value) in values {
        match var {
            "DISCORD_TOKEN" => env.discord_token = value.to_owned(),
            "DISCORD_CLIENT_ID" => env.discord_client_id = value.to_owned(),
            "STT_URL" => {
                env.stt_url = if value.is_empty() {
                    DEFAULT_STT_URL
                } else {
                    value
                }
                .to_owned();
            }
            _ => unreachable!(),
        }
    }
    Ok(connection_status(env))
}

fn assert_stt_url_safe(value: &str, allow_remote_stt: bool) -> Result<()> {
    if value.is_empty() {
        return Ok(());
    }
    let url = Url::parse(value).map_err(|_| Error::Invalid("STT URL is not a valid URL."))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::Invalid("STT URL must use http or https."));
    }
    let blocked = match url.host() {
        Some(Host::Ipv4(address)) => blocked_stt_ipv4(address),
        Some(Host::Ipv6(address)) => {
            address.is_unspecified()
                || address.is_unicast_link_local()
                || address == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x254)
                || address.to_ipv4_mapped().is_some_and(blocked_stt_ipv4)
        }
        Some(Host::Domain(host)) => host == "metadata.google.internal",
        None => return Err(Error::Invalid("STT URL is not a valid URL.")),
    };
    if blocked && !allow_remote_stt {
        return Err(Error::Invalid(
            "STT URL points at a blocked address. Set ALLOW_REMOTE_STT=1 to override.",
        ));
    }
    Ok(())
}

fn blocked_stt_ipv4(address: Ipv4Addr) -> bool {
    address.is_link_local()
        || address == Ipv4Addr::new(100, 100, 100, 200)
        || address.is_unspecified()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_an_internationalized_stt_domain() {
        assert_stt_url_safe("https://münchen.example.invalid/stt", false).unwrap();
    }

    #[test]
    fn rejects_stt_link_local_and_metadata_addresses() {
        for url in [
            "http://[fe80::1]",
            "http://[febf::1]:8000/stt",
            "http://[FD00:EC2::254]",
            "http://100.100.100.200",
            "http://[::ffff:100.100.100.200]",
        ] {
            let error = assert_stt_url_safe(url, false).unwrap_err();
            assert!(error.to_string().contains("blocked address"), "{url}");
        }
        assert_stt_url_safe("http://192.168.1.2:8000/", false).unwrap();
    }
}
