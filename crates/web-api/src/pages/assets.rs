//! Embedded static files, served under a content hash so browsers can cache them forever.

use std::sync::LazyLock;

use axum::{
    Router,
    extract::Path,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};

use crate::AppState;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/static/{file}", get(static_asset))
}

struct Asset {
    url: String,
    mime: &'static str,
    bytes: &'static [u8],
}

macro_rules! asset {
    ($name:literal, $mime:literal) => {
        (
            $name,
            $mime,
            include_bytes!(concat!("../../assets/", $name)) as &[u8],
        )
    };
}

static ASSETS: LazyLock<Vec<(&str, Asset)>> = LazyLock::new(|| {
    [
        asset!("app.css", "text/css; charset=utf-8"),
        asset!("htmx.min.js", "text/javascript; charset=utf-8"),
        asset!("hx-sse.min.js", "text/javascript; charset=utf-8"),
        asset!("settings.js", "text/javascript; charset=utf-8"),
        asset!("icon.svg", "image/svg+xml"),
        asset!("Barlow-Regular.woff2", "font/woff2"),
        asset!("Barlow-Medium.woff2", "font/woff2"),
        asset!("Barlow-SemiBold.woff2", "font/woff2"),
        asset!("BarlowCondensed-SemiBold.woff2", "font/woff2"),
    ]
    .into_iter()
    .map(|(name, mime, bytes)| {
        let (stem, ext) = name.rsplit_once('.').unwrap();
        let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        let url = format!("/static/{stem}.{hash:016x}.{ext}");
        (name, Asset { url, mime, bytes })
    })
    .collect()
});

/// The hashed URL of an embedded file; templates call `crate::pages::asset("app.css")`.
pub(crate) fn asset(name: &str) -> &'static str {
    let (_, asset) = ASSETS
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("no embedded asset named {name}"));
    &asset.url
}

async fn static_asset(Path(file): Path<String>) -> Response {
    let Some((_, asset)) = ASSETS
        .iter()
        .find(|(_, a)| a.url.strip_prefix("/static/") == Some(file.as_str()))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, asset.mime),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        asset.bytes,
    )
        .into_response()
}
