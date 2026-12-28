mod common;

use std::{
    io,
    sync::{Arc, Mutex},
};

use common::{GEMINI_KEY, OPENAI_KEY, OPENCODE_KEY, OPENROUTER_KEY, Reply, Server, configure};
use summarizers::{
    CatalogOptions, CatalogSource, Config, Error, OpenAi, Summarizer, describe_summarizer_error,
    get_summarizer, list_models,
};

fn keys() -> [&'static str; 4] {
    [
        GEMINI_KEY.as_str(),
        OPENAI_KEY.as_str(),
        OPENCODE_KEY.as_str(),
        OPENROUTER_KEY.as_str(),
    ]
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn assert_redacted(text: &str) {
    assert!(
        keys().iter().all(|key| !text.contains(key)),
        "output exposed a fake provider key"
    );
}

fn check_error(error: &Error) {
    assert_eq!(error.status, Some(401));
    assert_eq!(error.message.matches("[redacted]").count(), keys().len());
    assert_redacted(&error.message);
    assert_redacted(&error.to_string());
    assert_redacted(&format!("{error:?}"));
    assert_redacted(&describe_summarizer_error(error, "gemini"));
}

#[test]
fn unauthorized_provider_cannot_leak_configured_keys() {
    let capture = Log::default();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .with_writer({
            let capture = capture.clone();
            move || capture.clone()
        })
        .finish();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tracing::subscriber::with_default(subscriber, || {
        runtime.block_on(async {
            let body = format!("Invalid key. Echo: {}", keys().join(", "));
            let server = Server::start(move |_, _| Reply::text(401, body.clone())).await;
            let env = server.env();
            let cfg = Config {
                summarizer_fallback_provider: Some("openai".into()),
                summarizer_fallback_model: Some("gpt-test".into()),
                ..configure("gemini", "gemini-test")
            };
            let adapter = get_summarizer(&cfg, &env).unwrap();
            let error = adapter.ask("q").await.unwrap_err();
            check_error(&error);
            check_error(error.primary_error.as_ref().unwrap());
            let user_message = error.user_message.as_deref().unwrap();
            assert!(user_message.starts_with("Both summarizers failed."));
            assert!(user_message.contains("[redacted]"));
            assert_redacted(user_message);

            let catalog = list_models(
                "gemini",
                &env,
                CatalogOptions {
                    refresh: true,
                    ..CatalogOptions::default()
                },
            )
            .await;
            assert_eq!(catalog.source, CatalogSource::Curated);
            assert!(catalog.error.as_deref().unwrap().contains("[redacted]"));
            assert_redacted(&serde_json::to_string(&catalog).unwrap());
            for debug in [
                format!("{env:?}"),
                format!("{:?}", env.gemini),
                format!("{adapter:?}"),
                format!("{:?}", OpenAi::new(Some("gpt-test"), &env).unwrap()),
            ] {
                assert!(debug.contains("[redacted]"));
                assert_redacted(&debug);
            }
            let calls = server.calls();
            assert_eq!(calls.len(), 3);
            for call in &calls {
                assert_redacted(&call.uri.to_string());
            }
            assert!(calls[0].headers["x-goog-api-key"] == GEMINI_KEY.as_str());
            assert!(calls[2].headers["x-goog-api-key"] == GEMINI_KEY.as_str());
        })
    });
    let logs = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("[summarizer] gemini:gemini-test failed"));
    for line in logs.lines() {
        assert_redacted(line);
    }
}

#[tokio::test]
async fn transport_error_drops_url_in_display_and_debug() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accept = tokio::spawn(async move { drop(listener.accept().await.unwrap()) });
    let mut env = summarizers::Env::default();
    env.openai.base_url = format!("http://127.0.0.1:{port}/private-route");
    env.openai.api_key = Some(OPENAI_KEY.to_string());
    let error = OpenAi::new(Some("gpt-test"), &env)
        .unwrap()
        .ask("q")
        .await
        .unwrap_err();
    accept.await.unwrap();
    for output in [error.to_string(), format!("{error:?}")] {
        assert!(!output.contains("private-route"));
        assert_redacted(&output);
    }
}

#[tokio::test]
async fn gemini_does_not_forward_key_to_a_redirected_origin() {
    let destination = Server::start(|_, _| Reply::text(401, "unexpected")).await;
    let location = format!("{}/redirected", destination.url);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1beta", listener.local_addr().unwrap());
    let redirect = axum::Router::new()
        .fallback(move || async move { axum::response::Redirect::temporary(&location) });
    let redirect = tokio::spawn(async move { axum::serve(listener, redirect).await.unwrap() });

    let mut env = destination.env();
    env.gemini.base_url = base;
    let error = summarizers::Gemini::new(Some("gemini-test"), &env)
        .unwrap()
        .ask("q")
        .await
        .unwrap_err();
    redirect.abort();
    assert_eq!(error.status, Some(307));
    assert!(destination.calls().is_empty());
}
