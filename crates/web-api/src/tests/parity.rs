use super::*;
use std::collections::HashMap;

use axum::{Json, routing::get};
use serde::Deserialize;
use tokio::net::TcpListener;

#[derive(Deserialize)]
struct RecordedRequest {
    method: String,
    path: String,
    body: Option<Value>,
    cookie: Option<String>,
    save: Option<String>,
    raw: Option<String>,
    #[serde(default)]
    headers: HashMap<String, String>,
}

fn read<T: serde::de::DeserializeOwned>(dir: &std::path::Path, file: &str) -> T {
    serde_json::from_slice(&fs::read(dir.join(file)).unwrap()).unwrap()
}

async fn node(dir: PathBuf, reverse: bool) {
    tokio::task::spawn_blocking(move || {
        let mut cmd = std::process::Command::new("node");
        cmd.current_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .arg("test/fixtures/web-api/record.mjs");
        if reverse {
            cmd.arg("--verify-rust");
        }
        let status = cmd.arg(dir).output().unwrap().status;
        assert!(status.success(), "Node web API fixture recorder failed");
    })
    .await
    .unwrap();
}

fn get_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn normalized_cookie(set_cookie: Option<&str>, store: &Store) -> Option<String> {
    let set_cookie = set_cookie?;
    let (session, attrs) = set_cookie.split_once("; ").unwrap();
    let token = session.strip_prefix("parley_session=").unwrap();
    if token.is_empty() {
        return Some(set_cookie.into());
    }
    assert!(
        token.len() == 64
            && token
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    let expires = store
        .with_connection(|sql| {
            Ok(sql.query_row(
                "SELECT expires_at FROM sessions WHERE token = ?",
                [token],
                |r| r.get::<_, String>(0),
            )?)
        })
        .unwrap();
    let timestamp = chrono::DateTime::parse_from_rfc3339(&expires)
        .unwrap()
        .timestamp() as u64;
    let expiry_attr = format!(
        "Expires={}",
        httpdate::fmt_http_date(std::time::UNIX_EPOCH + std::time::Duration::from_secs(timestamp))
    );
    assert!(attrs.split("; ").any(|attr| attr == expiry_attr));
    Some(format!(
        "parley_session=<token>; {}",
        attrs.replace(&expiry_attr, "Expires=<expiry>")
    ))
}

fn normalize_json(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(normalize_json),
        Value::Object(object) => {
            for (key, item) in object {
                if matches!(
                    key.as_str(),
                    "createdAt" | "created_at" | "deleted_at" | "expires_at" | "fetchedAt"
                ) && !item.is_null()
                {
                    *item = "<time>".into();
                } else {
                    normalize_json(item);
                }
            }
        }
        _ => {}
    }
}

async fn replay(
    client: &mut Client,
    store: &Store,
    requests: Vec<RecordedRequest>,
    expected: Vec<Value>,
    secrets: [&str; 2],
) -> usize {
    let count = requests.len();
    assert_eq!(count, expected.len());
    let mut cookies = HashMap::new();
    let mut failures = Vec::new();
    for (index, (req, mut expected)) in requests.into_iter().zip(expected).enumerate() {
        client.cookie = req
            .cookie
            .as_ref()
            .and_then(|name| cookies.get(name).cloned());
        let body = req.raw.or_else(|| req.body.map(|body| body.to_string()));
        let headers: Vec<_> = req
            .headers
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let response = client
            .raw(&req.method, &req.path, body.as_deref(), &headers)
            .await;
        if let Some(name) = req.save
            && response.headers.contains_key(header::SET_COOKIE)
        {
            cookies.insert(name, response.cookie());
        }
        let content_type =
            get_header(&response.headers, "content-type").map(|s| s.split(';').next().unwrap());
        let set_cookie = get_header(&response.headers, "set-cookie");
        for secret in secrets {
            assert!(
                !response.text.contains(secret),
                "Rust response exposed a secret"
            );
            assert!(
                response
                    .headers
                    .values()
                    .all(|value| !value.to_str().is_ok_and(|s| s.contains(secret))),
                "Rust response header exposed a secret"
            );
        }
        let mut payload = match content_type {
            Some("application/json") => response.json(),
            Some("text/markdown") => Value::String(response.text),
            _ => Value::Null,
        };
        if expected["contentType"] == "text/html"
            && expected["status"].as_u64().is_some_and(|s| s >= 400)
        {
            assert_eq!(
                payload.as_object().map(|o| o.len()),
                Some(1),
                "HTML error conversion for {}",
                req.path
            );
            assert!(payload["error"].is_string());
            expected["contentType"] = "application/json".into();
            expected["body"] = payload.clone();
        }
        let missing_gemini_key = "GEMINI_API_KEY is not set in .env";
        if req.method == "POST"
            && req.path.starts_with("/api/meetings/")
            && req.path.ends_with("/retry")
            && expected["status"] == 500
            && expected["body"] == json!({"error": missing_gemini_key})
        {
            expected["status"] = 502.into();
            expected["body"] = json!({
                "ok": false, "action": "resummarize", "status": "recording",
                "reason": missing_gemini_key, "error": missing_gemini_key,
            });
        }
        normalize_json(&mut payload);
        let actual = json!({
            "status":response.status,"contentType":content_type,
            "disposition":get_header(&response.headers,"content-disposition"),
            "retryAfter":get_header(&response.headers,"retry-after"),
            "cookie":normalized_cookie(set_cookie, store), "body":payload,
        });
        if actual != expected {
            let fields: Vec<_> = [
                "status",
                "contentType",
                "disposition",
                "retryAfter",
                "cookie",
                "body",
            ]
            .into_iter()
            .filter(|field| actual[field] != expected[field])
            .collect();
            failures.push(format!(
                "{} {} {} differs in {} (Rust {}, expected {})",
                index + 1,
                req.method,
                req.path,
                fields.join(", "),
                actual["status"],
                expected["status"]
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    count
}

#[tokio::test]
async fn node_and_rust_route_responses_and_persisted_settings_match() {
    let dir = fixture_dir();
    node(dir.clone(), false).await;
    let handoff: Value = read(&dir, "node-session.json");
    let provider_key = handoff["providerKey"].as_str().unwrap();
    let discord_token = handoff["discordToken"].as_str().unwrap();
    let data_dir = dir.join("rust");
    fs::create_dir(&data_dir).unwrap();
    let db_path = data_dir.join("fixture.db");
    fs::copy(dir.join("seed.db"), &db_path).unwrap();
    let env_file = data_dir.join(".env");
    fs::write(&env_file, "# synthetic web API fixture\nOPENAI_API_KEY=\n").unwrap();

    let socket = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let models = tokio::spawn(async move {
        let app = Router::new().route(
            "/models",
            get(|| async { Json(json!({"data":[{"id":"gpt-4o-mini"},{"id":"fixture-model"}]})) }),
        );
        axum::serve(socket, app).await.unwrap();
    });
    let mut config = env();
    config.summarizers.openai.base_url = base.clone();
    config.summarizers.opencode.base_url = base.clone();
    config.summarizers.openrouter.base_url = base;
    for provider in summarizers::CATALOG_PROVIDERS {
        summarizers::clear_model_cache(Some(provider));
    }

    let mut state = AppState::new(
        Arc::new(Store::open(&db_path).unwrap()),
        Arc::new(RwLock::new(config)),
        data_dir.clone(),
    )
    .await
    .unwrap()
    .with_clock(|| 1_000_000);
    state.dist = data_dir.join("dist");
    state.env_file = env_file.clone();
    let mut client = Client::new(&state);
    let count = replay(
        &mut client,
        &state.store,
        read(&dir, "requests.json"),
        read(&dir, "expected.json"),
        [provider_key, discord_token],
    )
    .await;
    assert!(count >= 100);
    assert!(
        fs::read(env_file).unwrap() == fs::read(dir.join("node/.env")).unwrap(),
        "the synthetic settings files differ"
    );
    {
        let live = state.env.read().unwrap();
        assert!(
            live.settings.discord_token() == discord_token,
            "the connection update did not reach the shared environment"
        );
        assert!(live.stt().openai_api_key.is_none());
        assert_eq!(live.stt().stt_url, Some("http://127.0.0.1:1"));
    }
    models.abort();

    let node_store = Arc::new(Store::open(dir.join("node/fixture.db")).unwrap());
    let mut node_state = AppState::new(node_store, Arc::new(RwLock::new(env())), dir.join("node"))
        .await
        .unwrap();
    node_state.dist = data_dir.join("dist");
    let mut node_client = Client::new(&node_state);
    node_client.cookie = handoff["cookie"].as_str().map(str::to_owned);
    assert_eq!(
        node_client.get("/api/auth/me").await.json()["user"]["username"],
        "admin"
    );
    assert_eq!(
        node_client
            .login("admin", handoff["password"].as_str().unwrap())
            .await
            .status,
        200
    );

    let base = Client::new(&state);
    let admin = base
        .login("admin", handoff["password"].as_str().unwrap())
        .await;
    assert_eq!(admin.status, 200);
    let password = test_secret();
    let response = base
        .session(&admin)
        .post(
            "/api/users",
            json!({
                "username":"rust-parity","password":password,
            }),
        )
        .await;
    assert_eq!(response.status, 201);
    let response = base.login("rust-parity", &password).await;
    assert_eq!(response.status, 200);
    fs::write(
        dir.join("rust-session.json"),
        json!({"cookie":response.cookie(),"password":password}).to_string(),
    )
    .unwrap();
    drop((client, state, base));
    node(dir, true).await;
}
