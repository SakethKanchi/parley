use crate::{Error, Result, js_trim};
use serde::Serialize;
use std::{fs, io::ErrorKind, net::Ipv6Addr, path::Path};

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
            discord_client_id,
            stt_url,
        }
    }

    pub fn discord_token(&self) -> &str {
        &self.discord_token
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
    if value.bytes().any(|byte| byte < 0x20) {
        return Err(Error::Invalid("Value contains illegal control characters."));
    }
    Ok(())
}

fn persist_env(key: &str, value: &str, path: &Path) -> Result<()> {
    let existing = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err.into()),
    };
    fs::write(path, upsert_env_line(&existing, key, value))?;
    Ok(())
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
    env.provider_keys[index] = value.to_owned();
    persist_env(PROVIDER_SECRETS[index].1, value, env_path)?;
    Ok(secret_status(env))
}

pub fn set_connection(
    env: &mut Settings,
    env_path: &Path,
    patch: &[(&str, Option<&str>)],
) -> Result<ConnectionStatus> {
    for &(key, value) in patch {
        let Some((name, var)) = CONNECTION_SETTINGS.iter().find(|(name, _)| *name == key) else {
            continue;
        };
        let value = js_trim(value.unwrap_or_default());
        assert_env_safe(value)?;
        match *name {
            "discordToken" => env.discord_token = value.to_owned(),
            "discordClientId" => env.discord_client_id = value.to_owned(),
            "sttUrl" => {
                assert_stt_url_safe(
                    value,
                    std::env::var("ALLOW_REMOTE_STT").as_deref() == Ok("1"),
                )?;
                env.stt_url = if value.is_empty() {
                    DEFAULT_STT_URL
                } else {
                    value
                }
                .to_owned();
            }
            _ => unreachable!(),
        }
        persist_env(var, value, env_path)?;
    }
    Ok(connection_status(env))
}

fn url_error() -> Error {
    Error::Invalid("STT URL is not a valid URL.")
}

fn assert_stt_url_safe(value: &str, allow_remote_stt: bool) -> Result<()> {
    if value.is_empty() {
        return Ok(());
    }
    let (scheme, body) = value.split_once(':').ok_or_else(url_error)?;
    if !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        || !scheme
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'.' | b'-'))
    {
        return Err(url_error());
    }
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return Err(Error::Invalid("STT URL must use http or https."));
    }
    let authority = body
        .trim_start_matches(['/', '\\'])
        .split(['/', '\\', '?', '#'])
        .next()
        .unwrap_or_default();
    let host_and_port = authority.rsplit('@').next().unwrap_or_default();
    let blocked = if let Some(rest) = host_and_port.strip_prefix('[') {
        let (address, suffix) = rest.split_once(']').ok_or_else(url_error)?;
        if !suffix.is_empty() {
            validate_port(suffix.strip_prefix(':').ok_or_else(url_error)?)?;
        }
        let address: Ipv6Addr = address.parse().map_err(|_| url_error())?;
        address.is_unspecified()
            || address.is_unicast_link_local()
            || address == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x254)
            || address
                .to_ipv4_mapped()
                .is_some_and(|address| blocked_stt_host(&address.to_string()))
    } else {
        let (host, port) = host_and_port.split_once(':').unwrap_or((host_and_port, ""));
        validate_port(port)?;
        let host = decode_host(host)?;
        blocked_stt_host(&ipv4_host(&host)?.unwrap_or(host))
    };
    if blocked && !allow_remote_stt {
        return Err(Error::Invalid(
            "STT URL points at a blocked address. Set ALLOW_REMOTE_STT=1 to override.",
        ));
    }
    Ok(())
}

fn blocked_stt_host(host: &str) -> bool {
    matches!(
        host,
        "metadata.google.internal" | "100.100.100.200" | "0.0.0.0"
    ) || host.starts_with("169.254.")
}

fn validate_port(port: &str) -> Result<()> {
    if !port.is_empty()
        && (!port.bytes().all(|byte| byte.is_ascii_digit()) || port.parse::<u16>().is_err())
    {
        return Err(url_error());
    }
    Ok(())
}

fn decode_host(host: &str) -> Result<String> {
    let mut bytes = host.bytes();
    let mut decoded = Vec::new();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let mut digit = || {
                (bytes.next().ok_or_else(url_error)? as char)
                    .to_digit(16)
                    .ok_or_else(url_error)
            };
            decoded.push((digit()? * 16 + digit()?) as u8);
        } else {
            decoded.push(byte);
        }
    }
    let host = String::from_utf8(decoded).map_err(|_| url_error())?;
    let host: String = host
        .chars()
        .map(|c| match c {
            '\u{3002}' | '\u{ff0e}' | '\u{ff61}' => '.',
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(c as u32 - 0xfee0).unwrap(),
            c => c,
        })
        .collect::<String>()
        .to_ascii_lowercase();
    // shortcut: use a WHATWG parser when approved to support internationalized domains.
    if host.is_empty()
        || !host.is_ascii()
        || host
            .bytes()
            .any(|c| c <= b' ' || b"\x7f#%/:<>?@[\\]^|".contains(&c))
    {
        return Err(url_error());
    }
    Ok(host)
}

// WHATWG parses short, octal, and hexadecimal IPv4 spellings before checking hosts.
fn ipv4_host(host: &str) -> Result<Option<String>> {
    fn number(part: &str) -> Option<u64> {
        let (digits, radix) = if let Some(hex) = part.strip_prefix("0x") {
            (hex, 16)
        } else if part.len() > 1 && part.starts_with('0') {
            (&part[1..], 8)
        } else {
            (part, 10)
        };
        if digits.is_empty() {
            return (radix != 10).then_some(0);
        }
        if !digits.bytes().all(|c| (c as char).is_digit(radix)) {
            return None;
        }
        u64::from_str_radix(digits, radix).ok()
    }

    let mut parts: Vec<_> = host.strip_suffix('.').unwrap_or(host).split('.').collect();
    let last = parts.pop().unwrap_or_default();
    if number(last).is_none()
        && !last.starts_with("0x")
        && !last.bytes().all(|c| c.is_ascii_digit())
    {
        return Ok(None);
    }
    if parts.len() > 3 {
        return Err(url_error());
    }
    let max_last = 1_u64 << (8 * (4 - parts.len()));
    let last = number(last)
        .filter(|n| *n < max_last)
        .ok_or_else(url_error)?;
    let mut address = last as u32;
    for (index, part) in parts.into_iter().enumerate() {
        let part = number(part).filter(|n| *n <= 255).ok_or_else(url_error)?;
        address |= (part as u32) << (24 - 8 * index);
    }
    Ok(Some(std::net::Ipv4Addr::from(address).to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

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
