use std::{
    collections::HashMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use regex::Regex;
use setup::javascript::js_trim;

pub type Vars = HashMap<String, String>;

pub struct BootEnv {
    pub vars: Vars,
    pub data_dir: PathBuf,
    pub env_file: PathBuf,
}

pub fn value<'a>(vars: &'a Vars, key: &str) -> Option<&'a str> {
    vars.get(key).map(String::as_str).filter(|s| !s.is_empty())
}

fn data_dir(vars: &Vars, cwd: &Path, data_exists: bool) -> PathBuf {
    if let Some(dir) = value(vars, "DATA_DIR") {
        dir.into()
    } else if data_exists {
        "/data".into()
    } else {
        cwd.into()
    }
}

fn env_file(vars: &Vars, cwd: &Path, data_exists: bool) -> PathBuf {
    value(vars, "PARLEY_ENV_FILE").map_or_else(
        || data_dir(vars, cwd, data_exists).join(".env"),
        PathBuf::from,
    )
}

/// Applies the working-directory and persistent env files to the inherited settings.
pub fn load(mut vars: Vars, cwd: &Path, data_exists: bool) -> BootEnv {
    overlay(&mut vars, &cwd.join(".env"));
    let persistent = env_file(&vars, cwd, data_exists);
    overlay(&mut vars, &cwd.join(persistent));
    BootEnv {
        data_dir: data_dir(&vars, cwd, data_exists),
        env_file: env_file(&vars, cwd, data_exists),
        vars,
    }
}

/// Reads one dotenv file; a missing file gives no values.
pub fn read(path: &Path) -> Vars {
    let mut vars = Vars::new();
    overlay(&mut vars, path);
    vars
}
fn overlay(vars: &mut Vars, path: &Path) {
    match fs::read(path) {
        Ok(bytes) => {
            for (key, mut value) in parse(&bytes) {
                if let Some(nul) = value.find('\0') {
                    value.truncate(nul);
                }
                vars.insert(key, value);
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => eprintln!("[env] could not read {}: {error}", path.display()),
    }
}

fn parse(bytes: &[u8]) -> Vars {
    // Match the dotenv line grammar, including its quoted multiline values.
    static LINE: LazyLock<Regex> = LazyLock::new(|| {
        let whitespace = r"[\x09-\x0D \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";
        Regex::new(&format!(
            concat!(
                r"(?m)(?:^|[{separators}]){ws}*(?:export{ws}+)?",
                r"([a-zA-Z0-9_.-]+)(?:{ws}*={ws}*?|:{ws}+?)",
                r#"(?:({ws}*'(?:\\'|[^'])*'|{ws}*"(?:\\"|[^"])*"|{ws}*\x60(?:\\\x60|[^\x60])*\x60|[^#\r\n]+))?"#,
                r"{ws}*(?:#[^\n{separators}]*)?(?:$|([{separators}]))",
            ),
            ws = whitespace,
            separators = r"\x{2028}\x{2029}",
        ))
        .unwrap()
    });
    let lines = String::from_utf8_lossy(bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut values = Vars::new();
    let mut offset = 0;
    while let Some(entry) = LINE.captures_at(&lines, offset) {
        // Keep the separator available as a line start for the next match.
        offset = entry.get(3).map_or_else(
            || entry.get(0).unwrap().end(),
            |separator| separator.start(),
        );
        let key = &entry[1];
        if key == "__proto__" {
            continue;
        }
        let value = js_trim(entry.get(2).map_or("", |value| value.as_str()));
        let contents = match value.as_bytes() {
            [quote @ (b'\'' | b'"' | b'\x60'), .., end] if quote == end => {
                &value[1..value.len() - 1]
            }
            _ => value,
        };
        let value = if value.starts_with('"') {
            contents.replace("\\n", "\n").replace("\\r", "\r")
        } else {
            contents.to_owned()
        };
        values.insert(key.to_owned(), value);
    }
    values
}

/// Builds the bot and dashboard settings from the caller's key/value settings.
pub fn settings(vars: &Vars) -> web_api::Env {
    let mut providers = summarizers::Env::default();
    for (name, provider) in [
        ("GEMINI", &mut providers.gemini),
        ("OPENAI", &mut providers.openai),
        ("OPENCODE", &mut providers.opencode),
        ("OPENROUTER", &mut providers.openrouter),
    ] {
        provider.api_key = vars.get(&format!("{name}_API_KEY")).cloned();
        if name != "GEMINI"
            && let Some(url) = value(vars, &format!("{name}_BASE_URL"))
        {
            provider.base_url = url.into();
        }
    }
    if let Some(url) = value(vars, "OLLAMA_URL") {
        providers.ollama_url = url.into();
    }
    let mut env = web_api::Env::new(
        providers,
        value(vars, "DISCORD_TOKEN").unwrap_or_default().to_owned(),
        value(vars, "DISCORD_CLIENT_ID")
            .unwrap_or_default()
            .to_owned(),
        value(vars, "STT_URL")
            .unwrap_or("http://127.0.0.1:8000")
            .to_owned(),
    );
    env.settings.load_command_webhook_secret(
        value(vars, store::secrets::COMMAND_WEBHOOK_SECRET)
            .unwrap_or_default()
            .to_owned(),
    );
    env.settings.allow_remote_stt = value(vars, "ALLOW_REMOTE_STT") == Some("1");
    env
}

#[cfg(test)]
mod tests;
