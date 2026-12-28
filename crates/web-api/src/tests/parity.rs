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

fn golden<T: serde::de::DeserializeOwned>(json: &str) -> T {
    serde_json::from_str(json).unwrap()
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
        // Move the fixture meetings out of capture before replaying completed-meeting actions.
        let finished = match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/api/meetings/1/retry") => Some((1, "summary_failed")),
            ("POST", "/api/meetings/10/retry") => Some((10, "summary_failed")),
            ("DELETE", "/api/meetings/9") => Some((9, "done")),
            ("POST", "/api/meetings/1/merge") if expected["status"] == 200 => Some((7, "done")),
            ("POST", "/api/meetings/10/merge") => Some((11, "done")),
            _ => None,
        };
        if let Some((id, status)) = finished {
            store.set_meeting_status(id, status, None).unwrap();
        }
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
        // Rust protects meetings in progress and only retries failed or partial meetings.
        let busy = "This meeting is still being recorded or processed.";
        let ineligible = "This meeting cannot be retried in its current state.";
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/meetings/1") => {
                expected["body"]["retry"] =
                    json!({"eligible":false,"action":"none","reason":ineligible});
            }
            ("POST", "/api/meetings/8/retry") => {
                expected["status"] = 502.into();
                expected["body"] = json!({
                    "ok":false,"action":"none","status":"recording","reason":busy,"error":busy,
                });
            }
            ("POST", "/api/meetings/10/retry") => {
                let missing_key = "GEMINI_API_KEY is not set in .env";
                expected["status"] = 502.into();
                expected["body"] = json!({
                    "ok":false,"action":"resummarize","status":"summary_failed",
                    "reason":missing_key,"error":missing_key,
                });
            }
            _ => {}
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

fn set_fixture_password(store: &Store, username: &str, password: &str) {
    let hash = store::users::hash_password(password);
    store
        .with_connection(|db| {
            assert_eq!(
                db.execute(
                    "UPDATE users SET password_hash = ?1 WHERE username = ?2",
                    [&hash, username],
                )?,
                1
            );
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn node_and_rust_route_responses_and_persisted_settings_match() {
    let dir = fixture_dir();
    let initial_password = test_secret();
    let member_password = test_secret();
    let node_session = format!(
        "{:032x}{:032x}",
        rand::random::<u128>(),
        rand::random::<u128>()
    );
    let credentials: &[(&str, &str)] = &[
        ("{{initialPassword}}", &initial_password),
        ("{{memberPassword}}", &member_password),
        ("{{nodeSession}}", &node_session),
        ("{{adminPassword}}", &test_secret()),
        ("{{providerKey}}", &test_secret()),
        ("{{oldProviderKey}}", &test_secret()),
        ("{{discordToken}}", &test_secret()),
        ("{{createdPassword}}", &test_secret()),
        ("{{wrongCurrentPassword}}", &test_secret()),
        ("{{invalidSession}}", &test_secret()),
        ("{{shortNewPassword}}", &test_secret()[..3]),
        ("{{shortCreatePassword}}", &test_secret()[..5]),
        ("{{shortResetPassword}}", &test_secret()[..5]),
        ("{{wrongLogin1}}", &test_secret()),
        ("{{wrongLogin2}}", &test_secret()),
        ("{{wrongLogin3}}", &test_secret()),
        ("{{wrongLogin4}}", &test_secret()),
        ("{{wrongLogin5}}", &test_secret()),
        ("{{wrongLogin6}}", &test_secret()),
    ];
    let hydrate = |fixture: &str| {
        credentials
            .iter()
            .fold(fixture.to_owned(), |text, (marker, value)| {
                text.replace(marker, value)
            })
    };
    let handoff: Value = golden(&hydrate(include_str!(
        "../../tests/fixtures/node-session.json"
    )));
    let provider_key = handoff["providerKey"].as_str().unwrap();
    let discord_token = handoff["discordToken"].as_str().unwrap();
    let data_dir = dir.join("rust");
    fs::create_dir(&data_dir).unwrap();
    let db_path = data_dir.join("fixture.db");
    fs::write(&db_path, include_bytes!("../../tests/fixtures/seed.sqlite")).unwrap();
    let store = Arc::new(Store::open(&db_path).unwrap());
    set_fixture_password(&store, "admin", &initial_password);
    set_fixture_password(&store, "route-member", &member_password);
    let today = chrono::Local::now().date_naive();
    // Keep the seeded meeting in today's timeline bucket on any test date.
    let today_at_noon = format!("{today}T12:00:00");
    store.with_connection(|db| {
        assert_eq!(db.execute(
            "UPDATE meetings SET started_at = ? WHERE guild_id = 'fixture' AND channel_name = 'Rename'",
            [&today_at_noon],
        )?, 1);
        Ok(())
    }).unwrap();
    let mut expected: Vec<Value> = golden(
        &hydrate(include_str!("../../tests/fixtures/expected.json"))
            .replace("<local-noon>", &today_at_noon),
    );
    for response in &mut expected {
        if let Some(timeline) = response["body"]
            .get_mut("timeline")
            .and_then(Value::as_array_mut)
        {
            let days = timeline.len() as u64;
            for (offset, day) in timeline.iter_mut().enumerate() {
                day["date"] = (today - chrono::Days::new(days - offset as u64 - 1))
                    .to_string()
                    .into();
            }
        }
    }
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
    let ollama_cache = OLLAMA_CACHE_TEST.lock().await;
    for provider in summarizers::CATALOG_PROVIDERS {
        summarizers::clear_model_cache(Some(provider));
    }

    let mut state = AppState::new(store, Arc::new(RwLock::new(config)), data_dir.clone())
        .await
        .unwrap()
        .with_clock(|| 1_000_000);
    state.env_file = env_file.clone();
    let mut client = Client::new(&state);
    let count = replay(
        &mut client,
        &state.store,
        golden(&hydrate(include_str!("../../tests/fixtures/requests.json"))),
        expected,
        [provider_key, discord_token],
    )
    .await;
    assert!(count >= 100);
    drop(ollama_cache);
    assert!(
        fs::read(env_file).unwrap()
            == hydrate(include_str!("../../tests/fixtures/settings.env.txt")).as_bytes(),
        "the synthetic settings files differ"
    );
    {
        let live = state.env.read().unwrap();
        assert!(
            live.settings.discord_token() == discord_token,
            "the connection update did not reach the shared environment"
        );
        let stt = live.stt(&state.whisper_models_dir);
        assert!(stt.openai_api_key.is_none());
        assert_eq!(stt.stt_url, Some("http://127.0.0.1:1"));
    }
    models.abort();

    let node_db = dir.join("node-session.db");
    fs::write(
        &node_db,
        include_bytes!("../../tests/fixtures/node-session.sqlite"),
    )
    .unwrap();
    let node_store = Arc::new(Store::open(node_db).unwrap());
    set_fixture_password(&node_store, "admin", handoff["password"].as_str().unwrap());
    node_store.with_connection(|db| {
        assert_eq!(db.execute(
            "UPDATE sessions SET token = ?1 WHERE user_id = (SELECT id FROM users WHERE username = 'admin')",
            [&node_session],
        )?, 1);
        Ok(())
    }).unwrap();
    let node_state = AppState::new(node_store, Arc::new(RwLock::new(env())), dir.join("node"))
        .await
        .unwrap();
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
    let cookie = response.cookie();
    let reopened_store = Arc::new(Store::open(db_path).unwrap());
    let reopened_state = AppState::new(reopened_store, Arc::new(RwLock::new(env())), data_dir)
        .await
        .unwrap();
    let mut reopened = Client::new(&reopened_state);
    reopened.cookie = Some(cookie);
    let me = reopened.get("/api/auth/me").await;
    assert_eq!(me.status, 200);
    assert_eq!(me.json()["user"]["username"], "rust-parity");
    let login = reopened.login("rust-parity", &password).await;
    assert_eq!(login.status, 200);
    assert!(login.headers.contains_key(header::SET_COOKIE));
}
