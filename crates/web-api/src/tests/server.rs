use super::*;
use tokio::net::TcpListener;

use crate::prepare_server;

#[tokio::test]
async fn ollama_url_save_updates_the_running_endpoint_and_persists_a_removable_override() {
    let _guard = OLLAMA_CACHE_TEST.lock().await;
    let state = state().await;
    let endpoint = "http://127.0.0.1:23123/ollama";
    crate::ops::save_ollama_url(state.clone(), endpoint.into())
        .await
        .unwrap();

    for bad_url in [
        "file:///etc/passwd",
        "http://localhost\nEXTRA=yes",
        "https://u:p@localhost",
        "https://localhost/#fragment",
    ] {
        assert!(
            crate::ops::save_ollama_url(state.clone(), bad_url.into())
                .await
                .is_err()
        );
    }
    assert_eq!(state.env.read().unwrap().summarizers.ollama_url, endpoint);
    assert_eq!(
        std::fs::read_to_string(&state.env_file).unwrap(),
        format!("OLLAMA_URL={endpoint}\n")
    );

    crate::ops::save_ollama_url(state.clone(), String::new())
        .await
        .unwrap();
    assert_eq!(
        state.env.read().unwrap().summarizers.ollama_url,
        summarizers::Env::default().ollama_url
    );
    assert_eq!(
        std::fs::read_to_string(&state.env_file).unwrap(),
        "OLLAMA_URL=\n"
    );
    std::fs::remove_file(&state.env_file).unwrap();
    std::fs::remove_dir(&state.data_dir).unwrap();
}

#[tokio::test]
async fn prepare_server_purges_expired_sessions() {
    let state = state().await;
    let store = state.store.clone();
    store.create_session(1, Some(-1000)).unwrap();
    let live = store.create_session(1, None).unwrap();

    let (_listener, _app) = prepare_server(state, "127.0.0.1", 0, 1).await.unwrap();

    let count = store
        .with_connection(|db| {
            Ok(db.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get::<_, i64>(0))?)
        })
        .unwrap();
    assert_eq!(count, 1);
    assert!(store.get_session_user(&live.token).unwrap().is_some());
}

#[tokio::test]
async fn start_web_server_binds_127_0_0_1_and_serves_api_and_backfills_authed() {
    let state = state().await;
    let id = meeting(&state, "g1", "c", "g");
    state
        .store
        .save_summary(
            id,
            &json!({"actionItems":[{"assignee":"A","task":"backfilled"}]}),
            &json!([]),
            Some("test:m"),
            None,
            None,
        )
        .unwrap();
    let (address, server) = crate::serve(state, "127.0.0.1", 0).await.unwrap();
    assert!(address.ip().is_loopback());
    let base = format!("http://{address}");
    let http = reqwest::Client::new();
    let login = || {
        http.post(format!("{base}/api/auth/login"))
            .json(&json!({"username":"admin","password":INITIAL_PASSWORD.as_str()}))
    };
    let todos = || http.get(format!("{base}/api/guilds/g1/todos"));
    let cookie = |res: &reqwest::Response| -> String {
        res.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .into()
    };
    assert_eq!(todos().send().await.unwrap().status(), 401);
    let logged_in = login().send().await.unwrap();
    assert_eq!(logged_in.status(), 200);
    let first = cookie(&logged_in);
    assert_eq!(
        todos()
            .header(header::COOKIE, &first)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let changed = http
        .post(format!("{base}/api/auth/password"))
        .header(header::COOKIE, &first)
        .json(&json!({"newPassword":PASSWORD.as_str()}))
        .send()
        .await
        .unwrap();
    assert_eq!(changed.status(), 200);
    let body: Value = todos()
        .header(header::COOKIE, cookie(&changed))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body.as_array().unwrap().len(), 1);
    assert_eq!(body[0]["task"], "backfilled");
    server.abort();
}

#[tokio::test]
async fn start_web_server_falls_back_to_the_next_port_when_preferred_is_in_use() {
    let taken = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = taken.local_addr().unwrap().port();
    let (address, server) = crate::serve(state().await, "127.0.0.1", port)
        .await
        .unwrap();
    assert!(address.port() > port);
    server.abort();
}

#[tokio::test]
async fn start_web_server_rejects_when_every_fallback_port_is_taken() {
    let (_first, _second, port) = loop {
        let first = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = first.local_addr().unwrap().port();
        if let Ok(second) = TcpListener::bind(("127.0.0.1", port + 1)).await {
            break (first, second, port);
        }
    };
    let result = prepare_server(state().await, "127.0.0.1", port, 2).await;
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
}

#[tokio::test]
async fn proxy_builder_can_exclude_loopback_from_forwarded_client_ips() {
    let state = state().await;
    let loopback = Client::new(&state);
    let other_proxy = Client::new(&state.with_trusted_proxy("192.0.2.1").unwrap());
    let body = json!({"username":"unknown","password":test_secret()}).to_string();
    for hop in 1..=5 {
        let forwarded = format!("198.51.100.{hop}");
        for client in [&loopback, &other_proxy] {
            assert_eq!(
                client
                    .raw(
                        "POST",
                        "/api/auth/login",
                        Some(&body),
                        &[("x-forwarded-for", &forwarded)]
                    )
                    .await
                    .status,
                401
            );
        }
    }
    let forwarded = [("x-forwarded-for", "198.51.100.6")];
    assert_eq!(
        loopback
            .raw("POST", "/api/auth/login", Some(&body), &forwarded)
            .await
            .status,
        401
    );
    assert_eq!(
        other_proxy.login("unknown", &test_secret()).await.status,
        429
    );
}

#[tokio::test]
async fn proxy_walks_trusted_hops_and_ignores_spoofed_proto_from_untrusted_peers() {
    let state = state()
        .await
        .with_trusted_proxy("loopback, 192.0.2.0/255.255.255.0")
        .unwrap();
    let client = Client::new(&state);
    let body = json!({"username":"unknown","password":test_secret()}).to_string();
    let forwarded = [("x-forwarded-for", "198.51.100.1, 198.51.100.2, 192.0.2.3")];
    for _ in 0..5 {
        assert_eq!(
            client
                .raw("POST", "/api/auth/login", Some(&body), &forwarded)
                .await
                .status,
            401
        );
    }
    assert_eq!(
        client
            .raw(
                "POST",
                "/api/auth/login",
                Some(&body),
                &[("x-forwarded-for", "203.0.113.1, 198.51.100.2, 192.0.2.4")]
            )
            .await
            .status,
        429
    );
    assert_eq!(
        client
            .raw(
                "POST",
                "/api/auth/login",
                Some(&body),
                &[("x-forwarded-for", "203.0.113.1, 198.51.100.3, 192.0.2.4")]
            )
            .await
            .status,
        401
    );
    let untrusted = Client::new(&state.with_trusted_proxy("192.0.2.1").unwrap());
    let res = untrusted
        .raw(
            "POST",
            "/api/auth/login",
            Some(&json!({"username":"admin","password":INITIAL_PASSWORD.as_str()}).to_string()),
            &[("x-forwarded-proto", "https")],
        )
        .await;
    assert!(
        !res.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("; Secure")
    );
}

#[tokio::test]
async fn invalid_trusted_proxy_fails_configuration() {
    let state = state().await;
    for value in ["true", "0.0.0.0/0"] {
        let error = state.clone().with_trusted_proxy(value).err().unwrap();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(error.to_string(), "Invalid TRUSTED_PROXY entry.");
    }
}

#[tokio::test]
async fn update_frequency_builder_selects_the_schedule_in_settings() {
    let state = state().await;
    let admin = Client::changed_admin(&state);
    let daily = admin.get("/settings?section=updates").await;
    assert_eq!(daily.status, 200);
    assert!(daily.text.contains("value=\"daily\" selected"));

    let state = state.with_update_check(crate::updates::Frequency::Weekly);
    let admin = Client::changed_admin(&state);
    let weekly = admin.get("/settings?section=updates").await;
    assert_eq!(weekly.status, 200);
    assert!(weekly.text.contains("value=\"weekly\" selected"));
}

#[tokio::test]
async fn a_retry_that_is_still_delivering_notes_counts_as_unfinished() {
    let state = state().await;
    let id = state
        .store
        .create_meeting(Some("g1"), Some("c"), Some("standup"), Some(DATE))
        .unwrap();
    state.store.set_meeting_status(id, "done", None).unwrap();
    assert!(!state.has_unfinished_meetings());
    state.retrying.lock().unwrap().insert(id);
    assert!(state.has_unfinished_meetings());
}
