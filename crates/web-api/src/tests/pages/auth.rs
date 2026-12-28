use super::*;

fn credentials(username: &str, password: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("username", username)
        .append_pair("password", password)
        .finish()
}

fn password_form(password: &str, confirm: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("password", password)
        .append_pair("confirm", confirm)
        .finish()
}

#[tokio::test]
async fn sign_in_page_renders_for_visitors_and_skips_signed_in_users() {
    let state = dashboard().await;
    let page = Client::new(&state).get("/login").await;
    assert_eq!(page.status, 200);
    assert!(page.text.contains(r#"action="/login""#));

    let signed_in = Client::changed_admin(&state).get("/login").await;
    assert_eq!(signed_in.status, 303);
    assert_eq!(signed_in.headers[header::LOCATION], "/");
}

#[tokio::test]
async fn sign_in_form_rejects_wrong_password_and_keeps_the_username() {
    let state = dashboard().await;
    Client::changed_admin(&state);
    let res = Client::new(&state)
        .form("/login", &credentials("admin", "wrong-password"))
        .await;
    assert_eq!(res.status, 401);
    assert!(res.text.contains("Invalid username or password."));
    assert!(res.text.contains(r#"value="admin""#));
    assert!(!res.headers.contains_key(header::SET_COOKIE));
}

#[tokio::test]
async fn sign_in_form_opens_a_session_and_lands_on_meetings() {
    let state = dashboard().await;
    Client::changed_admin(&state);
    let anonymous = Client::new(&state);
    let res = anonymous
        .form("/login", &credentials(" admin ", &PASSWORD))
        .await;
    assert_eq!(res.status, 303);
    assert_eq!(res.headers[header::LOCATION], "/");
    assert_eq!(anonymous.session(&res).get("/").await.status, 200);
}

#[tokio::test]
async fn sign_in_form_shares_the_api_login_rate_limit() {
    let state = dashboard().await;
    Client::changed_admin(&state);
    let anonymous = Client::new(&state);
    for _ in 0..5 {
        assert_eq!(anonymous.login("admin", "wrong-password").await.status, 401);
    }
    let res = anonymous
        .form("/login", &credentials("admin", &PASSWORD))
        .await;
    assert_eq!(res.status, 429);
    assert!(res.headers.contains_key(header::RETRY_AFTER));
    assert!(res.text.contains("Too many failed login attempts."));
}

#[tokio::test]
async fn sign_out_ends_the_session() {
    let state = dashboard().await;
    let client = Client::changed_admin(&state);
    let res = client.form("/logout", "").await;
    assert_eq!(res.status, 303);
    assert_eq!(res.headers[header::LOCATION], "/login");
    assert!(
        res.headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .starts_with("parley_session=;")
    );
    assert_eq!(client.get("/").await.headers[header::LOCATION], "/login");
}

#[tokio::test]
async fn seeded_password_must_be_replaced_before_any_page() {
    let state = dashboard().await;
    let seeded = Client::new(&state).member(&state, 1);
    let res = seeded.get("/").await;
    assert_eq!(res.status, 303);
    assert_eq!(res.headers[header::LOCATION], "/password");

    let page = seeded.get("/password").await;
    assert_eq!(page.status, 200);
    assert!(page.text.contains("At least 8 characters"));
}

#[tokio::test]
async fn forced_password_change_validates_then_signs_in_again() {
    let state = dashboard().await;
    let seeded = Client::new(&state).member(&state, 1);

    let mismatch = seeded
        .form(
            "/password",
            &password_form("long-enough-1", "long-enough-2"),
        )
        .await;
    assert_eq!(mismatch.status, 400);
    assert!(mismatch.text.contains("Passwords do not match."));

    let short = seeded
        .form("/password", &password_form("short", "short"))
        .await;
    assert_eq!(short.status, 400);
    assert!(short.text.contains("at least 8 characters"));

    let res = seeded
        .form("/password", &password_form(&PASSWORD, &PASSWORD))
        .await;
    assert_eq!(res.status, 303);
    assert_eq!(res.headers[header::LOCATION], "/");
    assert_eq!(seeded.session(&res).get("/").await.status, 200);
    assert_eq!(seeded.get("/").await.headers[header::LOCATION], "/login");
}

#[tokio::test]
async fn password_page_is_only_for_seeded_passwords() {
    let state = dashboard().await;
    let res = Client::changed_admin(&state).get("/password").await;
    assert_eq!(res.status, 303);
    assert_eq!(res.headers[header::LOCATION], "/");
}

#[tokio::test]
async fn revoked_session_redirects_htmx_password_gate_without_swapping() {
    let state = dashboard().await;
    let seeded = Client::new(&state).member(&state, 1);
    let (_, token) = seeded.cookie.as_deref().unwrap().split_once('=').unwrap();
    state.store.delete_session(token).unwrap();
    let get = seeded
        .raw("GET", "/password", None, &[("hx-request", "true")])
        .await;
    let post = seeded
        .raw(
            "POST",
            "/password",
            Some("next=%2Faction-items"),
            &[FORM, ("hx-request", "true")],
        )
        .await;
    for (response, target) in [(get, "/login"), (post, "/login?next=%2Faction-items")] {
        assert_eq!(response.status, 204);
        assert_eq!(response.headers["hx-redirect"], target);
        assert!(response.text.is_empty());
    }
}

#[tokio::test]
async fn sign_in_resumes_the_requested_path_and_query() {
    let state = dashboard().await;
    Client::changed_admin(&state);
    let anonymous = Client::new(&state);
    let target = "/search?q=road%20map&limit=2";
    let gate = anonymous.get(target).await;
    let login = gate.headers[header::LOCATION].to_str().unwrap();
    assert_eq!(
        login,
        "/login?next=%2Fsearch%3Fq%3Droad%2520map%26limit%3D2"
    );

    let page = anonymous.get(login).await;
    assert_eq!(page.status, 200);
    assert!(
        page.text
            .contains(r#"name="next" value="/search?q=road%20map&#38;limit=2""#)
    );
    let form = format!(
        "{}&{}",
        credentials("admin", &PASSWORD),
        login.split_once('?').unwrap().1
    );
    let signed_in = anonymous.form("/login", &form).await;
    assert_eq!(signed_in.status, 303);
    assert_eq!(signed_in.headers[header::LOCATION], target);
    assert_eq!(anonymous.session(&signed_in).get(target).await.status, 200);
}

#[tokio::test]
async fn forced_password_change_keeps_deep_link_after_validation_errors() {
    let state = dashboard().await;
    let anonymous = Client::new(&state);
    let target = "/action-items?completed=1";
    let next = "next=%2Faction-items%3Fcompleted%3D1";
    let gate = anonymous.get(target).await;
    assert_eq!(gate.headers[header::LOCATION], format!("/login?{next}"));
    let sign_in = anonymous
        .form(
            "/login",
            &format!("{}&{next}", credentials("admin", &INITIAL_PASSWORD)),
        )
        .await;
    assert_eq!(sign_in.status, 303);
    let password = sign_in.headers[header::LOCATION].to_str().unwrap();
    assert_eq!(password, format!("/password?{next}"));
    let seeded = anonymous.session(&sign_in);
    let page = seeded.get(password).await;
    assert!(
        page.text
            .contains(r#"name="next" value="/action-items?completed=1""#)
    );

    let failed = seeded
        .form(
            "/password",
            &format!("{}&{next}", password_form("mismatch", &PASSWORD)),
        )
        .await;
    assert_eq!(failed.status, 400);
    assert!(
        failed
            .text
            .contains(r#"name="next" value="/action-items?completed=1""#)
    );

    let changed = seeded
        .form(
            "/password",
            &format!("{}&{next}", password_form(&PASSWORD, &PASSWORD)),
        )
        .await;
    assert_eq!(changed.status, 303);
    assert_eq!(changed.headers[header::LOCATION], target);
    assert_eq!(seeded.session(&changed).get(target).await.status, 200);
}

#[tokio::test]
async fn sign_in_and_password_forms_reject_offsite_return_paths() {
    let state = dashboard().await;
    let seeded = Client::new(&state).member(&state, 1);
    let changed = seeded
        .form(
            "/password",
            &format!(
                "{}&next=%2F%5Cother.example",
                password_form(&PASSWORD, &PASSWORD)
            ),
        )
        .await;
    assert_eq!(changed.headers[header::LOCATION], "/");
    let signed_in = Client::new(&state)
        .form(
            "/login",
            &format!(
                "{}&next=%2F%2Fother.example",
                credentials("admin", &PASSWORD)
            ),
        )
        .await;
    assert_eq!(signed_in.headers[header::LOCATION], "/");
}

#[tokio::test]
async fn shell_offers_sign_out() {
    let state = dashboard().await;
    let page = Client::changed_admin(&state).get("/").await;
    assert!(page.text.contains(r#"action="/logout""#));
}
