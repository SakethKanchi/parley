use super::*;

fn fields(values: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(values)
        .finish()
}

async fn hx_form(client: &Client, path: &str, values: &[(&str, &str)]) -> TestResponse {
    client
        .raw(
            "POST",
            path,
            Some(&fields(values)),
            &[FORM, ("hx-request", "true")],
        )
        .await
}

fn control<'a>(html: &'a str, id: &str) -> &'a str {
    html.split_once(&format!(r#"id="{id}""#))
        .unwrap()
        .1
        .split_once('>')
        .unwrap()
        .0
}

fn assert_invalid(html: &str, field: &str, error: &str) {
    let input = control(html, field);
    assert!(input.contains(r#"aria-invalid="true""#));
    let description = input.split_once(r#"aria-describedby=""#).unwrap().1;
    assert!(
        description
            .split('"')
            .next()
            .unwrap()
            .split_whitespace()
            .any(|id| id == error)
    );
    assert!(html.contains(&format!(r#"id="{error}""#)));
}

#[tokio::test]
async fn signed_out_account_redirects_to_login() {
    let state = dashboard().await;
    let response = Client::new(&state).get("/account").await;
    assert_eq!(response.status, 303);
    assert_eq!(response.headers[header::LOCATION], "/login?next=%2Faccount");
}

#[tokio::test]
async fn own_password_requires_current_match_and_eight_characters_then_rotates_sessions() {
    let state = dashboard().await;
    let id = member(&state, "reader", &PASSWORD, false);
    let client = Client::new(&state).member(&state, id);
    let other = Client::new(&state).member(&state, id);
    let next = test_secret();
    let short = test_secret()[..7].to_owned();
    for (current, password, confirm, message, field) in [
        (
            "wrong",
            next.as_str(),
            next.as_str(),
            "Current password is incorrect.",
            "own-current",
        ),
        (
            PASSWORD.as_str(),
            next.as_str(),
            "mismatch",
            "Passwords do not match.",
            "own-confirm",
        ),
        (
            PASSWORD.as_str(),
            short.as_str(),
            short.as_str(),
            "at least 8 characters",
            "own-new",
        ),
    ] {
        let response = client
            .form(
                "/account/password",
                &fields(&[
                    ("current", current),
                    ("password", password),
                    ("confirm", confirm),
                ]),
            )
            .await;
        assert_eq!(response.status, 400);
        assert!(response.text.contains(message));
        assert_invalid(&response.text, field, "own-password-error");
        assert_eq!(response.text.matches(r#"aria-invalid="true""#).count(), 1);
        assert!(!response.headers.contains_key(header::SET_COOKIE));
        assert!(!response.text.contains(&next) && !response.text.contains(PASSWORD.as_str()));
    }
    let response = client
        .form(
            "/account/password",
            &fields(&[
                ("current", &PASSWORD),
                ("password", &next),
                ("confirm", &next),
            ]),
        )
        .await;
    assert_eq!(response.status, 303);
    assert_ne!(client.cookie.as_deref(), Some(response.cookie().as_str()));
    let page = client
        .session(&response)
        .get(response.headers[header::LOCATION].to_str().unwrap())
        .await;
    assert!(page.text.contains("Password updated."));
    for revoked in [&client, &other] {
        assert_eq!(
            revoked.get("/account").await.headers[header::LOCATION],
            "/login?next=%2Faccount"
        );
    }
    assert!(state.store.authenticate("reader", &next).unwrap().is_some());
    assert!(
        state
            .store
            .authenticate("reader", &PASSWORD)
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn htmx_password_change_returns_feedback_fragment_and_rotates_session() {
    let state = dashboard().await;
    let id = member(&state, "reader", &PASSWORD, false);
    let client = Client::new(&state).member(&state, id);
    let next = test_secret();
    let response = hx_form(
        &client,
        "/account/password",
        &[
            ("current", &PASSWORD),
            ("password", &next),
            ("confirm", &next),
        ],
    )
    .await;
    assert_eq!(response.status, 200);
    assert!(response.text.contains(r#"id="own-password""#));
    assert!(response.text.contains("Password updated."));
    assert!(!response.text.contains("<html") && !response.text.contains(&next));
    assert_ne!(client.cookie.as_deref(), Some(response.cookie().as_str()));
    assert_eq!(client.session(&response).get("/account").await.status, 200);
    assert_eq!(
        client.get("/account").await.headers[header::LOCATION],
        "/login?next=%2Faccount"
    );
}

#[tokio::test]
async fn add_user_errors_keep_non_secret_fields_for_both_submission_modes() {
    let state = dashboard().await;
    let admin = Client::changed_admin(&state);
    let short = test_secret()[..7].to_owned();
    let values = [
        ("username", "reader"),
        ("email", "reader@example.net"),
        ("password", short.as_str()),
        ("admin", "on"),
    ];
    for htmx in [false, true] {
        let response = if htmx {
            hx_form(&admin, "/account/users", &values).await
        } else {
            admin.form("/account/users", &fields(&values)).await
        };
        assert_eq!(response.status, 400);
        assert!(control(&response.text, "add-name").contains(r#"value="reader""#));
        assert!(control(&response.text, "add-email").contains(r#"value="reader@example.net""#));
        let checkbox = response.text.split_once(r#"name="admin""#).unwrap().1;
        assert!(checkbox.split_once('>').unwrap().0.contains(" checked"));
        assert_invalid(&response.text, "add-password", "add-user-error");
        assert!(!response.text.contains(&short));
    }

    member(&state, "reader", &PASSWORD, false);
    let response = hx_form(
        &admin,
        "/account/users",
        &[("username", "reader"), ("password", &PASSWORD)],
    )
    .await;
    assert_eq!(response.status, 409);
    assert_invalid(&response.text, "add-name", "add-user-error");
    assert!(!response.text.contains(PASSWORD.as_str()));
}

#[tokio::test]
async fn admin_can_add_change_role_reset_and_confirm_delete() {
    let state = dashboard().await;
    let admin = Client::changed_admin(&state);
    let short_password = test_secret()[..7].to_owned();
    let short = hx_form(
        &admin,
        "/account/users",
        &[("username", "reader"), ("password", &short_password)],
    )
    .await;
    assert_eq!(short.status, 400);
    assert!(short.text.contains("at least 8 characters"));
    let added = hx_form(
        &admin,
        "/account/users",
        &[
            ("username", "reader"),
            ("email", "reader@example.net"),
            ("password", &PASSWORD),
            ("admin", "on"),
        ],
    )
    .await;
    assert_eq!(added.status, 200);
    assert!(added.text.contains("User added.") && added.text.contains("reader@example.net"));
    assert!(
        added
            .text
            .contains(r#"<table aria-labelledby="users-heading""#)
    );
    let reader = state
        .store
        .authenticate("reader", &PASSWORD)
        .unwrap()
        .unwrap();
    assert!(reader.is_admin);
    let path = format!("/account/users/{}", reader.id);
    let client = Client::new(&state).member(&state, reader.id);
    for (role, is_admin, message) in [
        ("member", false, "Administrator access removed."),
        ("admin", true, "Administrator access granted."),
    ] {
        let response = hx_form(&admin, &format!("{path}/role"), &[("role", role)]).await;
        assert_eq!(response.status, 200);
        assert!(response.text.contains(message));
        assert_eq!(
            state.store.get_user(reader.id).unwrap().unwrap().is_admin,
            is_admin
        );
    }
    let next = test_secret();
    let short_reset = hx_form(
        &admin,
        &format!("{path}/password"),
        &[("password", &short_password)],
    )
    .await;
    assert_eq!(short_reset.status, 400);
    assert_invalid(
        &short_reset.text,
        &format!("reset-password-{}", reader.id),
        &format!("user-error-{}", reader.id),
    );
    let reset = hx_form(&admin, &format!("{path}/password"), &[("password", &next)]).await;
    assert_eq!(reset.status, 200);
    assert!(reset.text.contains("Password reset."));
    assert!(!reset.text.contains(&next));
    let updated = state.store.authenticate("reader", &next).unwrap().unwrap();
    assert!(!updated.must_change_password);
    let renewed = Client::new(&state).member(&state, updated.id);
    assert_eq!(
        client.get("/account").await.headers[header::LOCATION],
        "/login?next=%2Faccount"
    );

    assert_eq!(admin.form(&format!("{path}/delete"), "").await.status, 400);
    assert!(state.store.get_user(reader.id).unwrap().is_some());
    let confirm = admin
        .get(&format!("/account?manage=delete&id={}", reader.id))
        .await;
    assert_eq!(confirm.status, 200);
    assert!(confirm.text.contains("Delete reader?"));
    let deleted = hx_form(&admin, &format!("{path}/delete"), &[("confirm", "yes")]).await;
    assert_eq!(deleted.status, 200);
    assert!(deleted.text.contains("User deleted."));
    assert!(state.store.get_user(reader.id).unwrap().is_none());
    assert_eq!(
        renewed.get("/account").await.headers[header::LOCATION],
        "/login?next=%2Faccount"
    );
}

#[tokio::test]
async fn admin_cannot_demote_the_last_admin_or_demote_or_delete_self() {
    let state = dashboard().await;
    let admin = Client::changed_admin(&state);
    let page = admin.get("/account").await;
    assert!(page.text.contains("(you)"));
    for action in ["role", "password", "delete"] {
        assert!(!page.text.contains(&format!("/account/users/1/{action}")));
    }
    let last = hx_form(&admin, "/account/users/1/role", &[("role", "member")]).await;
    assert_eq!(last.status, 400);
    assert!(last.text.contains("Cannot remove the last admin."));
    member(&state, "second-admin", &PASSWORD, true);
    let demote = hx_form(&admin, "/account/users/1/role", &[("role", "member")]).await;
    assert_eq!(demote.status, 400);
    assert!(
        demote
            .text
            .contains("You cannot remove your own administrator access.")
    );
    let delete = hx_form(&admin, "/account/users/1/delete", &[("confirm", "yes")]).await;
    assert_eq!(delete.status, 400);
    assert!(delete.text.contains("You cannot delete your own account."));
    assert!(state.store.get_user(1).unwrap().unwrap().is_admin);
}

#[tokio::test]
async fn members_see_only_their_password_form_and_cannot_manage_users() {
    let state = dashboard().await;
    let id = member(&state, "reader", &PASSWORD, false);
    let reader = Client::new(&state).member(&state, id);
    let page = reader.get("/account?manage=add").await;
    assert_eq!(page.status, 200);
    assert!(page.text.contains("Update password"));
    assert!(!page.text.contains("Add user") && !page.text.contains("/account/users"));
    for path in [
        "/account/users",
        "/account/users/1/role",
        "/account/users/1/password",
        "/account/users/1/delete",
    ] {
        assert_eq!(reader.form(path, "").await.status, 403);
    }
}
