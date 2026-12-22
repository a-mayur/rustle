//! The web UI, built from `web/` with Vite and embedded in the binary.

use axum::Router;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;

// A "couldn't read" error here means the UI is not built: run `npm ci && npm run build` in web/.
const HTML: &[u8] = include_bytes!("../../../web/dist/index.html");
const JS: &[u8] = include_bytes!("../../../web/dist/app.js");
const CSS: &[u8] = include_bytes!("../../../web/dist/app.css");

fn file(content_type: &'static str, body: &'static [u8]) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'self'; style-src 'self'; img-src data:; \
                 connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        body,
    )
}

pub fn router() -> Router {
    Router::new()
        .route(
            "/",
            get(|| async { file("text/html; charset=utf-8", HTML) }),
        )
        .route(
            "/app.js",
            get(|| async { file("text/javascript; charset=utf-8", JS) }),
        )
        .route(
            "/app.css",
            get(|| async { file("text/css; charset=utf-8", CSS) }),
        )
}
