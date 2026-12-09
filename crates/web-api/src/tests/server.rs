use super::*;
use tokio::net::TcpListener;

use crate::prepare_server;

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
async fn serves_dashboard_assets_and_spa_deep_links() {
    let state = state().await;
    let absent = Client::new(&state);
    fs::create_dir_all(state.dist.join("assets")).unwrap();
    fs::write(state.dist.join("index.html"), "<title>Dashboard</title>").unwrap();
    fs::write(state.dist.join("assets/dashboard.js"), "export {};").unwrap();
    assert_eq!(absent.get("/meetings/1").await.status, 404);
    let client = Client::changed_admin(&state);
    assert_eq!(client.get("/assets/dashboard.js").await.text, "export {};");
    assert_eq!(
        client.get("/meetings/1").await.text,
        "<title>Dashboard</title>"
    );
    let head = client.send("HEAD", "/meetings/1", None).await;
    assert_eq!(head.status, 200);
    assert!(head.text.is_empty());
    assert_eq!(client.get("/api/missing").await.status, 404);
    assert_eq!(client.get("/api-legacy/missing").await.status, 404);

    let built_dist = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/dist");
    if built_dist.is_dir() {
        let mut built = state;
        built.dist = built_dist;
        let client = Client::new(&built);
        let index = fs::read_to_string(built.dist.join("index.html")).unwrap();
        assert_eq!(client.get("/").await.text, index);
        assert_eq!(client.get("/meetings/1").await.text, index);
        for asset in fs::read_dir(built.dist.join("assets")).unwrap() {
            let asset = asset.unwrap();
            let url = format!("/assets/{}", asset.file_name().to_str().unwrap());
            let response = client.get(&url).await;
            assert_eq!(response.status, 200);
            assert_eq!(response.text.as_bytes(), fs::read(asset.path()).unwrap());
        }
    }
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
    assert!(state.clone().with_trusted_proxy("true").is_err());
    assert!(state.with_trusted_proxy("0.0.0.0/0").is_err());
}
