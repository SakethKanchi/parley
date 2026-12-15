use super::*;

#[tokio::test]
async fn dashboard_pages_stay_off_without_the_flag() {
    let state = state().await;
    let res = Client::changed_admin(&state).get("/").await;
    assert_eq!(res.status, 404);
}

#[tokio::test]
async fn signed_out_dashboard_page_redirects_to_login() {
    let state = dashboard().await;
    let res = Client::new(&state).get("/").await;
    assert_eq!(res.status, 303);
    assert_eq!(res.headers[header::LOCATION], "/login");
}

#[tokio::test]
async fn revoked_session_redirects_htmx_get_and_posts_without_swapping() {
    let state = dashboard().await;
    let client = Client::changed_admin(&state);
    let (_, token) = client.cookie.as_deref().unwrap().split_once('=').unwrap();
    state.store.delete_session(token).unwrap();

    let filter = client
        .raw("GET", "/?channel=c1", None, &[("hx-request", "true")])
        .await;
    let stop = client
        .raw(
            "POST",
            "/live/stop",
            Some("guild=g1&channel=c1"),
            &[FORM, ("hx-request", "true")],
        )
        .await;
    let switch = client
        .raw(
            "POST",
            "/guild",
            Some("guild=g2&next=%2F"),
            &[FORM, ("hx-request", "true")],
        )
        .await;
    for (response, target) in [
        (filter, "/login?next=%2F%3Fchannel%3Dc1"),
        (stop, "/login"),
        (switch, "/login"),
    ] {
        assert_eq!(response.status, 204);
        assert_eq!(response.headers["hx-redirect"], target);
        assert!(!response.headers.contains_key(header::LOCATION));
        assert!(response.text.is_empty());
    }
}

#[tokio::test]
async fn seeded_session_redirects_htmx_to_full_password_page() {
    let state = dashboard().await;
    let seeded = Client::new(&state).member(&state, 1);
    let response = seeded
        .raw("GET", "/action-items", None, &[("hx-request", "true")])
        .await;
    assert_eq!(response.status, 204);
    assert_eq!(
        response.headers["hx-redirect"],
        "/password?next=%2Faction-items"
    );
    assert!(response.text.is_empty());
}

#[tokio::test]
async fn dashboard_shell_lists_servers_and_marks_the_current_page() {
    let state = dashboard().await;
    let res = Client::changed_admin(&state).get("/").await;
    assert_eq!(res.status, 200);
    assert_eq!(
        res.headers[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    assert!(res.text.contains("Avengers") && res.text.contains("Defenders"));
    assert!(res.text.contains(r#"href="/" aria-current="page""#));
    assert!(res.text.contains(r#"href="/settings""#));
}

#[tokio::test]
async fn dashboard_shell_offers_a_mobile_navigation_control() {
    let state = dashboard().await;
    let page = Client::changed_admin(&state).get("/").await;
    assert!(page.text.contains(r#"popovertarget="dashboard-menu""#));
    assert!(page.text.contains(r#"id="dashboard-menu""#));
    assert!(page.text.contains(r#"<nav aria-label="Primary""#));
}

#[tokio::test]
async fn dashboard_unknown_paths_return_the_signed_in_not_found_page() {
    let state = dashboard().await;
    std::fs::create_dir_all(&state.dist).unwrap();
    std::fs::write(state.dist.join("index.html"), "Legacy dashboard").unwrap();
    let page = Client::changed_admin(&state).get("/reports/missing").await;
    assert_eq!(page.status, 404);
    assert_eq!(
        page.headers[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    assert!(page.text.contains("<title>Page not found · Parley</title>"));
    assert!(page.text.contains(">Page not found</h1>"));
    assert!(page.text.contains("/reports/missing"));
    assert_eq!(page.headers[header::CACHE_CONTROL], "no-store");
    assert!(page.text.contains(r#"<nav aria-label="Primary""#));
    assert!(!page.text.contains("Legacy dashboard"));
}

#[tokio::test]
async fn dashboard_unknown_paths_return_a_bare_not_found_page_when_signed_out() {
    let state = dashboard().await;
    let page = Client::new(&state).get("/reports/missing").await;
    assert_eq!(page.status, 404);
    assert_eq!(
        page.headers[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    assert!(page.text.contains("<title>Page not found · Parley</title>"));
    assert!(page.text.contains("/reports/missing"));
    assert!(!page.text.contains(r#"<nav aria-label="Primary""#));
}

#[tokio::test]
async fn dashboard_does_not_change_the_unknown_api_path_response() {
    let state = dashboard().await;
    let api = Client::changed_admin(&state).get("/api/unknown").await;
    assert_eq!(api.status, 404);
    assert_eq!(
        api.headers[header::CONTENT_TYPE],
        "application/json; charset=utf-8"
    );
    assert_eq!(api.text, r#"{"error":"Not Found"}"#);
    assert_eq!(Client::new(&state).get("/api/unknown").await.status, 401);
}

#[tokio::test]
async fn back_and_forward_reload_full_pages_instead_of_htmx_fragments() {
    let state = dashboard().await;
    let page = Client::changed_admin(&state).get("/").await;
    assert!(
        page.text
            .contains(r#"<meta name="htmx-config" content='{"history":"reload"}'>"#)
    );
}

#[tokio::test]
async fn members_do_not_see_the_settings_link() {
    let state = dashboard().await;
    let id = member(&state, "reader", &PASSWORD, false);
    let res = Client::new(&state).member(&state, id).get("/").await;
    assert_eq!(res.status, 200);
    assert!(!res.text.contains(r#"href="/settings""#));
}

#[tokio::test]
async fn dashboard_assets_use_hashed_names_and_long_caching() {
    let state = dashboard().await;
    let page = Client::changed_admin(&state).get("/").await;
    let anonymous = Client::new(&state);

    let css = anonymous.get(stylesheet(&page.text)).await;
    assert_eq!(css.status, 200);
    assert_eq!(css.headers[header::CONTENT_TYPE], "text/css; charset=utf-8");
    assert_eq!(
        css.headers[header::CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    assert!(css.text.contains("--color-accent"));

    assert_eq!(anonymous.get("/static/app.0000.css").await.status, 404);
}

#[tokio::test]
async fn switching_server_remembers_it_and_returns_to_the_page() {
    let state = dashboard().await;
    let mut client = Client::changed_admin(&state);
    let res = client
        .raw("POST", "/guild", Some("guild=g2&next=%2Fsearch"), &[FORM])
        .await;
    assert_eq!(res.status, 303);
    assert_eq!(res.headers[header::LOCATION], "/search");
    let guild = res.cookie();
    assert_eq!(guild, "parley_guild=g2");

    client.cookie = Some(format!("{}; {guild}", client.cookie.unwrap()));
    let page = client.get("/").await;
    assert!(page.text.contains(r#"aria-current="true">Defenders<"#));
}

#[tokio::test]
async fn server_switch_ignores_unknown_servers_and_offsite_targets() {
    let state = dashboard().await;
    let client = Client::changed_admin(&state);
    for next in [
        "%2F%2Fevil.example",
        "%2F%5Cevil.example",
        "%2Fa%0Ab",
        "https://evil.example",
    ] {
        let body = format!("guild=nope&next={next}");
        let res = client.raw("POST", "/guild", Some(&body), &[FORM]).await;
        assert_eq!(res.status, 303, "{next}");
        assert_eq!(res.headers[header::LOCATION], "/", "{next}");
        assert!(!res.headers.contains_key(header::SET_COOKIE), "{next}");
    }
}

#[tokio::test]
async fn server_switch_refuses_cross_origin_posts() {
    let state = dashboard().await;
    let res = Client::changed_admin(&state)
        .raw(
            "POST",
            "/guild",
            Some("guild=g2&next=%2F"),
            &[FORM, ("origin", "http://evil.example")],
        )
        .await;
    assert_eq!(res.status, 403);
}
