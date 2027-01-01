//! Models shared by the SaaS Web Server and the standalone control plane.

use anyhow::Result;
use common::{stun_servers_from_env, UserPolicy};
use serde::{Deserialize, Serialize};
use sqlx::{sqlite::SqlitePool, FromRow};

/// Stable schema statements for a new control-plane database.
pub const SCHEMA_SQL: &[&str] = &[
    r#"CREATE TABLE IF NOT EXISTS peers_meta (
        peer_id TEXT PRIMARY KEY,
        remote_ip TEXT NOT NULL DEFAULT '',
        is_online BIGINT NOT NULL DEFAULT 0,
        last_seen BIGINT NOT NULL DEFAULT 0,
        role TEXT NOT NULL DEFAULT 'node',
        user_type TEXT NOT NULL DEFAULT 'no_user',
        policy TEXT NOT NULL DEFAULT 'no_user',
        services TEXT NOT NULL DEFAULT '[]',
        app_version TEXT NOT NULL DEFAULT '',
        os_name TEXT NOT NULL DEFAULT '',
        os_version TEXT NOT NULL DEFAULT '',
        mac_address TEXT NOT NULL DEFAULT ''
    )"#,
    r#"CREATE TABLE IF NOT EXISTS policies (
        user_type TEXT PRIMARY KEY,
        max_connections BIGINT NOT NULL,
        max_publish_ports BIGINT NOT NULL,
        rate_limit_kbps BIGINT,
        relays TEXT NOT NULL DEFAULT '[]',
        stuns TEXT NOT NULL DEFAULT '[]',
        updated_at BIGINT NOT NULL DEFAULT 0
    )"#,
    r#"CREATE TABLE IF NOT EXISTS signal_nodes (
        id TEXT PRIMARY KEY,
        address TEXT NOT NULL DEFAULT '',
        status TEXT NOT NULL DEFAULT 'Offline',
        last_sync_at BIGINT NOT NULL DEFAULT 0
    )"#,
    r#"CREATE TABLE IF NOT EXISTS password_resets (
        email TEXT PRIMARY KEY,
        account TEXT NOT NULL,
        code_hash TEXT NOT NULL,
        expires_at BIGINT NOT NULL DEFAULT 0,
        attempts BIGINT NOT NULL DEFAULT 0,
        sent_at BIGINT NOT NULL DEFAULT 0
    )"#,
    r#"CREATE TABLE IF NOT EXISTS users (
        account TEXT PRIMARY KEY,
        email TEXT NOT NULL DEFAULT '',
        phone TEXT NOT NULL DEFAULT '',
        role TEXT NOT NULL DEFAULT 'Free',
        vip_level BIGINT NOT NULL DEFAULT 0,
        token TEXT NOT NULL DEFAULT '',
        password_hash TEXT NOT NULL DEFAULT '',
        created_at BIGINT NOT NULL DEFAULT 0,
        -- VIP 到期时间（Unix 秒）。0 = 无到期时间（非 VIP 或永久）。
        vip_expires_at BIGINT NOT NULL DEFAULT 0,
        -- 管理员禁用标记（1 = 禁用，禁止登录/绑定/注册；0 = 正常）。
        disabled BIGINT NOT NULL DEFAULT 0,
        -- 该用户最近一次「设置变更」的时间。客户端启动时用它判断
        -- 是否需要重新加载策略/品牌等设置（见需求 #7）。
        settings_updated_at BIGINT NOT NULL DEFAULT 0
    )"#,
    // 每个 VIP 用户的自定义品牌信息。非 VIP 一律读系统默认（config.ini）。
    r#"CREATE TABLE IF NOT EXISTS user_branding (
        account TEXT PRIMARY KEY,
        name TEXT NOT NULL DEFAULT '',
        email TEXT NOT NULL DEFAULT '',
        phone TEXT NOT NULL DEFAULT '',
        text TEXT NOT NULL DEFAULT '',
        logo_file TEXT NOT NULL DEFAULT '',
        updated_at BIGINT NOT NULL DEFAULT 0
    )"#,
    // 每个用户自己的 Relay / STUN 覆盖。角色配额（连接数/发布端口/限速）
    r#"CREATE TABLE IF NOT EXISTS user_policies (
        account TEXT PRIMARY KEY,
        relays TEXT NOT NULL DEFAULT '[]',
        stuns TEXT NOT NULL DEFAULT '[]',
        updated_at BIGINT NOT NULL DEFAULT 0
    )"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS idx_users_token
        ON users(token) WHERE token <> ''"#,
    r#"CREATE TABLE IF NOT EXISTS peer_bindings (
        peer_id TEXT PRIMARY KEY,
        account TEXT NOT NULL,
        bound_at BIGINT NOT NULL DEFAULT 0
    )"#,
    r#"CREATE TABLE IF NOT EXISTS peer_services (
        id TEXT PRIMARY KEY,
        peer_id TEXT NOT NULL,
        name TEXT NOT NULL DEFAULT '',
        created_at BIGINT NOT NULL DEFAULT 0
    )"#,
    r#"CREATE TABLE IF NOT EXISTS peer_virtual_ips (
        peer_id TEXT PRIMARY KEY,
        virtual_ip TEXT NOT NULL,
        assigned_at BIGINT NOT NULL DEFAULT 0
    )"#,
    r#"CREATE TABLE IF NOT EXISTS server_nodes (
        peer_id TEXT PRIMARY KEY,
        addr4 TEXT NOT NULL DEFAULT '',
        addr6 TEXT NOT NULL DEFAULT '',
        domain TEXT NOT NULL DEFAULT '',
        port_range_begin BIGINT NOT NULL DEFAULT 0,
        port_range_end BIGINT NOT NULL DEFAULT 0,
        token_account TEXT NOT NULL DEFAULT '',
        updated_at BIGINT NOT NULL DEFAULT 0
    )"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS idx_peer_virtual_ips_ip
        ON peer_virtual_ips(virtual_ip)"#,
    r#"CREATE TABLE IF NOT EXISTS audit_logs (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        timestamp BIGINT NOT NULL,
        actor_id TEXT NOT NULL DEFAULT '',
        actor_ip TEXT NOT NULL DEFAULT '',
        event_category TEXT NOT NULL DEFAULT '',
        action TEXT NOT NULL DEFAULT '',
        target TEXT NOT NULL DEFAULT '',
        status TEXT NOT NULL DEFAULT 'success',
        details TEXT NOT NULL DEFAULT '{}'
    )"#,
    // 企业查询固定按时间倒序，actor/category 用于管理员筛选与追责。
    r#"CREATE INDEX IF NOT EXISTS idx_audit_logs_timestamp
        ON audit_logs(timestamp)"#,
    r#"CREATE INDEX IF NOT EXISTS idx_audit_logs_actor_id
        ON audit_logs(actor_id)"#,
    r#"CREATE INDEX IF NOT EXISTS idx_audit_logs_event_category
        ON audit_logs(event_category)"#,
    // 自动更新制品：每个 (platform, arch, channel, version) 唯一一行。
    r#"CREATE TABLE IF NOT EXISTS update_artifacts (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        platform TEXT NOT NULL,
        arch TEXT NOT NULL DEFAULT '',
        channel TEXT NOT NULL DEFAULT 'stable',
        version TEXT NOT NULL,
        version_code BIGINT NOT NULL DEFAULT 0,
        url_type TEXT NOT NULL DEFAULT 'local',
        file_name TEXT NOT NULL DEFAULT '',
        url TEXT NOT NULL DEFAULT '',
        sha256 TEXT NOT NULL,
        size BIGINT NOT NULL DEFAULT 0,
        notes TEXT NOT NULL DEFAULT '',
        min_version TEXT NOT NULL DEFAULT '',
        published BIGINT NOT NULL DEFAULT 0,
        runtime TEXT NOT NULL DEFAULT '',
        install_kind TEXT NOT NULL DEFAULT '',
        variant TEXT NOT NULL DEFAULT '',
        upgrade_mode TEXT NOT NULL DEFAULT '',
        created_at BIGINT NOT NULL DEFAULT 0
    )"#,
    r#"CREATE INDEX IF NOT EXISTS idx_update_artifacts_lookup
        ON update_artifacts(platform, arch, channel, published)"#,
    // 通用键值设置：用于保存与业务表解耦的管理配置（如各套餐的 max_peers）。
    r#"CREATE TABLE IF NOT EXISTS settings (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL DEFAULT '',
        updated_at BIGINT NOT NULL DEFAULT 0
    )"#,
    // 账单/订单：VIP 与独立部署购买的订单记录，聚合支付回调后落 paid。
    r#"CREATE TABLE IF NOT EXISTS billing_orders (
        id TEXT PRIMARY KEY,
        account TEXT NOT NULL,
        plan TEXT NOT NULL,
        amount BIGINT NOT NULL DEFAULT 0,
        status TEXT NOT NULL DEFAULT 'pending',
        provider_trade_no TEXT NOT NULL DEFAULT '',
        created_at BIGINT NOT NULL DEFAULT 0,
        paid_at BIGINT NOT NULL DEFAULT 0
    )"#,
    r#"CREATE INDEX IF NOT EXISTS idx_billing_orders_account
        ON billing_orders(account)"#,
];

/// `update_artifacts` 的唯一键。故意不放在 [`SCHEMA_SQL`] 里：旧库升级时
/// 必须在 `ALTER TABLE ... ADD COLUMN runtime/...` 之后才能创建该索引；
/// 启动迁移（web-server）和全新建库（`init_schema`）都要显式执行它。
pub const UPDATE_ARTIFACTS_UNIQUE_INDEX_SQL: &str = r#"CREATE UNIQUE INDEX IF NOT EXISTS idx_update_artifacts_unique
    ON update_artifacts(platform, arch, runtime, install_kind, variant, channel, version)"#;

/// Create all shared tables on a brand-new database.
pub async fn init_schema(pool: &SqlitePool) -> Result<()> {
    for statement in SCHEMA_SQL {
        sqlx::query(statement).execute(pool).await?;
    }
    sqlx::query(UPDATE_ARTIFACTS_UNIQUE_INDEX_SQL)
        .execute(pool)
        .await?;
    Ok(())
}

/// `peers_meta` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct PeerMetaRecord {
    pub peer_id: String,
    pub remote_ip: String,
    // 库里是整数（SQLite/Postgres 通用），读出时转 bool。
    #[sqlx(try_from = "i64")]
    pub is_online: bool,
    pub last_seen: i64,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub os_name: String,
    #[serde(default)]
    pub os_version: String,
    #[serde(default)]
    pub mac_address: String,
}

/// `server_nodes` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct ServerNodeRecord {
    pub peer_id: String,
    pub addr4: String,
    pub addr6: String,
    pub domain: String,
    pub port_range_begin: i64,
    pub port_range_end: i64,
    pub token_account: String,
    pub updated_at: i64,
}

impl ServerNodeRecord {
    pub fn port_range(&self) -> Option<(u16, u16)> {
        let begin = u16::try_from(self.port_range_begin).ok()?;
        let end = u16::try_from(self.port_range_end).ok()?;
        if begin == 0 || begin > end {
            return None;
        }
        Some((begin, end))
    }
}

/// `update_artifacts` row（自动更新制品）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct UpdateArtifactRow {
    pub id: i64,
    pub platform: String,
    pub arch: String,
    pub channel: String,
    pub version: String,
    pub version_code: i64,
    pub url_type: String,
    pub file_name: String,
    pub url: String,
    pub sha256: String,
    pub size: i64,
    pub notes: String,
    pub min_version: String,
    #[sqlx(try_from = "i64")]
    pub published: bool,
    /// 运行环境/ABI 基线（如 `openwrt-19.07`）；空 = legacy/通用。
    #[serde(default)]
    pub runtime: String,
    /// 客户端安装形态（portable/installed/app/apk/store/opkg）；空 = legacy。
    #[serde(default)]
    pub install_kind: String,
    /// 制品包形态（zip/nsis/run/app/apk/ipk-plain/ipk-compressed/link）；空 = legacy。
    #[serde(default)]
    pub variant: String,
    /// 客户端应用方式（replace-dir/replace-app/run-installer/apk/opkg/store-link）；空 = 按平台推断。
    #[serde(default)]
    pub upgrade_mode: String,
    pub created_at: i64,
}

impl UpdateArtifactRow {
    /// 是否按外部地址托管（否则为本地文件）。
    pub fn is_external(&self) -> bool {
        self.url_type.eq_ignore_ascii_case("external")
    }
}

/// 新建制品的入参（`id`/`created_at` 由库生成）。
#[derive(Debug, Clone, Default)]
pub struct NewUpdateArtifact {
    pub platform: String,
    pub arch: String,
    pub channel: String,
    pub version: String,
    pub version_code: i64,
    pub url_type: String,
    pub file_name: String,
    pub url: String,
    pub sha256: String,
    pub size: i64,
    pub notes: String,
    pub min_version: String,
    pub published: bool,
    pub runtime: String,
    pub install_kind: String,
    pub variant: String,
    pub upgrade_mode: String,
}

/// `policies` row. The primary key is supplied by the caller's WHERE clause.
///
/// `sqlx::Any` 在 0.7 里把 NULL 判成非 NULL（`AnyTypeInfo::is_null` 恒为 false），
/// `Option<T>` 解不出 NULL，所以这里用哨兵值：`rate_limit_kbps = -1` 表示 NULL（不限速）。
#[derive(Debug, Clone, FromRow)]
pub struct PolicyRow {
    pub max_connections: i64,
    pub max_publish_ports: i64,
    pub rate_limit_kbps: i64,
    pub relays: String,
    pub stuns: String,
}

impl PolicyRow {
    /// Convert a stored row into the public policy type used by peers.
    pub fn to_user_policy(&self) -> UserPolicy {
        let relays = serde_json::from_str(&self.relays).unwrap_or_default();
        let stuns = serde_json::from_str::<Vec<common::StunServer>>(&self.stuns)
            .ok()
            .filter(|stuns| !stuns.is_empty())
            .unwrap_or_else(stun_servers_from_env);
        UserPolicy {
            max_connections: u32::try_from(self.max_connections).unwrap_or_default(),
            max_publish_ports: u32::try_from(self.max_publish_ports).unwrap_or_default(),
            rate_limit_kbps: u32::try_from(self.rate_limit_kbps).ok(),
            relays,
            stuns,
        }
    }
}

/// One persisted enterprise audit event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditLog {
    pub id: i64,
    pub timestamp: i64,
    pub actor_id: String,
    pub actor_ip: String,
    pub event_category: String,
    pub action: String,
    pub target: String,
    pub status: String,
    pub details: serde_json::Value,
}

/// A new audit event before the database assigns its id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewAuditLog {
    pub timestamp: i64,
    pub actor_id: String,
    pub actor_ip: String,
    pub event_category: String,
    pub action: String,
    pub target: String,
    pub status: String,
    pub details: serde_json::Value,
}

impl NewAuditLog {
    /// Build an event with the common defaults used by request handlers.
    pub fn new(
        actor_id: impl Into<String>,
        actor_ip: impl Into<String>,
        event_category: impl Into<String>,
        action: impl Into<String>,
        target: impl Into<String>,
        status: impl Into<String>,
        details: serde_json::Value,
    ) -> Self {
        Self {
            timestamp: now_secs(),
            actor_id: actor_id.into(),
            actor_ip: actor_ip.into(),
            event_category: event_category.into(),
            action: action.into(),
            target: target.into(),
            status: status.into(),
            details,
        }
    }
}

/// Raw `audit_logs` row used by the storage layer.
#[derive(Debug, Clone, FromRow)]
pub struct AuditLogRow {
    pub id: i64,
    pub timestamp: i64,
    pub actor_id: String,
    pub actor_ip: String,
    pub event_category: String,
    pub action: String,
    pub target: String,
    pub status: String,
    pub details: String,
}

impl AuditLogRow {
    pub fn into_log(self) -> AuditLog {
        AuditLog {
            id: self.id,
            timestamp: self.timestamp,
            actor_id: self.actor_id,
            actor_ip: self.actor_ip,
            event_category: self.event_category,
            action: self.action,
            target: self.target,
            status: self.status,
            details: serde_json::from_str(&self.details)
                .unwrap_or_else(|_| serde_json::json!({ "raw": self.details })),
        }
    }
}

/// Optional filters shared by the Web Server query/export endpoints.
#[derive(Debug, Clone, Default)]
pub struct AuditLogFilter {
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub actor_id: Option<String>,
    pub event_category: Option<String>,
    pub action: Option<String>,
    pub status: Option<String>,
    pub target: Option<String>,
}

/// Current Unix seconds (shared by server and client audit paths).
pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

/// `signal_nodes` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct SignalNodeRecord {
    pub id: String,
    pub address: String,
    pub status: String,
    pub last_sync_at: i64,
}

/// `users` row (credentials intentionally absent).
#[derive(Debug, Clone, FromRow)]
pub struct UserRow {
    pub account: String,
    pub email: String,
    pub phone: String,
    pub role: String,
    pub vip_level: i64,
    pub created_at: i64,
    /// VIP 到期时间（Unix 秒）；0 = 无到期时间。
    #[sqlx(default)]
    pub vip_expires_at: i64,
    /// 管理员禁用标记；1 = 已禁用。
    #[sqlx(default)]
    pub disabled: i64,
    /// 最近一次设置变更时间（Unix 秒）；0 = 从未变更。
    #[sqlx(default)]
    pub settings_updated_at: i64,
}

/// `user_branding` row（每个 VIP 用户的自定义品牌）。
#[derive(Debug, Clone, Default, FromRow)]
pub struct UserBrandingRow {
    pub account: String,
    pub name: String,
    pub email: String,
    pub phone: String,
    pub text: String,
    /// logo 文件名（位于 Web Server 运行目录的 `img/` 下）；空 = 无自定义 logo。
    pub logo_file: String,
    pub updated_at: i64,
}

/// `user_policies` row（用户自定义的 Relay/STUN 覆盖）。
#[derive(Debug, Clone, Default, FromRow)]
pub struct UserPolicyRow {
    pub account: String,
    pub relays: String,
    pub stuns: String,
    pub updated_at: i64,
}

/// `password_resets` row.
#[derive(Debug, Clone, FromRow)]
pub struct PasswordResetRecord {
    pub account: String,
    pub code_hash: String,
    pub expires_at: i64,
    pub attempts: i64,
    pub sent_at: i64,
}

/// `peer_bindings` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct PeerBinding {
    pub peer_id: String,
    pub account: String,
    pub bound_at: i64,
}

/// `peer_services` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct PeerServiceRecord {
    pub id: String,
    pub peer_id: String,
    pub name: String,
    pub created_at: i64,
}

/// `peer_virtual_ips` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct PeerVirtualIpRecord {
    pub peer_id: String,
    pub virtual_ip: String,
    pub assigned_at: i64,
}

/// Signal node status values (kept here so two-tier tooling can share them).
pub const SIGNAL_STATUS_ONLINE: &str = "Online";
pub const SIGNAL_STATUS_OFFLINE: &str = "Offline";

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn schema_is_idempotent_and_models_roundtrip() -> Result<()> {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(":memory:")
            .create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        init_schema(&pool).await?;
        init_schema(&pool).await?;
        sqlx::query(
            "INSERT INTO peers_meta (peer_id, remote_ip, is_online, last_seen) \
             VALUES ('p1', '127.0.0.1', 1, 42)",
        )
        .execute(&pool)
        .await?;
        let peer: PeerMetaRecord = sqlx::query_as("SELECT * FROM peers_meta WHERE peer_id='p1'")
            .fetch_one(&pool)
            .await?;
        assert!(peer.is_online);
        assert_eq!(peer.last_seen, 42);

        sqlx::query(
            "INSERT INTO audit_logs (timestamp, actor_id, actor_ip, event_category, action, target, status, details) \
             VALUES (42, 'admin', '127.0.0.1', 'auth', 'login', 'admin', 'success', '{\"role\":\"Admin\"}')",
        )
        .execute(&pool)
        .await?;
        let row: AuditLogRow = sqlx::query_as(
            "SELECT id, timestamp, actor_id, actor_ip, event_category, action, target, status, details \
             FROM audit_logs ORDER BY id DESC LIMIT 1",
        )
        .fetch_one(&pool)
        .await?;
        let log = row.into_log();
        assert_eq!(log.actor_id, "admin");
        assert_eq!(log.details["role"], "Admin");
        Ok(())
    }
}
