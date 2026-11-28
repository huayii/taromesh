//! Enterprise audit logging for the control plane.

use std::{net::SocketAddr, sync::Arc};

use axum::{
    body::Body,
    extract::{ConnectInfo, Query, State},
    http::{header, HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_control::models::{now_secs, AuditLog, AuditLogFilter, NewAuditLog};
use tokio::sync::mpsc;

use crate::{storage::Database, AppState, AuthOutcome};

const MAX_INGEST_EVENTS: usize = 500;
const MAX_EXPORT_ROWS: i64 = 100_000;

/// Query parameters accepted by `GET /api/v1/audit/logs`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AuditQuery {
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub actor_id: Option<String>,
    pub event_category: Option<String>,
    pub action: Option<String>,
    pub status: Option<String>,
    pub target: Option<String>,
    pub page: Option<u32>,
    pub page_size: Option<u32>,
}

impl AuditQuery {
    pub fn filter(&self) -> AuditLogFilter {
        AuditLogFilter {
            from: self.from,
            to: self.to,
            actor_id: clean(&self.actor_id),
            event_category: clean(&self.event_category),
            action: clean(&self.action),
            status: clean(&self.status),
            target: clean(&self.target),
        }
    }

    pub fn offset(&self) -> i64 {
        let page = self.page.unwrap_or(1).max(1);
        i64::from(page.saturating_sub(1)) * i64::from(self.page_size())
    }

    pub fn page_size(&self) -> u32 {
        self.page_size.unwrap_or(50).clamp(1, 500)
    }
}

/// Paginated API response. `total` is the filtered row count, not the page size.
#[derive(Debug, Clone, Serialize)]
pub struct AuditLogPage {
    pub items: Vec<AuditLog>,
    pub total: i64,
    pub page: u32,
    pub page_size: u32,
}

fn clean(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Non-blocking audit writer.
#[derive(Clone)]
pub struct AuditService {
    tx: Option<mpsc::Sender<NewAuditLog>>,
}

impl AuditService {
    pub fn start(db: Arc<Database>) -> Self {
        if !env_enabled("TAROMESH_AUDIT_ENABLED", true) {
            tracing::info!("审计日志已关闭（TAROMESH_AUDIT_ENABLED=0）");
            return Self { tx: None };
        }
        let (tx, mut rx) = mpsc::channel::<NewAuditLog>(8192);
        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                if let Err(error) = db.append_audit_log(&event).await {
                    tracing::warn!(
                        %error,
                        actor = %event.actor_id,
                        category = %event.event_category,
                        action = %event.action,
                        "审计日志写入失败（已丢弃该事件，不影响业务请求）"
                    );
                }
            }
        });
        Self { tx: Some(tx) }
    }

    pub fn enabled(&self) -> bool {
        self.tx.is_some()
    }

    /// Enqueue an audit event without waiting for disk I/O.
    pub fn record(&self, event: NewAuditLog) {
        let Some(tx) = &self.tx else {
            return;
        };
        if tx.try_send(event).is_err() {
            tracing::warn!("审计日志队列已满，丢弃本次事件（不阻塞请求）");
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_event(
        &self,
        actor_id: impl Into<String>,
        actor_ip: impl Into<String>,
        event_category: impl Into<String>,
        action: impl Into<String>,
        target: impl Into<String>,
        status: impl Into<String>,
        details: Value,
    ) {
        self.record(NewAuditLog::new(
            actor_id,
            actor_ip,
            event_category,
            action,
            target,
            status,
            details,
        ));
    }
}

/// Parse a boolean environment switch; empty/unknown uses `default`.
pub fn env_enabled(name: &str, default: bool) -> bool {
    match std::env::var(name)
        .ok()
        .map(|value| value.trim().to_ascii_lowercase())
    {
        Some(value) if !value.is_empty() => {
            matches!(value.as_str(), "1" | "true" | "yes" | "on")
        }
        _ => default,
    }
}

/// Resolve the caller IP. `ConnectInfo` is authoritative; proxy headers are a
pub fn request_ip(headers: &HeaderMap, connect: Option<SocketAddr>) -> String {
    if let Some(address) = connect {
        return address.ip().to_string();
    }
    if let Some(value) = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return value.to_owned();
    }
    headers
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or_default()
        .to_owned()
}

fn request_ip_from_request(request: &axum::extract::Request) -> String {
    let connect = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|value| value.0);
    request_ip(request.headers(), connect)
}

/// Automatic mutation logger. It deliberately records the method/path/query and
pub async fn middleware(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    if !state.audit.enabled() {
        return next.run(request).await;
    }
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();
    let ip = request_ip_from_request(&request);
    let actor = match crate::authenticate(&state, request.headers()).await {
        AuthOutcome::Admin { username, .. } | AuthOutcome::User { username, .. } => username,
        AuthOutcome::Unauthorized => "anonymous".to_owned(),
    };
    let response = next.run(request).await;
    if matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS") {
        return response;
    }
    let http_status = response.status().as_u16();
    let status = if (200..300).contains(&http_status) {
        "success"
    } else if http_status == 401 || http_status == 403 {
        "denied"
    } else {
        "failure"
    };
    let category = category_for_path(&path);
    let action = action_for(&method, &path);
    state.audit.record_event(
        actor,
        ip,
        category,
        action,
        target_for_query(&query),
        status,
        json!({
            "method": method.as_str(),
            "path": path,
            "query": query,
            "http_status": http_status,
        }),
    );
    response
}

/// `GET /api/v1/audit/logs`
pub async fn list_logs(State(state): State<AppState>, Query(query): Query<AuditQuery>) -> Response {
    match state
        .db
        .query_audit_logs(
            &query.filter(),
            i64::from(query.page_size()),
            query.offset(),
        )
        .await
    {
        Ok((items, total)) => Json(AuditLogPage {
            items,
            total,
            page: query.page.unwrap_or(1).max(1),
            page_size: query.page_size(),
        })
        .into_response(),
        Err(error) => {
            tracing::warn!(%error, "查询审计日志失败");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "message": "查询审计日志失败" })),
            )
                .into_response()
        }
    }
}

/// `GET /api/v1/audit/logs/export` (CSV).
pub async fn export_logs(
    State(state): State<AppState>,
    Query(query): Query<AuditQuery>,
) -> Response {
    let filter = query.filter();
    let rows = match state.db.export_audit_logs(&filter, MAX_EXPORT_ROWS).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "导出审计日志失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "message": "导出审计日志失败" })),
            )
                .into_response();
        }
    };
    let csv = to_csv(&rows);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/csv; charset=utf-8")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"audit-logs-{}.csv\"", now_secs()),
        )
        .body(Body::from(csv))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Sanitize a CSV cell: quote commas, quotes, CR/LF and null bytes.
fn csv_cell(value: &str) -> String {
    if value
        .chars()
        .any(|ch| matches!(ch, ',' | '"' | '\n' | '\r' | '\0'))
    {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

fn to_csv(rows: &[AuditLog]) -> String {
    let mut output = String::from(
        "id,timestamp,actor_id,actor_ip,event_category,action,target,status,details\n",
    );
    for row in rows {
        let details = serde_json::to_string(&row.details).unwrap_or_else(|_| "{}".to_owned());
        output.push_str(&format!(
            "{},{},{},{},{},{},{},{},{}\n",
            row.id,
            row.timestamp,
            csv_cell(&row.actor_id),
            csv_cell(&row.actor_ip),
            csv_cell(&row.event_category),
            csv_cell(&row.action),
            csv_cell(&row.target),
            csv_cell(&row.status),
            csv_cell(&details),
        ));
    }
    output
}

/// `POST /api/v1/audit/ingest` body from a commercial client.
#[derive(Debug, Clone, Deserialize)]
pub struct AuditIngestRequest {
    /// User binding token. It is sent over the authenticated Signal/WebSocket
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub peer_id: String,
    #[serde(default)]
    pub events: Vec<AuditIngestEvent>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AuditIngestEvent {
    #[serde(default)]
    pub timestamp: i64,
    #[serde(default)]
    pub actor_ip: String,
    pub event_category: String,
    pub action: String,
    #[serde(default)]
    pub target: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub details: Value,
}

fn default_status() -> String {
    "success".to_owned()
}

/// Accept a bounded batch from a bound peer. Signal/Web Server inject the
pub async fn ingest(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect: Option<ConnectInfo<SocketAddr>>,
    Json(request): Json<AuditIngestRequest>,
) -> Response {
    // 与控制面同一套身份校验：`X-Peer-Id` 必须带内部密钥签发的
    let peer_id = match crate::trusted_peer_id(&state, &headers) {
        Ok(peer_id) => peer_id,
        Err(message) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "message": message }))).into_response()
        }
    };
    if !request.peer_id.trim().is_empty() && request.peer_id.trim() != peer_id {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "message": "peer_id 与已认证设备不匹配" })),
        )
            .into_response();
    }
    let token = request.token.trim();
    if token.is_empty() {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "message": "缺少审计上报凭据" })),
        )
            .into_response();
    }
    let token_owner = match state.db.token_owner(token).await {
        Ok(Some(user)) => user,
        Ok(None) => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "message": "审计上报凭据无效" })),
            )
                .into_response()
        }
        Err(error) => {
            tracing::warn!(%error, %peer_id, "校验审计上报凭据失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "message": "校验审计上报凭据失败" })),
            )
                .into_response();
        }
    };
    let binding = match state.db.binding_by_peer(&peer_id).await {
        Ok(Some(binding)) if binding.account == token_owner.account => binding,
        Ok(Some(_)) | Ok(None) => {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "message": "设备未绑定该凭据的用户，不能上报审计日志" })),
            )
                .into_response()
        }
        Err(error) => {
            tracing::warn!(%error, %peer_id, "读取审计上报设备绑定失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "message": "读取设备绑定失败" })),
            )
                .into_response();
        }
    };
    let source_ip = request_ip(&headers, connect.as_ref().map(|value| value.0));
    let now = now_secs();
    let mut accepted = 0usize;
    for event in request.events.into_iter().take(MAX_INGEST_EVENTS) {
        let category = event.event_category.trim();
        let action = event.action.trim();
        if category.is_empty() || action.is_empty() {
            continue;
        }
        let timestamp = if event.timestamp > 0 && event.timestamp <= now + 300 {
            event.timestamp
        } else {
            now
        };
        let status = event.status.trim();
        let status = if status.is_empty() { "success" } else { status };
        let mut details = if event.details.is_object() {
            event.details
        } else {
            json!({ "value": event.details })
        };
        if let Some(object) = details.as_object_mut() {
            object.insert("account".to_owned(), json!(binding.account.clone()));
            object.insert("reported_ip".to_owned(), json!(event.actor_ip));
        }
        let mut entry = NewAuditLog::new(
            peer_id.clone(),
            source_ip.clone(),
            category,
            action,
            event.target.trim(),
            status,
            details,
        );
        entry.timestamp = timestamp;
        state.audit.record(entry);
        accepted += 1;
    }
    (StatusCode::OK, Json(json!({ "accepted": accepted }))).into_response()
}

fn category_for_path(path: &str) -> &'static str {
    if path.starts_with("/api/v1/audit") {
        "audit"
    } else if path.starts_with("/api/v1/users") || path.starts_with("/api/v1/user") {
        "user"
    } else if path.starts_with("/api/v1/policy") {
        "policy"
    } else if path.starts_with("/api/v1/peers/command")
        || path.starts_with("/api/v1/peers/disconnect")
    {
        "acl"
    } else if path.starts_with("/api/v1/peers") {
        "peer"
    } else if path.starts_with("/api/v1/signals") {
        "signal"
    } else if path.starts_with("/api/v1/services") {
        "service"
    } else {
        "admin"
    }
}

fn action_for(method: &Method, path: &str) -> String {
    let operation = if path.ends_with("/command") {
        "command"
    } else if path.ends_with("/disconnect") {
        "disconnect"
    } else if path.ends_with("/upgrade") {
        "upgrade"
    } else if method == Method::POST {
        "create"
    } else if method == Method::PUT {
        "update"
    } else if method == Method::DELETE {
        "delete"
    } else {
        "change"
    };
    format!("{}.{}", category_for_path(path), operation)
}

fn target_for_query(query: &str) -> String {
    for key in ["account", "peer_id", "id", "email"] {
        for pair in query.split('&') {
            if let Some((name, value)) = pair.split_once('=') {
                if name == key && !value.is_empty() {
                    return value.to_owned();
                }
            }
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: i64, actor: &str, category: &str) -> AuditLog {
        AuditLog {
            id,
            timestamp: 1_700_000_000 + id,
            actor_id: actor.to_owned(),
            actor_ip: "127.0.0.1".to_owned(),
            event_category: category.to_owned(),
            action: "login".to_owned(),
            target: "admin".to_owned(),
            status: "success".to_owned(),
            details: json!({ "role": "Admin" }),
        }
    }

    #[test]
    fn csv_escapes_quotes_commas_and_newlines() {
        let mut row = sample(1, "a,b", "auth");
        row.target = "line1\nline2".to_owned();
        let csv = to_csv(&[row]);
        assert!(csv.starts_with("id,timestamp,"));
        assert!(csv.contains("\"a,b\""));
        assert!(csv.contains("\"line1\nline2\""));
    }

    #[test]
    fn query_uses_safe_pagination() {
        let query = AuditQuery {
            page: Some(0),
            page_size: Some(9_999),
            ..Default::default()
        };
        assert_eq!(query.page_size(), 500);
        assert_eq!(query.offset(), 0);
    }

    #[test]
    fn action_names_are_stable() {
        assert_eq!(action_for(&Method::POST, "/api/v1/users"), "user.create");
        assert_eq!(
            action_for(&Method::DELETE, "/api/v1/signals"),
            "signal.delete"
        );
        assert_eq!(
            action_for(&Method::POST, "/api/v1/peers/command"),
            "acl.command"
        );
    }
}
