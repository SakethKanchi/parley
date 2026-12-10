use super::*;

const LOGIN: &str = "/api/auth/login";
const ME: &str = "/api/auth/me";
const CHANGE: &str = "/api/auth/password";
const PROTECTED: &str = "/api/guilds";

async fn default_admin(client: &Client) -> Client {
    let res = client.login("admin", &INITIAL_PASSWORD).await;
    assert_eq!(res.status, 200);
    client.session(&res)
}

#[tokio::test]
async fn login_with_the_seeded_admin_issues_a_session_cookie_logout_clears_it() {
    let state = state().await;
    let client = Client::new(&state);
    assert_eq!(client.login("admin", &test_secret()).await.status, 401);
    let logged_in = client.login("admin", &INITIAL_PASSWORD).await;
    assert_eq!(logged_in.status, 200);
    assert!(
        logged_in.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("HttpOnly")
    );
    let admin = client.session(&logged_in);
    assert_eq!(admin.get(ME).await.json()["user"]["username"], "admin");
    assert_eq!(client.get("/api/users").await.status, 401);
    let changed = admin
        .post(CHANGE, json!({"newPassword":PASSWORD.as_str()}))
        .await;
    assert_eq!(changed.status, 200);
    let admin = client.session(&changed);
    assert_eq!(admin.get("/api/users").await.status, 200);
    let logout = admin.post("/api/auth/logout", json!({})).await;
    assert_eq!(logout.cookie(), "parley_session=");
    assert_eq!(admin.get("/api/users").await.status, 401);
}

#[tokio::test]
async fn me_returns_null_when_unauthenticated_never_401() {
    let client = Client::new(&state().await);
    let me = client.get(ME).await;
    assert_eq!(me.status, 200);
    assert_eq!(me.json()["user"], Value::Null);
}

#[tokio::test]
async fn the_seeded_admin_can_change_its_own_password_without_the_current_one() {
    let client = Client::new(&state().await);
    let admin = default_admin(&client).await;
    let res = admin
        .post(CHANGE, json!({"newPassword":PASSWORD.as_str()}))
        .await;
    assert_eq!(res.status, 200);
    assert_eq!(client.login("admin", &INITIAL_PASSWORD).await.status, 401);
    assert_eq!(client.login("admin", PASSWORD.as_str()).await.status, 200);
}

#[tokio::test]
async fn admin_can_create_a_user_who_can_then_log_in() {
    let state = state().await;
    let client = Client::new(&state);
    let admin = Client::changed_admin(&state);
    let res = admin
        .post(
            "/api/users",
            json!({"username":"jane","email":"jane@example.invalid","password":PASSWORD.as_str()}),
        )
        .await;
    assert_eq!(res.status, 201);
    assert_eq!(
        admin.get("/api/users").await.json()["users"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let jane = client.login("jane", PASSWORD.as_str()).await;
    assert_eq!(jane.status, 200);
    assert_eq!(jane.json()["user"]["isAdmin"], false);
}

#[tokio::test]
async fn non_admins_cannot_manage_users() {
    let state = state().await;
    member(&state, "jane", &PASSWORD, false);
    let client = Client::new(&state);
    let user = client.session(&client.login("jane", &PASSWORD).await);
    assert_eq!(user.get("/api/users").await.status, 403);
    assert_eq!(
        user.post(
            "/api/users",
            json!({"username":"x","password":PASSWORD.as_str()})
        )
        .await
        .status,
        403
    );
}

#[tokio::test]
async fn the_last_admin_cannot_be_demoted_or_deleted() {
    let admin = Client::changed_admin(&state().await);
    let demote = admin
        .send("PATCH", "/api/users/1", Some(json!({"isAdmin":false})))
        .await;
    assert_eq!(demote.status, 400);
    assert_eq!(demote.json()["error"], "Cannot remove the last admin.");
    assert_eq!(admin.send("DELETE", "/api/users/1", None).await.status, 400);
}

#[tokio::test]
async fn the_last_admin_cannot_be_demoted_with_numeric_false() {
    let admin = Client::changed_admin(&state().await);
    let demote = admin
        .send("PATCH", "/api/users/1", Some(json!({"isAdmin":0})))
        .await;
    assert_eq!(demote.status, 400);
    assert_eq!(demote.json()["error"], "Cannot remove the last admin.");
    assert_eq!(admin.get(ME).await.json()["user"]["isAdmin"], true);
}

#[tokio::test]
async fn admin_password_reset_for_another_user_revokes_their_sessions() {
    let state = state().await;
    let jane_id = member(&state, "jane", PASSWORD.as_str(), false);
    let client = Client::new(&state);
    let jane = client.session(&client.login("jane", PASSWORD.as_str()).await);
    assert_eq!(jane.get(PROTECTED).await.status, 200);
    let admin = Client::changed_admin(&state);
    let reset_password = test_secret();
    assert_eq!(
        admin
            .post(
                &format!("/api/users/{jane_id}/password"),
                json!({"password":reset_password})
            )
            .await
            .status,
        200
    );
    assert_eq!(jane.get(PROTECTED).await.status, 401);
    assert_eq!(client.login("jane", PASSWORD.as_str()).await.status, 401);
    assert_eq!(client.login("jane", &reset_password).await.status, 200);
}

#[tokio::test]
async fn login_over_https_trust_proxy_x_forwarded_proto_sets_a_secure_cookie() {
    let state = state().await.with_trusted_proxy("loopback").unwrap();
    let client = Client::new(&state);
    let header = [("x-forwarded-proto", "https")];
    let res = client
        .raw(
            "POST",
            LOGIN,
            Some(&json!({"username":"admin","password":INITIAL_PASSWORD.as_str()}).to_string()),
            &header,
        )
        .await;
    assert_eq!(res.status, 200);
    assert!(
        res.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .ends_with("; Secure")
    );
    let logout = client
        .session(&res)
        .raw("POST", "/api/auth/logout", None, &header)
        .await;
    assert!(
        logout.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .ends_with("; Secure")
    );
}

#[tokio::test]
async fn login_over_plain_http_does_not_set_the_secure_attribute() {
    let client = Client::new(&state().await);
    let res = client.login("admin", &INITIAL_PASSWORD).await;
    assert_eq!(res.status, 200);
    assert!(
        !res.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("; Secure")
    );
}

async fn failures(client: &Client, count: usize) {
    for _ in 0..count {
        assert_eq!(client.login("admin", &test_secret()).await.status, 401);
    }
}

#[tokio::test]
async fn sixth_attempt_after_five_failed_logins_is_429_with_retry_after() {
    let client = Client::new(&state().await.with_clock(|| 1_000_000));
    failures(&client, 5).await;
    let locked = client.login("admin", &INITIAL_PASSWORD).await;
    assert_eq!(locked.status, 429);
    assert_eq!(locked.headers[header::RETRY_AFTER], "30");
}

#[tokio::test]
async fn a_successful_login_resets_the_failure_counter() {
    let client = Client::new(&state().await.with_clock(|| 1_000_000));
    for _ in 0..2 {
        failures(&client, 4).await;
        assert_eq!(client.login("admin", &INITIAL_PASSWORD).await.status, 200);
    }
}

#[tokio::test]
async fn the_lockout_expires_once_the_injected_clock_passes_the_window() {
    let now = Arc::new(AtomicU64::new(1_000_000));
    let state = state().await.with_clock({
        let now = now.clone();
        move || now.load(Ordering::Relaxed)
    });
    let client = Client::new(&state);
    failures(&client, 5).await;
    assert_eq!(client.login("admin", &INITIAL_PASSWORD).await.status, 429);
    now.fetch_add(31_000, Ordering::Relaxed);
    assert_eq!(client.login("admin", &INITIAL_PASSWORD).await.status, 200);
}

#[tokio::test]
async fn a_different_username_on_the_same_ip_is_not_locked_out() {
    let state = state().await.with_clock(|| 1_000_000);
    member(&state, "jane", &PASSWORD, false);
    let client = Client::new(&state);
    failures(&client, 5).await;
    assert_eq!(client.login("admin", &INITIAL_PASSWORD).await.status, 429);
    assert_eq!(client.login("jane", &test_secret()).await.status, 401);
    assert_eq!(client.login("jane", &PASSWORD).await.status, 200);
}

#[tokio::test]
async fn the_default_password_admin_is_blocked_from_the_api_until_it_changes() {
    let client = Client::new(&state().await);
    let admin = default_admin(&client).await;
    let gated = admin.get(PROTECTED).await;
    assert_eq!(gated.status, 403);
    assert_eq!(gated.json()["code"], "PASSWORD_CHANGE_REQUIRED");
    // The gate answers before the handler reads the body, so no password is needed.
    let create = admin
        .post(
            "/api/users",
            json!({"username":"second-admin","isAdmin":true}),
        )
        .await;
    assert_eq!(create.status, gated.status);
    assert_eq!(create.json(), gated.json());
    let changed = admin
        .post(CHANGE, json!({"newPassword":PASSWORD.as_str()}))
        .await;
    assert_eq!(changed.status, 200);
    assert_eq!(client.session(&changed).get(PROTECTED).await.status, 200);
    assert_eq!(admin.get(PROTECTED).await.status, 401);
}

#[tokio::test]
async fn changing_the_password_revokes_other_sessions_and_re_issues_the_current_one() {
    let state = state().await;
    member(&state, "jane", PASSWORD.as_str(), false);
    let client = Client::new(&state);
    let a = client.session(&client.login("jane", PASSWORD.as_str()).await);
    let b = client.session(&client.login("jane", PASSWORD.as_str()).await);
    let changed = a
        .post(
            CHANGE,
            json!({"currentPassword":PASSWORD.as_str(),"newPassword":test_secret()}),
        )
        .await;
    assert_eq!(changed.status, 200);
    assert_eq!(b.get(PROTECTED).await.status, 401);
    assert_eq!(client.session(&changed).get(PROTECTED).await.status, 200);
}

#[tokio::test]
async fn password_change_enforces_the_8_char_minimum() {
    let client = Client::new(&state().await);
    let admin = default_admin(&client).await;
    let res = admin
        .post(CHANGE, json!({"newPassword":&test_secret()[..7]}))
        .await;
    assert_eq!(res.status, 400);
    assert_eq!(
        res.json()["error"],
        "New password must be at least 8 characters."
    );
}

#[tokio::test]
async fn a_cross_origin_state_changing_request_is_refused() {
    let client = Client::new(&state().await);
    let res = client
        .raw(
            "POST",
            LOGIN,
            Some(&json!({"username":"admin","password":INITIAL_PASSWORD.as_str()}).to_string()),
            &[("origin", "https://evil.example")],
        )
        .await;
    assert_eq!(res.status, 403);
    assert_eq!(res.json()["error"], "Cross-origin request refused.");
}

#[tokio::test]
async fn a_same_origin_state_changing_request_passes_the_guard() {
    let client = Client::new(&state().await);
    let res = client
        .raw(
            "POST",
            LOGIN,
            Some(&json!({"username":"admin","password":INITIAL_PASSWORD.as_str()}).to_string()),
            &[("origin", "http://test.local")],
        )
        .await;
    assert_eq!(res.status, 200);
}

#[tokio::test]
async fn require_admin_denies_an_unauthenticated_request_when_the_auth_stack_ran() {
    let client = Client::new(&state().await);
    assert_eq!(client.get("/api/users").await.status, 401);
}

#[tokio::test]
async fn auth_me_reports_default_password_active_while_the_seeded_admin_is_unchanged() {
    let client = Client::new(&state().await);
    assert_eq!(client.get(ME).await.json()["defaultPasswordActive"], true);
    let admin = default_admin(&client).await;
    assert_eq!(
        admin
            .post(CHANGE, json!({"newPassword":PASSWORD.as_str()}))
            .await
            .status,
        200
    );
    assert_eq!(client.get(ME).await.json()["defaultPasswordActive"], false);
}

#[test]
fn limiter_doubles_caps_and_forgives_quiet_keys() {
    let mut limiter = crate::auth::LoginLimiter::default();
    let mut now = 1_000_000;
    for duration in [30, 60, 120, 240, 480, 900, 900] {
        for _ in 0..5 {
            limiter.fail("k".into(), now);
        }
        assert_eq!(limiter.retry_after("k", now + 1), Some(duration));
        now += duration * 1000;
        assert_eq!(limiter.retry_after("k", now), None);
    }
    now += 900_001;
    for _ in 0..5 {
        limiter.fail("k".into(), now);
    }
    assert_eq!(limiter.retry_after("k", now), Some(30));
}
