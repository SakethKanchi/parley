use super::*;

const FORM: (&str, &str) = ("content-type", "application/x-www-form-urlencoded");

async fn dashboard() -> AppState {
    let mut state = state().await;
    state.dashboard_next = true;
    state.store.upsert_guild("g1", Some("Avengers")).unwrap();
    state.store.upsert_guild("g2", Some("Defenders")).unwrap();
    state
}

fn stylesheet(html: &str) -> &str {
    let start = html.find("/static/app.").expect("stylesheet link");
    let end = start + html[start..].find('"').unwrap();
    &html[start..end]
}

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
