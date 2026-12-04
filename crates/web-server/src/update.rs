//! 自动更新制品清单与下载（web-server 侧）。

use common::i18n::{tf, tr};
use std::collections::HashMap;
use std::path::{Path as StdPath, PathBuf};

use axum::{
    body::Body,
    extract::{Multipart, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use sha2::{Digest, Sha256};
use tracing::{info, warn};

use crate::AppState;
use shared_control::models::{NewUpdateArtifact, UpdateArtifactRow};

/// 允许的制品平台。
const PLATFORMS: &[&str] = &["windows", "linux", "macos", "android", "ios", "openwrt"];

/// 更新检查限流：每调用方每分钟、全局每分钟。
pub const CHECK_PER_CALLER_PER_MIN: u32 = 30;
pub const CHECK_GLOBAL_PER_MIN: u32 = 3000;
/// 下载限流：下载是重请求，配额比检查更松但仍有全局上限。
pub const DOWNLOAD_PER_CALLER_PER_MIN: u32 = 30;
pub const DOWNLOAD_GLOBAL_PER_MIN: u32 = 600;

/// 单次上传上限（1 GiB）：防止误操作把磁盘写满。
const MAX_ARTIFACT_BYTES: u64 = 1024 * 1024 * 1024;

/// 更新制品服务配置（env 驱动）。
#[derive(Debug, Clone)]
pub struct UpdateService {
    /// 本地制品根目录（`url_type=local`）。
    pub artifact_dir: PathBuf,
    /// 可选 CDN/反代前缀：非空时给本地下载 URL 加前缀。
    pub external_base_url: String,
    /// 缺省发布通道。
    pub default_channel: String,
}

impl UpdateService {
    pub fn from_env() -> Self {
        let artifact_dir = std::env::var("TAROMESH_UPDATE_ARTIFACT_DIR")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("./artifacts/update"));
        let external_base_url = std::env::var("TAROMESH_UPDATE_EXTERNAL_BASE_URL")
            .unwrap_or_default()
            .trim()
            .trim_end_matches('/')
            .to_owned();
        let default_channel = std::env::var("TAROMESH_UPDATE_CHANNEL")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "stable".to_owned());
        Self {
            artifact_dir,
            external_base_url,
            default_channel,
        }
    }
}

// ────────────────────────── 公开：检查 + 下载 ──────────────────────────

#[derive(Debug, serde::Deserialize)]
pub struct CheckParams {
    pub platform: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub current_version: Option<String>,
}

#[derive(Debug, Default, serde::Serialize)]
struct CheckView {
    update_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    latest_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version_code: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
}

/// `GET /api/v1/update/check`。
pub async fn update_check(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Query(params): Query<CheckParams>,
) -> Response {
    if let Some(retry) = crate::throttled(
        &state.update_check_limits,
        &state.update_check_global_limits,
        &headers,
        connect,
    ) {
        return crate::ratelimit::too_many_requests(retry);
    }
    let platform = params.platform.trim().to_ascii_lowercase();
    if !PLATFORMS.contains(&platform.as_str()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"message": tr("Unsupported platform")})),
        )
            .into_response();
    }
    let channel = params
        .channel
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&state.update.default_channel)
        .to_owned();
    let arch = params.arch.trim().to_owned();

    // 精确 arch 优先；拿不到再回退通用（arch=""）。
    let mut rows = match state.db.published_updates(&platform, &arch, &channel).await {
        Ok(rows) => rows,
        Err(error) => {
            warn!(%error, "读取更新制品失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"message": tr("Internal error")})),
            )
                .into_response();
        }
    };
    if rows.is_empty() && !arch.is_empty() {
        rows = state
            .db
            .published_updates(&platform, "", &channel)
            .await
            .unwrap_or_default();
    }
    // 选出版本最大的那行。
    let latest = rows
        .into_iter()
        .max_by(|a, b| common::version_compare(&a.version, &b.version));

    let Some(latest) = latest else {
        return Json(CheckView::default()).into_response();
    };

    // 已有版本不低于最新 → 无需更新。
    if let Some(current) = params
        .current_version
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if common::version_compare(current, &latest.version) != std::cmp::Ordering::Less {
            return Json(CheckView::default()).into_response();
        }
    }

    let url = download_url(&state.update, &latest, &channel);
    Json(CheckView {
        update_available: true,
        latest_version: Some(latest.version.clone()),
        min_version: Some(latest.min_version.clone()).filter(|v| !v.is_empty()),
        version_code: Some(latest.version_code),
        url_type: Some(latest.url_type.clone()),
        url: Some(url),
        sha256: Some(latest.sha256.clone()),
        size: Some(latest.size),
        notes: Some(latest.notes.clone()).filter(|v| !v.is_empty()),
    })
    .into_response()
}

/// 计算下载 URL：external 用库里的绝对地址；local 拼接服务器相对路径
fn download_url(service: &UpdateService, row: &UpdateArtifactRow, channel: &str) -> String {
    if row.is_external() {
        return row.url.clone();
    }
    let _ = channel;
    let path = format!(
        "/api/v1/update/download/{}/{}/{}",
        row.platform, row.arch, row.version
    );
    if service.external_base_url.is_empty() {
        path
    } else {
        format!("{}{}", service.external_base_url, path)
    }
}

/// `GET /api/v1/update/download/:platform/:arch/:version`。
pub async fn update_download(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Path((platform, arch, version)): Path<(String, String, String)>,
) -> Response {
    if let Some(retry) = crate::throttled(
        &state.update_download_limits,
        &state.update_download_global_limits,
        &headers,
        connect,
    ) {
        return crate::ratelimit::too_many_requests(retry);
    }
    let platform = platform.trim().to_ascii_lowercase();
    if !PLATFORMS.contains(&platform.as_str()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let row = match state
        .db
        .get_published_update_by_version(&platform, arch.trim(), version.trim())
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            warn!(%error, "读取更新制品失败");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    if row.is_external() {
        // 外部托管的制品不走本端点。
        return StatusCode::NOT_FOUND.into_response();
    }
    serve_local_file(&state.update, &row, &headers).await
}

/// 打开本地文件并流式回写，支持单段 `Range` 续传。
async fn serve_local_file(
    service: &UpdateService,
    row: &UpdateArtifactRow,
    headers: &HeaderMap,
) -> Response {
    let Some(path) = resolve_local_path(&service.artifact_dir, &row.file_name) else {
        warn!(file = %row.file_name, "更新制品路径非法或越界");
        return StatusCode::NOT_FOUND.into_response();
    };
    let meta = match tokio::fs::metadata(&path).await {
        Ok(meta) => meta,
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    let total = meta.len();
    let base_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact.bin")
        .to_owned();

    // 解析单段 Range。
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| parse_range(v, total));

    let (status, start, end) = match range {
        Some((start, end)) => (StatusCode::PARTIAL_CONTENT, start, end),
        None => (StatusCode::OK, 0, total.saturating_sub(1)),
    };
    let length = end.saturating_sub(start) + 1;

    let mut file = match tokio::fs::File::open(&path).await {
        Ok(file) => file,
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    if start > 0 {
        if tokio::io::AsyncSeekExt::seek(&mut file, std::io::SeekFrom::Start(start))
            .await
            .is_err()
        {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }
    let reader = tokio::io::AsyncReadExt::take(file, length);
    let stream = tokio_util::io::ReaderStream::new(reader);
    let body = Body::from_stream(stream);

    let mut response = Response::new(body);
    *response.status_mut() = status;
    let h = response.headers_mut();
    let _ = h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    let _ = h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(value) = HeaderValue::from_str(&length.to_string()) {
        let _ = h.insert(header::CONTENT_LENGTH, value);
    }
    if status == StatusCode::PARTIAL_CONTENT {
        if let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")) {
            let _ = h.insert(header::CONTENT_RANGE, value);
        }
    }
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{base_name}\"")) {
        let _ = h.insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

/// 解析 `bytes=start-end`（支持 `start-` / `-suffix`），返回闭区间。
fn parse_range(value: &str, total: u64) -> Option<(u64, u64)> {
    let spec = value.trim().strip_prefix("bytes=")?;
    // 只处理单段。
    let spec = spec.split(',').next()?.trim();
    let (start_s, end_s) = spec.split_once('-')?;
    if total == 0 {
        return None;
    }
    let (start, end) = if start_s.is_empty() {
        // 后缀：最后 N 字节。
        let suffix: u64 = end_s.trim().parse().ok()?;
        let suffix = suffix.min(total);
        (total - suffix, total - 1)
    } else {
        let start: u64 = start_s.trim().parse().ok()?;
        let end = if end_s.trim().is_empty() {
            total - 1
        } else {
            end_s.trim().parse::<u64>().ok()?.min(total - 1)
        };
        (start, end)
    };
    if start > end || start >= total {
        return None;
    }
    Some((start, end))
}

/// 把库里的相对 `file_name` 安全地拼到 `artifact_dir` 下（拒绝绝对路径与 `..`）。
fn resolve_local_path(artifact_dir: &StdPath, file_name: &str) -> Option<PathBuf> {
    let rel = StdPath::new(file_name);
    if rel.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        return None;
    }
    Some(artifact_dir.join(rel))
}

// ────────────────────────── 管理：制品 CRUD ──────────────────────────

#[derive(Debug, serde::Deserialize)]
pub struct CreateArtifactBody {
    pub platform: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub channel: Option<String>,
    pub version: String,
    #[serde(default)]
    pub version_code: Option<i64>,
    #[serde(default)]
    pub url_type: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: i64,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub min_version: String,
    #[serde(default)]
    pub published: bool,
}

/// `GET /api/v1/update/artifacts`。
pub async fn list_artifacts(State(state): State<AppState>) -> Response {
    match state.db.list_update_artifacts(None, None).await {
        Ok(rows) => Json(serde_json::json!({ "success": true, "artifacts": rows })).into_response(),
        Err(error) => {
            warn!(%error, "列出更新制品失败");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"message": tr("Internal error")})),
            )
                .into_response()
        }
    }
}

/// `POST /api/v1/update/artifacts`（external，或已手工放置文件的 local 元数据）。
pub async fn create_artifact(
    State(state): State<AppState>,
    Json(body): Json<CreateArtifactBody>,
) -> Response {
    let platform = body.platform.trim().to_ascii_lowercase();
    if !PLATFORMS.contains(&platform.as_str()) {
        return bad_request(tr("Unsupported platform"));
    }
    if body.version.trim().is_empty() {
        return bad_request(tr("version cannot be empty"));
    }
    let url_type = body
        .url_type
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("local")
        .to_ascii_lowercase();
    if url_type != "local" && url_type != "external" {
        return bad_request(tr("url_type must be local or external"));
    }
    if body.sha256.trim().is_empty() {
        return bad_request(tr("sha256 cannot be empty"));
    }
    if url_type == "external" {
        if body.url.trim().is_empty() {
            return bad_request(tr("External mode requires a url"));
        }
        if !(body.url.starts_with("https://") || body.url.starts_with("http://")) {
            return bad_request(tr("url must be an absolute http(s) address"));
        }
    } else if body.file_name.trim().is_empty() {
        return bad_request(tr("Local mode requires a file_name"));
    }

    let artifact = NewUpdateArtifact {
        platform,
        arch: body.arch.trim().to_owned(),
        channel: channel_or_default(&state, body.channel.as_deref()),
        version: body.version.trim().to_owned(),
        version_code: body.version_code.unwrap_or(0),
        url_type,
        file_name: body.file_name.trim().to_owned(),
        url: body.url.trim().to_owned(),
        sha256: body.sha256.trim().to_ascii_lowercase(),
        size: body.size.max(0),
        notes: body.notes,
        min_version: body.min_version.trim().to_owned(),
        published: body.published,
    };
    insert_artifact(&state, artifact).await
}

/// `POST /api/v1/update/upload`（local，multipart 上传并算 sha256）。
pub async fn upload_artifact(State(state): State<AppState>, mut multipart: Multipart) -> Response {
    let mut meta: HashMap<String, String> = HashMap::new();
    // (临时路径, 基础文件名, 完整 sha256, 大小)
    let mut staged: Option<(PathBuf, String, String, u64)> = None;

    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(error) => {
                return bad_request(&tf(
                    "Failed to parse the upload form: {error}",
                    &[("error", &error.to_string())],
                ))
            }
        };
        let name = field.name().unwrap_or("").to_owned();
        if name != "file" {
            match field.text().await {
                Ok(text) => {
                    meta.insert(name, text.trim().to_owned());
                }
                Err(error) => {
                    return bad_request(&tf(
                        "Failed to read a form field: {error}",
                        &[("error", &error.to_string())],
                    ))
                }
            }
            continue;
        }
        // 文件字段：流式写临时文件并计算 sha256。
        let original = field.file_name().unwrap_or("artifact.bin").to_owned();
        let Some(file_name) = sanitize_file_name(&original) else {
            return bad_request(tr("Invalid file name"));
        };
        let tmp_dir = state.update.artifact_dir.join(".tmp");
        if tokio::fs::create_dir_all(&tmp_dir).await.is_err() {
            return internal_error();
        }
        let tmp = tmp_dir.join(format!(
            "upload-{}-{}",
            std::process::id(),
            crate::unix_now()
        ));
        let mut file = match tokio::fs::File::create(&tmp).await {
            Ok(file) => file,
            Err(_) => return internal_error(),
        };
        use tokio::io::AsyncWriteExt;
        let mut hasher = Sha256::new();
        let mut size: u64 = 0;
        let mut field = field;
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    size += chunk.len() as u64;
                    if size > MAX_ARTIFACT_BYTES {
                        let _ = tokio::fs::remove_file(&tmp).await;
                        return bad_request(tr("Artifact exceeds the size limit"));
                    }
                    hasher.update(&chunk);
                    if file.write_all(&chunk).await.is_err() {
                        let _ = tokio::fs::remove_file(&tmp).await;
                        return internal_error();
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return bad_request(&tf(
                        "Failed to read the uploaded content: {error}",
                        &[("error", &error.to_string())],
                    ));
                }
            }
        }
        let _ = file.flush().await;
        let sha = hex(&hasher.finalize());
        staged = Some((tmp, file_name, sha, size));
    }

    let Some((tmp, base_name, full_sha, size)) = staged else {
        return bad_request(tr("Missing file field"));
    };
    let Some(platform) = meta.get("platform").map(|s| s.trim().to_ascii_lowercase()) else {
        let _ = tokio::fs::remove_file(&tmp).await;
        return bad_request(tr("Missing platform field"));
    };
    if !PLATFORMS.contains(&platform.as_str()) {
        let _ = tokio::fs::remove_file(&tmp).await;
        return bad_request(tr("Unsupported platform"));
    }
    let version = meta.get("version").cloned().unwrap_or_default();
    if version.trim().is_empty() {
        let _ = tokio::fs::remove_file(&tmp).await;
        return bad_request(tr("Missing version field"));
    }
    let arch = meta.get("arch").cloned().unwrap_or_default();
    let channel = channel_or_default(&state, meta.get("channel").map(String::as_str));

    // 组织落盘路径：<platform>/<arch>/<version>/<sha前缀>-<文件名>
    let rel_dir = PathBuf::from(&platform)
        .join(if arch.trim().is_empty() {
            "universal"
        } else {
            arch.trim()
        })
        .join(version.trim());
    let sha_prefix: String = full_sha.chars().take(16).collect();
    let rel_file = rel_dir.join(format!("{sha_prefix}-{base_name}"));
    let final_path = state.update.artifact_dir.join(&rel_file);
    if tokio::fs::create_dir_all(final_path.parent().unwrap_or(&state.update.artifact_dir))
        .await
        .is_err()
    {
        let _ = tokio::fs::remove_file(&tmp).await;
        return internal_error();
    }
    if tokio::fs::rename(&tmp, &final_path).await.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
        return internal_error();
    }
    let rel_file_str = rel_file.to_string_lossy().replace('\\', "/");

    let artifact = NewUpdateArtifact {
        platform,
        arch: arch.trim().to_owned(),
        channel,
        version: version.trim().to_owned(),
        version_code: meta
            .get("version_code")
            .and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(0),
        url_type: "local".to_owned(),
        file_name: rel_file_str,
        url: String::new(),
        sha256: full_sha,
        size: size as i64,
        notes: meta.get("notes").cloned().unwrap_or_default(),
        min_version: meta.get("min_version").cloned().unwrap_or_default(),
        published: meta
            .get("published")
            .map(|v| matches!(v.as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false),
    };
    insert_artifact(&state, artifact).await
}

/// `PUT /api/v1/update/artifacts/:id`（改可编辑字段）。
#[derive(Debug, serde::Deserialize)]
pub struct UpdateArtifactBody {
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub min_version: Option<String>,
    #[serde(default)]
    pub version_code: Option<i64>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub size: Option<i64>,
}

pub async fn update_artifact(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<UpdateArtifactBody>,
) -> Response {
    let Some(existing) = (match state.db.get_update_artifact(id).await {
        Ok(row) => row,
        Err(_) => return internal_error(),
    }) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let notes = body.notes.unwrap_or(existing.notes);
    let min_version = body.min_version.unwrap_or(existing.min_version);
    let version_code = body.version_code.unwrap_or(existing.version_code);
    let url = body.url.unwrap_or(existing.url);
    let sha256 = body.sha256.unwrap_or(existing.sha256);
    let size = body.size.unwrap_or(existing.size);
    match state
        .db
        .update_update_artifact(
            id,
            &notes,
            &min_version,
            version_code,
            &url,
            &existing.file_name,
            &sha256,
            size,
        )
        .await
    {
        Ok(true) => Json(serde_json::json!({"success": true})).into_response(),
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            warn!(%error, "更新制品元数据失败");
            internal_error()
        }
    }
}

/// `DELETE /api/v1/update/artifacts/:id`。
pub async fn delete_artifact(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    match state.db.delete_update_artifact(id).await {
        Ok(Some(row)) => {
            if !row.is_external() {
                if let Some(path) = resolve_local_path(&state.update.artifact_dir, &row.file_name) {
                    let _ = tokio::fs::remove_file(&path).await;
                }
            }
            Json(serde_json::json!({"success": true})).into_response()
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            warn!(%error, "删除制品失败");
            internal_error()
        }
    }
}

/// `POST /api/v1/update/artifacts/:id/publish`（默认发布；`{"published":false}` 取消）。
#[derive(Debug, Default, serde::Deserialize)]
pub struct PublishBody {
    #[serde(default)]
    pub published: Option<bool>,
}

pub async fn publish_artifact(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<PublishBody>,
) -> Response {
    let published = query.published.unwrap_or(true);
    match state.db.set_update_artifact_published(id, published).await {
        Ok(true) => {
            info!(id, published, "更新制品发布状态已变更");
            Json(serde_json::json!({"success": true, "published": published})).into_response()
        }
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            warn!(%error, "变更发布状态失败");
            internal_error()
        }
    }
}

// ────────────────────────── 辅助 ──────────────────────────

async fn insert_artifact(state: &AppState, artifact: NewUpdateArtifact) -> Response {
    let now = crate::unix_now();
    match state.db.insert_update_artifact(&artifact, now).await {
        Ok(id) => {
            info!(id, platform = %artifact.platform, version = %artifact.version, "已登记更新制品");
            (
                StatusCode::OK,
                Json(serde_json::json!({"success": true, "id": id})),
            )
                .into_response()
        }
        Err(error) => {
            warn!(%error, "插入更新制品失败（可能主键冲突）");
            (
                StatusCode::CONFLICT,
                Json(serde_json::json!({"message": tr("An artifact with the same platform/arch/channel/version already exists")})),
            )
                .into_response()
        }
    }
}

fn channel_or_default(state: &AppState, channel: Option<&str>) -> String {
    channel
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(&state.update.default_channel)
        .to_owned()
}

fn bad_request(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "message": message })),
    )
        .into_response()
}

fn internal_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "message": tr("Internal error") })),
    )
        .into_response()
}

/// 去掉路径分隔符，只留基础文件名；空/危险名返回 `None`。
fn sanitize_file_name(name: &str) -> Option<String> {
    let base = StdPath::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .trim();
    if base.is_empty() || base == "." || base == ".." {
        return None;
    }
    Some(base.replace(['/', '\\'], "_"))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{parse_range, resolve_local_path, sanitize_file_name};
    use std::path::Path;

    use axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
        routing::{get, post, put},
        Router,
    };

    /// 保证更新相关的路由注册不会在 matchit 里产生静态段/参数段冲突
    #[test]
    fn update_routes_build_without_conflict() {
        let _app: Router<crate::AppState> = Router::new()
            .route(
                "/api/v1/update/artifacts",
                get(super::list_artifacts).post(super::create_artifact),
            )
            .route("/api/v1/update/upload", post(super::upload_artifact))
            .route(
                "/api/v1/update/artifacts/:id",
                put(super::update_artifact).delete(super::delete_artifact),
            )
            .route(
                "/api/v1/update/artifacts/:id/publish",
                post(super::publish_artifact),
            )
            .route("/api/v1/update/check", get(super::update_check))
            .route(
                "/api/v1/update/download/:platform/:arch/:version",
                get(super::update_download),
            );
    }
    use shared_control::models::NewUpdateArtifact;
    use tower::ServiceExt;

    /// 起一个最小路由（公开更新端点），用 oneshot 驱动，验证 check 与下载。
    #[tokio::test]
    async fn check_and_download_flow() {
        let state = crate::AppState::test().await;
        // 独立的临时制品目录。
        let dir = std::env::temp_dir().join(format!(
            "taromesh-update-flow-{}-{}",
            std::process::id(),
            crate::unix_now()
        ));
        let rel = "windows/x86_64/0.2.0/abc-taromesh.zip";
        let file_path = dir.join(rel);
        std::fs::create_dir_all(file_path.parent().expect("父目录")).unwrap();
        std::fs::write(&file_path, b"hello-update").unwrap();
        let mut state = state;
        state.update.artifact_dir = dir.clone();
        state
            .db
            .insert_update_artifact(
                &NewUpdateArtifact {
                    platform: "windows".into(),
                    arch: "x86_64".into(),
                    channel: "stable".into(),
                    version: "0.2.0".into(),
                    version_code: 2,
                    url_type: "local".into(),
                    file_name: rel.into(),
                    sha256: "deadbeef".into(),
                    size: 12,
                    published: true,
                    ..Default::default()
                },
                crate::unix_now(),
            )
            .await
            .unwrap();

        let app = Router::new()
            .route("/api/v1/update/check", get(super::update_check))
            .route(
                "/api/v1/update/download/:platform/:arch/:version",
                get(super::update_download),
            )
            .with_state(state);

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/update/check?platform=windows&arch=x86_64&channel=stable&current_version=0.1.0")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["update_available"], true);
        assert_eq!(json["latest_version"], "0.2.0");

        // 已是最新 → 无更新。
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/update/check?platform=windows&arch=x86_64&channel=stable&current_version=0.2.0")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["update_available"], false);

        // 下载本地制品。
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/v1/update/download/windows/x86_64/0.2.0")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&body[..], b"hello-update");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ranges_parse() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=500-", 1000), Some((500, 999)));
        assert_eq!(parse_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=0-5000", 1000), Some((0, 999)));
        assert_eq!(parse_range("bytes=2000-", 1000), None);
        assert_eq!(parse_range("items=0-1", 1000), None);
    }

    #[test]
    fn rejects_path_traversal() {
        assert!(resolve_local_path(Path::new("/srv/u"), "../etc/passwd").is_none());
        assert!(resolve_local_path(Path::new("/srv/u"), "/etc/passwd").is_none());
        let ok = resolve_local_path(Path::new("/srv/u"), "windows/x86_64/0.2.0/a.zip");
        assert_eq!(
            ok,
            Some(Path::new("/srv/u/windows/x86_64/0.2.0/a.zip").to_path_buf())
        );
    }

    #[test]
    fn sanitizes_upload_names() {
        assert_eq!(
            sanitize_file_name("taromesh.zip"),
            Some("taromesh.zip".to_owned())
        );
        assert_eq!(
            sanitize_file_name("../../etc/passwd"),
            Some("passwd".to_owned())
        );
        assert_eq!(
            sanitize_file_name("/abs/path/x.exe"),
            Some("x.exe".to_owned())
        );
        assert_eq!(sanitize_file_name(".."), None);
        assert_eq!(sanitize_file_name(""), None);
    }
}
