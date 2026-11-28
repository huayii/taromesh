//! 内嵌 client-gui 的预构建 SPA，并为前端 History 路由兜底 `index.html`。

use axum::{
    http::{header, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use rust_embed::Embed;

#[derive(Embed)]
#[folder = "../../client-gui/ui-dist"]
#[allow_missing = "true"]
pub struct WebAssets;

pub async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let requested = if path.is_empty() { "index.html" } else { path };
    match WebAssets::get(requested) {
        Some(file) => file_response(requested, file),
        None => match WebAssets::get("index.html") {
            Some(index) => file_response("index.html", index),
            None => (
                StatusCode::SERVICE_UNAVAILABLE,
                common::i18n::tr("Admin UI is not built: client-gui/ui-dist is missing"),
            )
                .into_response(),
        },
    }
}

fn file_response(path: &str, file: rust_embed::EmbeddedFile) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    ([(header::CONTENT_TYPE, mime.as_ref())], file.data.to_vec()).into_response()
}
