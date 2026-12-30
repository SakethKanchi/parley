use crate::{Error, Result, is_js_whitespace, js_trim};
use serde::Serialize;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    borrow::Cow,
    fs,
    io::{ErrorKind, Write},
    net::{Ipv4Addr, Ipv6Addr},
    path::Path,
    sync::Arc,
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
pub const COMMAND_WEBHOOK_SECRET: &str = "COMMAND_WEBHOOK_SECRET";

pub fn secret_keys() -> impl Iterator<Item = &'static str> {
    ["DISCORD_TOKEN", COMMAND_WEBHOOK_SECRET]
        .into_iter()
        .chain(PROVIDER_SECRETS.map(|(_, key)| key))
}

pub trait SecretWriter: Send + Sync {
    /// Saves a secret, or removes it if `value` is empty. Errors must not include the value.
    fn write(&self, key: &str, value: &str) -> Result<()>;
}

pub struct Settings {
    secret_writer: Option<Arc<dyn SecretWriter>>,
    provider_keys: [String; 4],
    discord_token: String,
    /// Signs requests to custom webhook commands; never sent to the browser.
    command_webhook_secret: String,
    pub discord_client_id: String,
    pub stt_url: String,
    pub allow_remote_stt: bool,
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
            secret_writer: None,
            provider_keys: [gemini, openai, opencode, openrouter],
            discord_token,
            command_webhook_secret: String::new(),
            discord_client_id,
            stt_url,
            allow_remote_stt: false,
        }
    }

    pub fn set_secret_writer(&mut self, writer: Arc<dyn SecretWriter>) {
        self.secret_writer = Some(writer);
    }

    fn persist(&self, path: &Path, values: &[(&str, &str)]) -> Result<()> {
        let Some(writer) = &self.secret_writer else {
            return persist_env(path, values.iter().copied(), &[]);
        };
        let is_secret = |key| secret_keys().any(|secret| secret == key);
        // A failed keychain write must not change dotenv or the running settings.
        let mut written = Vec::new();
        let mut result = Ok(());
        for &(key, value) in values.iter().filter(|(key, _)| is_secret(*key)) {
            result = writer.write(key, value);
            if result.is_err() {
                break;
            }
            written.push(key);
        }
        if result.is_ok() {
            result = persist_env(
                path,
                values.iter().copied().filter(|(key, _)| !is_secret(*key)),
                &written,
            );
        }
        if let Err(mut save) = result {
            for key in written {
                if let Err(rollback) = writer.write(key, self.secret(key)) {
                    save = Error::SecretRollback {
                        save: Box::new(save),
                        rollback: Box::new(rollback),
                    };
                }
            }
            return Err(save);
        }
        Ok(())
    }

    fn secret(&self, key: &str) -> &str {
        match key {
            "DISCORD_TOKEN" => &self.discord_token,
            COMMAND_WEBHOOK_SECRET => &self.command_webhook_secret,
            _ => PROVIDER_SECRETS
                .iter()
                .position(|(_, name)| *name == key)
                .map_or("", |index| &self.provider_keys[index]),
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

// The app, the Node release (dotenv) and `docker compose` env_file must all read the same value.
fn env_value(value: &str) -> Result<Cow<'_, str>> {
    // dotenv cuts unquoted values at `#`, trims them and reads a leading quote as quoting.
    let dotenv_reads_bare =
        !value.contains('#') && !value.starts_with(['\'', '"', '`']) && js_trim(value) == value;
    // Compose also expands `$` outside single quotes.
    if dotenv_reads_bare && !value.contains('$') {
        return Ok(value.into());
    }
    // A backslash before the closing quote would escape it.
    if !value.contains('\'') && !value.ends_with('\\') {
        return Ok(format!("'{value}'").into());
    }
    // shortcut: Compose expands this `$`, and no quoting suits every reader; escape it if Compose users report it.
    if dotenv_reads_bare {
        return Ok(value.into());
    }
    if !value.contains(['"', '$', '\\']) {
        return Ok(format!("\"{value}\"").into());
    }
    Err(Error::Invalid(
        "This value cannot be saved to .env. Avoid combining quotes, #, $, backslashes and outer spaces.",
    ))
}

fn env_line_len(text: &str) -> usize {
    text.find(['\n', '\r', '\u{2028}', '\u{2029}'])
        .map_or(text.len(), |end| {
            let separator = &text[end..];
            end + if separator.starts_with("\r\n") {
                2
            } else {
                separator.chars().next().unwrap().len_utf8()
            }
        })
}

fn env_entry(text: &str) -> (usize, &str) {
    let len = env_line_len(text);
    let line = text[..len].trim_start_matches(is_js_whitespace);
    let line = match line.split_once(is_js_whitespace) {
        Some(("export", rest)) => rest.trim_start_matches(is_js_whitespace),
        _ => line,
    };
    let Some(split) = line.find(['=', ':']) else {
        return (len, "");
    };
    let key = js_trim(&line[..split]);
    if key.is_empty()
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    {
        return (len, "");
    }
    let value = &text[len - line.len() + split + 1..];
    if line.as_bytes()[split] == b':' && !value.starts_with(is_js_whitespace) {
        return (len, "");
    }
    let value = value.trim_start_matches(is_js_whitespace);
    // Skip whole quoted values so an assignment-shaped line inside one is kept with its owner.
    if let Some(quote @ ('\'' | '"' | '`')) = value.chars().next()
        && let Some((close, _)) = value[1..]
            .match_indices(quote)
            .find(|&(i, _)| value.as_bytes()[i] != b'\\')
    {
        let tail = &value[close + 2..];
        let last_line = env_line_len(tail);
        let suffix = js_trim(&tail[..last_line]);
        if suffix.is_empty() || suffix.starts_with('#') {
            return (text.len() - tail.len() + last_line, key);
        }
    }
    (len, key)
}

fn remove_env_keys(text: &str, keys: &[&str]) -> Option<String> {
    let mut out = None::<String>;
    let mut kept = 0;
    let mut start = 0;
    while start < text.len() {
        let (len, key) = env_entry(&text[start..]);
        if keys.contains(&key) {
            out.get_or_insert_with(String::new)
                .push_str(&text[kept..start]);
            kept = start + len;
        }
        start += len;
    }
    out.map(|mut out| {
        out.push_str(&text[kept..]);
        out
    })
}

fn persist_env<'a>(
    path: &Path,
    values: impl Iterator<Item = (&'a str, &'a str)>,
    remove: &[&str],
) -> Result<()> {
    let mut values = values.peekable();
    if values.peek().is_none() && remove.is_empty() {
        return Ok(());
    }
    if path.as_os_str().is_empty() {
        return Err(Error::Invalid("Settings file path is empty."));
    }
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
    if !remove.is_empty() {
        if let Some(remaining) = remove_env_keys(&text, remove) {
            text = remaining;
        } else if values.peek().is_none() {
            return Ok(());
        }
    }
    for (key, value) in values {
        text = upsert_env_line(&text, key, &env_value(value)?);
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

/// Saves the secret that signs webhook command requests. An empty value removes it.
pub fn set_command_webhook_secret(env: &mut Settings, env_path: &Path, value: &str) -> Result<()> {
    let value = js_trim(value);
    assert_env_safe(value)?;
    if !value.is_empty() && value.chars().count() < 16 {
        return Err(Error::Invalid(
            "Use a signing secret of at least 16 characters.",
        ));
    }
    env.persist(env_path, &[(COMMAND_WEBHOOK_SECRET, value)])?;
    env.command_webhook_secret = value.to_owned();
    Ok(())
}

/// Persists an Ollama endpoint override. An empty value restores the default endpoint.
pub fn set_ollama_url(env_path: &Path, value: &str) -> Result<()> {
    assert_env_safe(value)?;
    if !value.is_empty() {
        let url = Url::parse(value).map_err(|_| Error::Invalid("Enter a valid Ollama URL."))?;
        if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
            return Err(Error::Invalid("Ollama URL must use http or https."));
        }
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Invalid(
                "Ollama URL cannot include credentials, a query, or a fragment.",
            ));
        }
    }
    persist_env(env_path, [("OLLAMA_URL", value)].into_iter(), &[])
}

/// Saves how often the dashboard checks for a new release. The caller validates `frequency`.
pub fn set_update_check(env_path: &Path, frequency: &str) -> Result<()> {
    persist_env(env_path, [("UPDATE_CHECK", frequency)].into_iter(), &[])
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
    env.persist(env_path, &[(PROVIDER_SECRETS[index].1, value)])?;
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
            assert_stt_url_safe(value, env.allow_remote_stt)?;
        }
        values.push((var, value));
    }
    env.persist(env_path, &values)?;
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
