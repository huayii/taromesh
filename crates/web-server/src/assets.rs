//! 嵌入前端静态文件，并为 SPA 的前端 History 路由提供统一的 index.html。

use axum::{
    http::{header, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use rust_embed::Embed;

// `web/dist` 是前端构建产物（.gitignore），CI/纯后端构建可能不存在。
#[derive(Embed)]
#[folder = "../../web/dist"]
#[allow_missing = "true"]
pub struct WebAssets;

/// `/api/v1/policy` 之外的路径都落到这里：
pub async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let requested_path = if path.is_empty() { "index.html" } else { path };

    match WebAssets::get(requested_path) {
        Some(file) => file_response(requested_path, file),
        None => match WebAssets::get("index.html") {
            Some(index) => file_response("index.html", index),
            None => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "嵌入的 web/dist/index.html 不存在",
            )
                .into_response(),
        },
    }
}

fn file_response(path: &str, file: rust_embed::EmbeddedFile) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    ([(header::CONTENT_TYPE, mime.as_ref())], file.data.to_vec()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_route_falls_back_to_index() -> Result<(), Box<dyn std::error::Error>> {
        // 纯后端构建（未跑前端 build）时没有可嵌入的 index.html：
        if WebAssets::get("index.html").is_none() {
            return Ok(());
        }
        let response = static_handler("/dashboard/session".parse()?).await;
        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok());
        assert_eq!(content_type, Some("text/html"));
        Ok(())
    }
}
