//! 客户端本地 SQLite 持久化存储。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use shared_control::models::{AuditLog, AuditLogFilter, NewAuditLog};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions},
    FromRow,
};

/// 服务状态取值。两张表共用一个状态列，但语义分组：
pub mod service_state {
    /// 被动服务已登记、等待访客凭密码接入（初始态 / 访客全部断开后回落）。
    pub const LISTENING: &str = "Listening";
    /// 未建立映射（发布服务初始态 / 对端断开后回落）。
    pub const DISCONNECTED: &str = "Disconnected";
    /// 映射已建立（发布成功 / 有访客接入），可正常转发。
    pub const CONNECTED: &str = "Connected";
    /// 身份认证未通过：发布方未绑定用户，或访客密码校验失败。
    pub const AUTH_FAILED: &str = "AuthFailed";
    /// 黑名单拒绝：对端在本地黑名单中，访问/发布被拒绝。
    pub const BLACKLIST_REJECTED: &str = "BlacklistRejected";
    /// 发布目标 Peer 不在线。
    pub const PEER_OFFLINE: &str = "PeerOffline";
    /// 发布目标**不是 server 类型节点**：发布服务被拦截，不予发布。
    pub const INVALID_TARGET: &str = "InvalidTarget";
    /// 对端在黑名单中（发布服务专用，与 `BLACKLIST_REJECTED` 同源）。
    pub const BLACKLISTED: &str = "Blacklisted";
    /// 白名单拒绝：对端不在本地白名单中，访问/发布被拒绝。
    pub const ACCESS_DENIED: &str = "AccessDenied";
    /// 访问服务已发连接请求、等待对端凭据裁决（访问服务专用）。
    pub const CONNECTING: &str = "Connecting";
    /// 与 `Disconnected` 区分：后者是瞬态/自动重连前的状态，状态机会把它
    pub const STOPPED: &str = "Stopped";
}

/// 被动服务记录（ToDesk 模式）：本端暴露的本地服务 + 访问密码。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct PassiveService {
    /// 全局唯一服务 ID：发布时生成，或经 Signal → Web Server 注册分配。
    pub id: String,
    pub name: String,
    /// `"tcp"` 或 `"udp"`。
    pub proto: String,
    /// 本端本地服务 IP。
    pub localaddr: String,
    /// 本端本地服务端口（SQLite INTEGER）。
    pub localport: i64,
    /// 访问密码：访客连接请求必须携带 `id + password` 才能接入。
    pub password: String,
    /// 是否已经完成注册/发布（拿到签发凭据）。
    pub is_published: bool,
    /// 当前状态，取值见 [`service_state`]。
    pub state: String,
    /// 扩展元数据（JSON 字符串，空串 = 无扩展）。
    pub exinfo: String,
}

/// 发布服务记录（Ngrok 模式）：把本端本地服务发布到指定 Peer。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct PublishService {
    pub id: String,
    pub name: String,
    /// `"tcp"` 或 `"udp"`。
    pub proto: String,
    /// 本端本地服务 IP。
    pub localaddr: String,
    /// 本端本地服务端口（SQLite INTEGER）。
    pub localport: i64,
    /// 目标发布的远端 Peer ID。
    pub remotepeerid: String,
    /// 发布到远端 Peer 的端口；0 = 让对端自动分配（SQLite INTEGER）。
    pub remoteport: i64,
    /// 当前状态，取值见 [`service_state`]。
    pub state: String,
    /// 是否被用户**停止**（1 = 已停止：不再发送发布请求，也不参与
    pub disabled: i64,
    pub last_error: String,
    /// 最近更新时间（Unix 秒，列表排序用）。
    pub updated_at: i64,
    /// HTTP/HTTPS 发布由 Server 分配的短 CNAME。
    pub cname: String,
    /// 泛域名根（例如 abc.com）。
    pub domain: String,
    /// HTTP/HTTPS 发布的对外访问端口（0 = 使用协议默认端口，展示时不带端口）。
    #[sqlx(default)]
    pub web_port: i64,
    /// 用户自定义域名（逗号分隔的完整域名，仅 HTTP/HTTPS）。
    #[sqlx(default)]
    pub custom_domains: String,
}

/// 黑名单节点记录。`created_at` 以 SQLite 的 `CURRENT_TIMESTAMP` 写入。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct BlacklistEntry {
    pub peer_id: String,
    pub reason: String,
    pub created_at: String,
}

/// 最近连接的远程桌面记录（用于一键回填 ID/密码）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct RdpRecent {
    pub service_id: String,
    /// 用户给这条连接记录起的名称（默认 `Rdp1`、`Rdp2`…，可随时修改）。
    pub name: String,
    pub password: String,
    pub peer_id: String,
    pub last_seen: i64,
}

/// 白名单节点记录。字段与黑名单一致，但语义只用于准入。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct WhitelistEntry {
    pub peer_id: String,
    pub reason: String,
    pub created_at: String,
}

/// 准入策略：黑名单 / 白名单 / 两者都关闭。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessControlMode {
    Blacklist,
    Whitelist,
    Disabled,
}

impl AccessControlMode {
    fn from_db(value: &str) -> Self {
        match value {
            "whitelist" => Self::Whitelist,
            "disabled" => Self::Disabled,
            _ => Self::Blacklist,
        }
    }

    fn as_db(self) -> &'static str {
        match self {
            Self::Blacklist => "blacklist",
            Self::Whitelist => "whitelist",
            Self::Disabled => "disabled",
        }
    }

    pub fn access_control(self) -> AccessControl {
        AccessControl {
            blacklist_enabled: self == Self::Blacklist,
            whitelist_enabled: self == Self::Whitelist,
        }
    }
}

/// GUI/IPC 使用的准入开关快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessControl {
    pub blacklist_enabled: bool,
    pub whitelist_enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessDeniedReason {
    Blacklist,
    NotWhitelisted,
}

impl AccessDeniedReason {
    pub fn message(self) -> &'static str {
        match self {
            Self::Blacklist => "已被加入黑名单",
            Self::NotWhitelisted => "不在白名单",
        }
    }
}

/// 访问服务记录（ToDesk 访客侧）：本端作为访客访问某 Peer 托管的被动服务。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct AccessService {
    /// 自增主键（SQLite INTEGER PRIMARY KEY AUTOINCREMENT）。
    pub id: i64,
    /// 不能为空：新建时由上层生成默认名（`wireguard1`、`Rdp1`…），
    pub name: String,
    /// 要访问的全局被动服务 ID（服务方注册分配）。
    pub passive_service_id: String,
    /// 访问密码（服务方注册分配/自签）。
    pub password: String,
    /// 本地入口监听端口；0 = 让系统分配随机端口。
    pub local_port: i64,
    /// 当前状态，取值见 [`service_state`]。
    pub state: String,
    /// 扩展元数据（JSON 字符串，空串 = 无扩展）。语义同
    pub exinfo: String,
    /// 最近一次参与组网的时间（Unix 秒；加入/状态变化时刷新）。
    pub updated_at: i64,
}

/// 本机在虚拟网络中的身份（阶段二：服务端分配的虚拟 IP）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct VirtualIpRecord {
    /// 本机虚拟 IP（CIDR 形式，如 `100.64.0.7/10`）。
    pub virtual_ip: String,
    /// 服务端分配时的 Unix 秒；0 = 本地生成（服务端不可达时的回退）。
    pub assigned_at: i64,
}

/// 本地审计行：比控制面模型多 `uploaded`，用于商业版增量上报。
#[derive(Debug, Clone, FromRow)]
pub struct LocalAuditRow {
    pub id: i64,
    pub timestamp: i64,
    pub actor_id: String,
    pub actor_ip: String,
    pub event_category: String,
    pub action: String,
    pub target: String,
    pub status: String,
    pub details: String,
    pub uploaded: i64,
}

impl LocalAuditRow {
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

/// 经本节点发布的远程服务（Server 节点视角）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct ServedPublish {
    /// 发布方 Peer ID。
    pub peer_id: String,
    /// 发布方给的服务 ID。
    pub service_id: String,
    /// 服务名（发布方起的名字）。
    pub name: String,
    /// 协议：`tcp` / `udp`。
    pub proto: String,
    /// 本节点分配的入口端口。
    pub remote_port: i64,
    /// 首次发布到的时间（Unix 秒）。
    pub first_seen: i64,
    /// 最近一次发布到的时间（Unix 秒）。
    pub last_seen: i64,
    /// HTTP/HTTPS 发布自动分配的短 CNAME 前缀；其他协议为空。
    #[sqlx(default)]
    pub cname: String,
    /// 该发布绑定的自定义域名（逗号分隔；仅 HTTP/HTTPS）。
    #[sqlx(default)]
    pub custom_domains: String,
}

/// 用户自定义的发布目标（GUI 的"服务器列表管理"）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct CustomServer {
    /// 目标 Peer ID。
    pub peer_id: String,
    /// 用户给它的备注名。
    pub label: String,
    /// 添加时间（Unix 秒）。
    pub created_at: i64,
}

/// 本端作为 **Server 节点**时的对外信息（一行）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct ServerNodeRecord {
    /// 对外 IPv4（由服务端按注册连接来源回填）。
    pub addr4: String,
    /// 对外 IPv6。
    pub addr6: String,
    /// 绑定的域名（可空）。
    pub domain: String,
    /// 入口端口范围下界（含）；0 = 未声明。
    pub port_begin: u16,
    /// 入口端口范围上界（含）；0 = 未声明。
    pub port_end: u16,
}

impl ServerNodeRecord {
    /// 生效的入口端口范围；未声明或首尾颠倒时为 `None`。
    pub fn port_range(&self) -> Option<(u16, u16)> {
        if self.port_begin == 0 || self.port_begin > self.port_end {
            return None;
        }
        Some((self.port_begin, self.port_end))
    }

    /// 转成跨进程契约里的 Server 节点信息。
    pub fn to_server_info(&self) -> common::ServerNodeInfo {
        let range = self.port_range();
        common::ServerNodeInfo {
            addr4: self.addr4.clone(),
            addr6: self.addr6.clone(),
            domain: self.domain.clone(),
            port_range_begin: range.map(|(begin, _)| begin),
            port_range_end: range.map(|(_, end)| end),
        }
    }
}

/// SQLite 连接池封装。所有公开方法都返回 `anyhow::Result`。
#[derive(Debug, Clone)]
pub struct Database {
    pool: SqlitePool,
}

impl Database {
    /// 打开或创建数据库，并确保所需数据表存在（含旧 schema 迁移）。
    pub async fn init(db_path: &str) -> Result<Self> {
        if db_path != ":memory:" {
            if let Some(parent) = std::path::Path::new(db_path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
        }
        let options = SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1) // 简化多连接下 SQLite 的并发写锁问题。
            .connect_with(options)
            .await?;
        let database = Self { pool };
        database.create_tables().await?;
        Ok(database)
    }

    async fn create_tables(&self) -> Result<()> {
        // 旧 schema 先迁移（被动服务补 password 列 / 发布服务改名 /
        self.migrate_passive_services().await?;
        self.migrate_publish_services().await?;
        self.migrate_access_services().await?;
        for statement in [
            r#"
            CREATE TABLE IF NOT EXISTS passive_services (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL DEFAULT '',
                proto TEXT NOT NULL DEFAULT 'tcp',
                localaddr TEXT NOT NULL DEFAULT '127.0.0.1',
                localport INTEGER NOT NULL DEFAULT 0,
                password TEXT NOT NULL DEFAULT '',
                is_published INTEGER NOT NULL DEFAULT 0,
                state TEXT NOT NULL DEFAULT 'Disconnected',
                exinfo TEXT NOT NULL DEFAULT ''
            )
            "#,
            r#"
            CREATE TABLE IF NOT EXISTS publish_services (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL DEFAULT '',
                proto TEXT NOT NULL DEFAULT 'tcp',
                localaddr TEXT NOT NULL DEFAULT '127.0.0.1',
                localport INTEGER NOT NULL DEFAULT 0,
                remotepeerid TEXT NOT NULL DEFAULT '',
                remoteport INTEGER NOT NULL DEFAULT 0,
                state TEXT NOT NULL DEFAULT 'Disconnected',
                disabled INTEGER NOT NULL DEFAULT 0,
                last_error TEXT NOT NULL DEFAULT '',
                updated_at INTEGER NOT NULL DEFAULT 0,
                cname TEXT NOT NULL DEFAULT '',
                domain TEXT NOT NULL DEFAULT '',
                web_port INTEGER NOT NULL DEFAULT 0,
                custom_domains TEXT NOT NULL DEFAULT ''
            )
            "#,
            r#"
            CREATE TABLE IF NOT EXISTS blacklist (
                peer_id TEXT PRIMARY KEY,
                reason TEXT,
                created_at DATETIME
            )
            "#,
            r#"
            CREATE TABLE IF NOT EXISTS rdp_recent (
                service_id TEXT PRIMARY KEY,
                name TEXT NOT NULL DEFAULT '',
                password TEXT NOT NULL DEFAULT '',
                peer_id TEXT NOT NULL DEFAULT '',
                last_seen INTEGER NOT NULL DEFAULT 0
            )
            "#,
            // 准入策略只有一行：mode = blacklist | whitelist | disabled。
            r#"
            CREATE TABLE IF NOT EXISTS access_control (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                mode TEXT NOT NULL DEFAULT 'blacklist'
            )
            "#,
            r#"
            INSERT OR IGNORE INTO access_control (id, mode) VALUES (1, 'blacklist')
            "#,
            r#"
            CREATE TABLE IF NOT EXISTS whitelist (
                peer_id TEXT PRIMARY KEY,
                reason TEXT,
                created_at DATETIME
            )
            "#,
            // 访问服务（ToDesk 访客侧）：id 自增主键，passive_service_id +
            r#"
            CREATE TABLE IF NOT EXISTS access_services (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL DEFAULT '',
                passive_service_id TEXT NOT NULL,
                password TEXT NOT NULL DEFAULT '',
                local_port INTEGER NOT NULL DEFAULT 0,
                state TEXT NOT NULL DEFAULT 'Disconnected',
                exinfo TEXT NOT NULL DEFAULT '',
                updated_at INTEGER NOT NULL DEFAULT 0
            )
            "#,
            // 本机虚拟 IP（阶段二）：一行记录，与服务表解耦。
            r#"
            CREATE TABLE IF NOT EXISTS virtual_ip (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                virtual_ip TEXT NOT NULL,
                assigned_at INTEGER NOT NULL DEFAULT 0
            )
            "#,
            // 本端 Peer 身份（与业务表同库：库文件名不随 Peer ID 变化，
            // 身份行随库一起持久化）。
            r#"
            CREATE TABLE IF NOT EXISTS peer_identity (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                node_id TEXT NOT NULL,
                updated_at INTEGER NOT NULL DEFAULT 0
            )
            "#,
            // 本端作为 Server 节点时的对外信息（一行）：地址、域名与入口
            r#"
            CREATE TABLE IF NOT EXISTS server_node (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                addr4 TEXT NOT NULL DEFAULT '',
                addr6 TEXT NOT NULL DEFAULT '',
                domain TEXT NOT NULL DEFAULT '',
                port_begin INTEGER NOT NULL DEFAULT 0,
                port_end INTEGER NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL DEFAULT 0
            )
            "#,
            // 用户自定义的发布目标（服务器列表管理）：GUI 里手动添加的
            r#"
            CREATE TABLE IF NOT EXISTS custom_servers (
                peer_id TEXT PRIMARY KEY,
                label TEXT NOT NULL DEFAULT '',
                created_at INTEGER NOT NULL DEFAULT 0
            )
            "#,
            // 经**本节点**发布的远程服务（Server 节点视角）。
            r#"
            CREATE TABLE IF NOT EXISTS served_publishes (
                peer_id TEXT NOT NULL,
                service_id TEXT NOT NULL,
                name TEXT NOT NULL DEFAULT '',
                proto TEXT NOT NULL DEFAULT 'tcp',
                remote_port INTEGER NOT NULL DEFAULT 0,
                first_seen INTEGER NOT NULL DEFAULT 0,
                last_seen INTEGER NOT NULL DEFAULT 0,
                cname TEXT NOT NULL DEFAULT '',
                custom_domains TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (peer_id, service_id)
            )
            "#,
            r#"
            CREATE UNIQUE INDEX IF NOT EXISTS idx_served_publishes_cname
                ON served_publishes(cname) WHERE cname <> ''
            "#,
            // 发布方绑定的自定义域名（完整域名 → 回环后端端口）。域名主键
            // 保证同一台服务器上不会有两个服务抢同一个 Host。
            r#"
            CREATE TABLE IF NOT EXISTS served_custom_domains (
                domain TEXT PRIMARY KEY,
                peer_id TEXT NOT NULL,
                service_id TEXT NOT NULL,
                remote_port INTEGER NOT NULL DEFAULT 0
            )
            "#,
            r#"
            CREATE INDEX IF NOT EXISTS idx_served_custom_domains_owner
                ON served_custom_domains(peer_id, service_id)
            "#,
            // 本地审计：普通版最多保留 5 天；uploaded=0 的行由商业版
            r#"
            CREATE TABLE IF NOT EXISTS audit_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp INTEGER NOT NULL,
                actor_id TEXT NOT NULL DEFAULT '',
                actor_ip TEXT NOT NULL DEFAULT '',
                event_category TEXT NOT NULL DEFAULT '',
                action TEXT NOT NULL DEFAULT '',
                target TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'success',
                details TEXT NOT NULL DEFAULT '{}',
                uploaded INTEGER NOT NULL DEFAULT 0
            )
            "#,
            r#"
            CREATE INDEX IF NOT EXISTS idx_audit_logs_timestamp
                ON audit_logs(timestamp)
            "#,
            r#"
            CREATE INDEX IF NOT EXISTS idx_audit_logs_actor_id
                ON audit_logs(actor_id)
            "#,
            r#"
            CREATE INDEX IF NOT EXISTS idx_audit_logs_event_category
                ON audit_logs(event_category)
            "#,
        ] {
            sqlx::query(statement).execute(&self.pool).await?;
        }
        Ok(())
    }

    /// 旧库迁移：补 `exinfo` 列（阶段一扩展字段）。
    async fn migrate_access_services(&self) -> Result<()> {
        for (table, column) in [
            ("passive_services", "exinfo TEXT NOT NULL DEFAULT ''"),
            ("access_services", "exinfo TEXT NOT NULL DEFAULT ''"),
            ("access_services", "name TEXT NOT NULL DEFAULT ''"),
            // 远程桌面最近连接名称（最近连接列表展示与重命名）。
            ("rdp_recent", "name TEXT NOT NULL DEFAULT ''"),
            ("access_services", "updated_at INTEGER NOT NULL DEFAULT 0"),
            ("publish_services", "disabled INTEGER NOT NULL DEFAULT 0"),
            ("publish_services", "last_error TEXT NOT NULL DEFAULT ''"),
            ("publish_services", "updated_at INTEGER NOT NULL DEFAULT 0"),
            ("publish_services", "cname TEXT NOT NULL DEFAULT ''"),
            ("publish_services", "domain TEXT NOT NULL DEFAULT ''"),
            ("publish_services", "web_port INTEGER NOT NULL DEFAULT 0"),
            (
                "publish_services",
                "custom_domains TEXT NOT NULL DEFAULT ''",
            ),
            // HTTP/HTTPS 发布自动分配的 CNAME。
            ("served_publishes", "cname TEXT NOT NULL DEFAULT ''"),
            (
                "served_publishes",
                "custom_domains TEXT NOT NULL DEFAULT ''",
            ),
        ] {
            // 表还不存在（全新库）时跳过：下面 CREATE TABLE 会直接带上新列。
            let exists: i64 = sqlx::query_scalar(&format!(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='{table}'"
            ))
            .fetch_one(&self.pool)
            .await?;
            if exists == 0 {
                continue;
            }
            if let Err(error) = sqlx::query(&format!("ALTER TABLE {table} ADD COLUMN {column}"))
                .execute(&self.pool)
                .await
            {
                if !error.to_string().contains("duplicate column") {
                    return Err(error.into());
                }
            }
        }
        Ok(())
    }

    /// 1. 最老的表（id/password/local_ip/local_port，缺 `state` 列）：
    async fn migrate_passive_services(&self) -> Result<()> {
        let has_table = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='passive_services'",
        )
        .fetch_one(&self.pool)
        .await?;
        if has_table == 0 {
            return Ok(());
        }
        let column_count = |name: &str| {
            let sql = format!(
                "SELECT COUNT(*) FROM pragma_table_info('passive_services') WHERE name='{name}'"
            );
            async move {
                sqlx::query_scalar::<_, i64>(&sql)
                    .fetch_one(&self.pool)
                    .await
            }
        };
        let has_state = column_count("state").await?;
        if has_state == 0 {
            sqlx::query(
                r#"
                CREATE TABLE passive_services_v2 (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL DEFAULT '',
                    proto TEXT NOT NULL DEFAULT 'tcp',
                    localaddr TEXT NOT NULL DEFAULT '127.0.0.1',
                    localport INTEGER NOT NULL DEFAULT 0,
                    password TEXT NOT NULL DEFAULT '',
                    is_published INTEGER NOT NULL DEFAULT 0,
                    state TEXT NOT NULL DEFAULT 'Disconnected'
                )
                "#,
            )
            .execute(&self.pool)
            .await?;
            // 隐式判断发布状态，迁移把这一事实固化成显式的 is_published。
            sqlx::query(
                r#"
                INSERT INTO passive_services_v2
                    (id, name, proto, localaddr, localport, password, is_published, state)
                SELECT id, id, 'tcp', IFNULL(local_ip, '127.0.0.1'),
                       IFNULL(local_port, 0), IFNULL(password, ''),
                       CASE WHEN IFNULL(password, '') <> '' THEN 1 ELSE 0 END,
                       'Disconnected'
                FROM passive_services
                "#,
            )
            .execute(&self.pool)
            .await?;
            sqlx::query("DROP TABLE passive_services")
                .execute(&self.pool)
                .await?;
            sqlx::query("ALTER TABLE passive_services_v2 RENAME TO passive_services")
                .execute(&self.pool)
                .await?;
            tracing::info!("passive_services 已从最旧 schema 迁移（password 保留）");
            return Ok(());
        }
        let has_password = column_count("password").await?;
        if has_password == 0 {
            sqlx::query(
                "ALTER TABLE passive_services ADD COLUMN password TEXT NOT NULL DEFAULT ''",
            )
            .execute(&self.pool)
            .await?;
            tracing::info!("passive_services 已补上 password 列（既有行待注册回填）");
        }
        // `is_published`：显式的发布状态标识，取代"用 password 是否为空
        let has_published = column_count("is_published").await?;
        if has_published == 0 {
            sqlx::query(
                "ALTER TABLE passive_services ADD COLUMN is_published INTEGER NOT NULL DEFAULT 0",
            )
            .execute(&self.pool)
            .await?;
            sqlx::query("UPDATE passive_services SET is_published = 1 WHERE password <> ''")
                .execute(&self.pool)
                .await?;
            tracing::info!("passive_services 已补上 is_published 列（按 password 非空回填）");
        }
        Ok(())
    }

    /// 旧表 `public_services` → `publish_services`（Ngrok 模式改名）。
    async fn migrate_publish_services(&self) -> Result<()> {
        let has_old = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='public_services'",
        )
        .fetch_one(&self.pool)
        .await?;
        if has_old == 0 {
            return Ok(());
        }
        let has_new = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='publish_services'",
        )
        .fetch_one(&self.pool)
        .await?;
        if has_new > 0 {
            // 两个表都在（异常残留）：新表为准，旧表原样留着不删数据。
            tracing::warn!("public_services 与 publish_services 同时存在，保留新表不动旧表");
            return Ok(());
        }
        sqlx::query("ALTER TABLE public_services RENAME TO publish_services")
            .execute(&self.pool)
            .await?;
        tracing::info!("public_services 已迁移改名为 publish_services");
        Ok(())
    }

    // ---------- passive_services（ToDesk 模式） ----------

    pub async fn list_passive_services(&self) -> Result<Vec<PassiveService>> {
        Ok(sqlx::query_as::<_, PassiveService>(
            "SELECT id, name, proto, localaddr, localport, password, is_published, state, exinfo \
             FROM passive_services ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_passive_service_by_id(&self, id: &str) -> Result<Option<PassiveService>> {
        Ok(sqlx::query_as::<_, PassiveService>(
            "SELECT id, name, proto, localaddr, localport, password, is_published, state, exinfo \
             FROM passive_services WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// 新增一条被动服务记录，返回其 ID。
    pub async fn add_passive_service(&self, service: &PassiveService) -> Result<String> {
        sqlx::query(
            r#"
            INSERT INTO passive_services
                (id, name, proto, localaddr, localport, password, is_published, state, exinfo)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&service.id)
        .bind(&service.name)
        .bind(&service.proto)
        .bind(&service.localaddr)
        .bind(service.localport)
        .bind(&service.password)
        .bind(service.is_published)
        .bind(&service.state)
        .bind(&service.exinfo)
        .execute(&self.pool)
        .await?;
        Ok(service.id.clone())
    }

    /// 更新服务记录，返回被更新的 ID；无记录时返回 `None`。
    pub async fn update_passive_service(&self, service: &PassiveService) -> Result<Option<String>> {
        let affected = sqlx::query(
            r#"
            UPDATE passive_services
            SET name = ?, proto = ?, localaddr = ?, localport = ?, password = ?,
                is_published = ?, state = ?, exinfo = ?
            WHERE id = ?
            "#,
        )
        .bind(&service.name)
        .bind(&service.proto)
        .bind(&service.localaddr)
        .bind(service.localport)
        .bind(&service.password)
        .bind(service.is_published)
        .bind(&service.state)
        .bind(&service.exinfo)
        .bind(&service.id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok((affected > 0).then(|| service.id.clone()))
    }

    /// 只更新单个被动服务的状态；无记录时返回 false。
    pub async fn update_passive_service_state(&self, id: &str, state: &str) -> Result<bool> {
        let affected = sqlx::query("UPDATE passive_services SET state = ? WHERE id = ?")
            .bind(state)
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// 应用注册分配的身份：改写服务 ID、回填访问密码，并把显式的
    pub async fn update_passive_service_identity(
        &self,
        old_id: &str,
        new_id: &str,
        password: &str,
    ) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE passive_services SET id = ?, password = ?, is_published = 1 WHERE id = ?",
        )
        .bind(new_id)
        .bind(password)
        .bind(old_id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// 删除服务记录；无记录时返回 false。
    pub async fn delete_passive_service(&self, id: &str) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM passive_services WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    // ---------- publish_services（Ngrok 模式） ----------

    pub async fn list_publish_services(&self) -> Result<Vec<PublishService>> {
        Ok(sqlx::query_as::<_, PublishService>(
            "SELECT id, name, proto, localaddr, localport, remotepeerid, remoteport, state, disabled, last_error, updated_at, cname, domain, web_port, custom_domains \
             FROM publish_services ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_publish_service_by_id(&self, id: &str) -> Result<Option<PublishService>> {
        Ok(sqlx::query_as::<_, PublishService>(
            "SELECT id, name, proto, localaddr, localport, remotepeerid, remoteport, state, disabled, last_error, updated_at, cname, domain, web_port, custom_domains \
             FROM publish_services WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// 新增一条发布服务记录，返回其 ID。相同 ID 已存在时返回唯一约束错误。
    pub async fn add_publish_service(&self, service: &PublishService) -> Result<String> {
        sqlx::query(
            r#"
            INSERT INTO publish_services
                (id, name, proto, localaddr, localport, remotepeerid, remoteport, state,
                 disabled, last_error, updated_at, cname, domain, web_port, custom_domains)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, strftime('%s','now'), ?, ?, ?, ?)
            "#,
        )
        .bind(&service.id)
        .bind(&service.name)
        .bind(&service.proto)
        .bind(&service.localaddr)
        .bind(service.localport)
        .bind(&service.remotepeerid)
        .bind(service.remoteport)
        .bind(&service.state)
        .bind(service.disabled)
        .bind(&service.last_error)
        .bind(&service.cname)
        .bind(&service.domain)
        .bind(service.web_port)
        .bind(&service.custom_domains)
        .execute(&self.pool)
        .await?;
        Ok(service.id.clone())
    }

    /// 更新发布服务记录，返回被更新的 ID；无记录时返回 `None`。
    pub async fn update_publish_service(&self, service: &PublishService) -> Result<Option<String>> {
        let affected = sqlx::query(
            r#"
            UPDATE publish_services
            SET name = ?, proto = ?, localaddr = ?, localport = ?,
                remotepeerid = ?, remoteport = ?, state = ?, disabled = ?,
                last_error = ?, updated_at = strftime('%s','now'), cname = ?, domain = ?,
                web_port = ?, custom_domains = ?
            WHERE id = ?
            "#,
        )
        .bind(&service.name)
        .bind(&service.proto)
        .bind(&service.localaddr)
        .bind(service.localport)
        .bind(&service.remotepeerid)
        .bind(service.remoteport)
        .bind(&service.state)
        .bind(service.disabled)
        .bind(&service.last_error)
        .bind(&service.cname)
        .bind(&service.domain)
        .bind(service.web_port)
        .bind(&service.custom_domains)
        .bind(&service.id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok((affected > 0).then(|| service.id.clone()))
    }

    /// 只更新单个发布服务的状态；无记录时返回 false。
    pub async fn update_publish_service_state(&self, id: &str, state: &str) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE publish_services SET state = ?, updated_at = strftime('%s','now') WHERE id = ?",
        )
        .bind(state)
        .bind(id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    pub async fn update_publish_service_error(&self, id: &str, error: &str) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE publish_services SET last_error = ?, updated_at = strftime('%s','now') WHERE id = ?",
        )
        .bind(error)
        .bind(id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// 停止/恢复发布服务（disabled = 1 停止、0 恢复）。
    pub async fn update_publish_service_disabled(&self, id: &str, disabled: i64) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE publish_services SET disabled = ?, updated_at = strftime('%s','now') WHERE id = ?",
        )
        .bind(disabled)
        .bind(id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// 持久化对端分配的发布端口（remoteport = 0 的自动分配结果）。
    pub async fn update_publish_service_remote_port(&self, id: &str, port: u16) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE publish_services SET remoteport = ?, updated_at = strftime('%s','now') WHERE id = ?",
        )
        .bind(i64::from(port))
        .bind(id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// 删除发布服务记录；无记录时返回 false。
    pub async fn delete_publish_service(&self, id: &str) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM publish_services WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    // ---------- access_services（ToDesk 访客侧） ----------

    pub async fn list_access_services(&self) -> Result<Vec<AccessService>> {
        Ok(sqlx::query_as::<_, AccessService>(
            "SELECT id, name, passive_service_id, password, local_port, state, exinfo, updated_at \
             FROM access_services ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_access_service_by_id(&self, id: i64) -> Result<Option<AccessService>> {
        Ok(sqlx::query_as::<_, AccessService>(
            "SELECT id, name, passive_service_id, password, local_port, state, exinfo, updated_at \
             FROM access_services WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// 按目标被动服务 ID 查访问记录（可能多条）。
    pub async fn list_access_services_by_passive_id(
        &self,
        passive_service_id: &str,
    ) -> Result<Vec<AccessService>> {
        Ok(sqlx::query_as::<_, AccessService>(
            "SELECT id, name, passive_service_id, password, local_port, state, exinfo, updated_at \
             FROM access_services WHERE passive_service_id = ? ORDER BY id",
        )
        .bind(passive_service_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// 新增一条访问记录，返回自增主键（即该服务的 ID）。
    pub async fn add_access_service(&self, service: &AccessService) -> Result<i64> {
        let mut connection = self.pool.acquire().await?;
        let result = sqlx::query(
            r#"
            INSERT INTO access_services
                (name, passive_service_id, password, local_port, state, exinfo, updated_at)
            VALUES (?, ?, ?, ?, ?, ?, strftime('%s','now'))
            "#,
        )
        .bind(&service.name)
        .bind(&service.passive_service_id)
        .bind(&service.password)
        .bind(service.local_port)
        .bind(&service.state)
        .bind(&service.exinfo)
        .execute(&mut *connection)
        .await?;
        Ok(result.last_insert_rowid())
    }

    /// 更新访问记录，返回被更新的 ID；无记录时返回 `None`。
    pub async fn update_access_service(&self, service: &AccessService) -> Result<Option<i64>> {
        let affected = sqlx::query(
            r#"
            UPDATE access_services
            SET name = ?, passive_service_id = ?, password = ?, local_port = ?, state = ?,
                exinfo = ?, updated_at = strftime('%s','now')
            WHERE id = ?
            "#,
        )
        .bind(&service.name)
        .bind(&service.passive_service_id)
        .bind(&service.password)
        .bind(service.local_port)
        .bind(&service.state)
        .bind(&service.exinfo)
        .bind(service.id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok((affected > 0).then_some(service.id))
    }

    /// 只更新访问记录的显示名称；无记录时返回 false。
    pub async fn rename_access_service(&self, id: i64, name: &str) -> Result<bool> {
        let affected = sqlx::query("UPDATE access_services SET name = ? WHERE id = ?")
            .bind(name)
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// 只更新远程桌面最近连接记录的显示名称；无记录时返回 false。
    pub async fn rename_rdp_recent(&self, service_id: &str, name: &str) -> Result<bool> {
        let affected = sqlx::query("UPDATE rdp_recent SET name = ? WHERE service_id = ?")
            .bind(name)
            .bind(service_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// 只更新单个访问服务的 `exinfo`；无记录时返回 false。
    pub async fn update_access_service_exinfo(&self, id: i64, exinfo: &str) -> Result<bool> {
        let affected = sqlx::query("UPDATE access_services SET exinfo = ? WHERE id = ?")
            .bind(exinfo)
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// 只更新单个被动服务的 `exinfo`；无记录时返回 false。
    pub async fn update_passive_service_exinfo(&self, id: &str, exinfo: &str) -> Result<bool> {
        let affected = sqlx::query("UPDATE passive_services SET exinfo = ? WHERE id = ?")
            .bind(exinfo)
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    // ---------- virtual_ip（阶段二） ----------

    /// 读取本机虚拟 IP；未分配时返回 `None`。
    pub async fn peer_identity(&self) -> Result<Option<String>> {
        Ok(
            sqlx::query_scalar::<_, String>("SELECT node_id FROM peer_identity WHERE id = 1")
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// 保存本端 Peer ID（`--node-id` 覆盖或服务端新分配后都走这里）。
    pub async fn set_peer_identity(&self, node_id: &str, updated_at: i64) -> Result<()> {
        sqlx::query(
            "INSERT INTO peer_identity (id, node_id, updated_at) VALUES (1, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET node_id = excluded.node_id, \
             updated_at = excluded.updated_at",
        )
        .bind(node_id)
        .bind(updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 只有当尚无记录时才写入（服务端分配的 ID 不该被旧记录覆盖）。
    pub async fn insert_peer_identity_if_absent(
        &self,
        node_id: &str,
        updated_at: i64,
    ) -> Result<()> {
        sqlx::query(
            "INSERT OR IGNORE INTO peer_identity (id, node_id, updated_at) VALUES (1, ?, ?)",
        )
        .bind(node_id)
        .bind(updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 清除本端 Peer ID：退出登录/重置身份时用，下次启动向服务端申请新 ID。
    pub async fn clear_peer_identity(&self) -> Result<()> {
        sqlx::query("DELETE FROM peer_identity")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 从旧版独立身份库迁移 Peer ID 到本库（升级路径：旧版本把身份单独存
    /// 一个 `taromesh-identity.db`）。本库已有身份或旧库不存在/为空时不动。
    pub async fn migrate_legacy_identity(&self, legacy_path: &str) -> Result<bool> {
        if self.peer_identity().await?.is_some() {
            return Ok(false);
        }
        // 旧库不存在时直接跳过：`Database::init` 会凭空建一个空库，
        // 不能让每次全新安装都留下一个无意义的遗留文件。
        if !std::path::Path::new(legacy_path).exists() {
            return Ok(false);
        }
        let Ok(legacy) = Database::init(legacy_path).await else {
            return Ok(false);
        };
        let Some(node_id) = legacy.peer_identity().await? else {
            return Ok(false);
        };
        let updated_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs() as i64)
            .unwrap_or_default();
        self.set_peer_identity(&node_id, updated_at).await?;
        Ok(true)
    }

    // ---------- server_node（本端作为 Server 节点的对外信息） ----------

    /// 读取本端作为 Server 节点的登记信息；未以 Server 模式启动过则
    pub async fn server_node(&self) -> Result<Option<ServerNodeRecord>> {
        Ok(sqlx::query_as::<_, ServerNodeRecord>(
            "SELECT addr4, addr6, domain, port_begin, port_end FROM server_node WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await?)
    }

    /// 持久化本端作为 Server 节点的登记信息（幂等，覆盖同一条）。
    pub async fn set_server_node(&self, record: &ServerNodeRecord, updated_at: i64) -> Result<()> {
        sqlx::query(
            "INSERT INTO server_node (id, addr4, addr6, domain, port_begin, port_end, updated_at) \
             VALUES (1, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET addr4 = excluded.addr4, addr6 = excluded.addr6, \
             domain = excluded.domain, port_begin = excluded.port_begin, \
             port_end = excluded.port_end, updated_at = excluded.updated_at",
        )
        .bind(&record.addr4)
        .bind(&record.addr6)
        .bind(&record.domain)
        .bind(i64::from(record.port_begin))
        .bind(i64::from(record.port_end))
        .bind(updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ---------- custom_servers（用户自定义的发布目标） ----------

    /// 列出全部自定义发布目标。
    pub async fn list_custom_servers(&self) -> Result<Vec<CustomServer>> {
        Ok(sqlx::query_as::<_, CustomServer>(
            "SELECT peer_id, label, created_at FROM custom_servers ORDER BY peer_id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// 添加一个自定义发布目标（幂等：已存在则更新标签）。
    pub async fn add_custom_server(
        &self,
        peer_id: &str,
        label: &str,
        created_at: i64,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO custom_servers (peer_id, label, created_at) VALUES (?, ?, ?) \
             ON CONFLICT(peer_id) DO UPDATE SET label = excluded.label",
        )
        .bind(peer_id)
        .bind(label)
        .bind(created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 删除一个自定义发布目标；返回是否真的删掉了。
    pub async fn delete_custom_server(&self, peer_id: &str) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM custom_servers WHERE peer_id = ?")
            .bind(peer_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    // ---------- served_publishes（经本节点发布的远程服务） ----------

    /// 记录一条"远程 Peer 把服务发布到本节点"的记录。
    ///
    /// `custom_domains` 是已归一化的完整域名列表（仅 HTTP/HTTPS 生效）。
    #[allow(clippy::too_many_arguments)]
    pub async fn record_served_publish(
        &self,
        peer_id: &str,
        service_id: &str,
        name: &str,
        proto: &str,
        remote_port: i64,
        requested_cname: &str,
        custom_domains: &[String],
        now: i64,
    ) -> Result<Option<String>> {
        let joined = custom_domains.join(",");
        sqlx::query(
            "INSERT INTO served_publishes \
             (peer_id, service_id, name, proto, remote_port, first_seen, last_seen, custom_domains) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(peer_id, service_id) DO UPDATE SET \
             name = excluded.name, proto = excluded.proto, \
             remote_port = excluded.remote_port, last_seen = excluded.last_seen, \
             custom_domains = excluded.custom_domains",
        )
        .bind(peer_id)
        .bind(service_id)
        .bind(name)
        .bind(proto)
        .bind(remote_port)
        .bind(now)
        .bind(now)
        .bind(&joined)
        .execute(&self.pool)
        .await?;

        // 自定义域名只对泛域名入口的发布有意义（HTTP/HTTPS/WS/WSS）；其余协议清空残留映射。
        sqlx::query("DELETE FROM served_custom_domains WHERE peer_id = ? AND service_id = ?")
            .bind(peer_id)
            .bind(service_id)
            .execute(&self.pool)
            .await?;
        if common::is_web_publish_proto(proto) {
            for domain in custom_domains {
                sqlx::query(
                    "INSERT INTO served_custom_domains (domain, peer_id, service_id, remote_port) \
                     VALUES (?, ?, ?, ?) \
                     ON CONFLICT(domain) DO UPDATE SET peer_id = excluded.peer_id, \
                     service_id = excluded.service_id, remote_port = excluded.remote_port",
                )
                .bind(domain)
                .bind(peer_id)
                .bind(service_id)
                .bind(remote_port)
                .execute(&self.pool)
                .await?;
            }
        }

        if !common::is_web_publish_proto(proto) {
            return Ok(None);
        }
        let existing: String = sqlx::query_scalar(
            "SELECT cname FROM served_publishes WHERE peer_id = ? AND service_id = ?",
        )
        .bind(peer_id)
        .bind(service_id)
        .fetch_one(&self.pool)
        .await?;
        if !existing.is_empty() {
            return Ok(Some(existing));
        }
        // 发布方上次拿到的短码：格式合法且未被其它发布占用时复用。
        let requested = requested_cname.trim().to_ascii_lowercase();
        if Self::valid_served_cname(&requested) {
            let occupied: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM served_publishes \
                 WHERE cname = ? AND NOT (peer_id = ? AND service_id = ?)",
            )
            .bind(&requested)
            .bind(peer_id)
            .bind(service_id)
            .fetch_one(&self.pool)
            .await?;
            if occupied == 0 {
                sqlx::query(
                    "UPDATE served_publishes SET cname = ? \
                     WHERE peer_id = ? AND service_id = ?",
                )
                .bind(&requested)
                .bind(peer_id)
                .bind(service_id)
                .execute(&self.pool)
                .await?;
                return Ok(Some(requested));
            }
            tracing::info!(
                %requested,
                %peer_id,
                %service_id,
                "请求复用的短码已被其它发布占用，重新分配"
            );
        }
        let cname = self.allocate_served_cname().await?;
        sqlx::query("UPDATE served_publishes SET cname = ? WHERE peer_id = ? AND service_id = ?")
            .bind(&cname)
            .bind(peer_id)
            .bind(service_id)
            .execute(&self.pool)
            .await?;
        Ok(Some(cname))
    }

    /// 短码格式：5 位小写字母/数字（与 [`Self::allocate_served_cname`] 一致）。
    pub fn valid_served_cname(code: &str) -> bool {
        code.len() == 5
            && code
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    }

    /// 为一个 HTTP/HTTPS 发布生成全局唯一短码（5 位小写字母+数字）。
    async fn allocate_served_cname(&self) -> Result<String> {
        const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
        for _ in 0..32 {
            let bytes = uuid::Uuid::new_v4().into_bytes();
            let code: String = bytes
                .iter()
                .take(5)
                .map(|byte| ALPHABET[*byte as usize % ALPHABET.len()] as char)
                .collect();
            let exists: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM served_publishes WHERE cname = ?")
                    .bind(&code)
                    .fetch_one(&self.pool)
                    .await?;
            if exists == 0 {
                return Ok(code);
            }
        }
        anyhow::bail!("无法分配唯一 CNAME（连续冲突）")
    }

    /// 该自定义域名是否已被**其它**发布占用。
    pub async fn custom_domain_owner(&self, domain: &str) -> Result<Option<(String, String)>> {
        Ok(
            sqlx::query_as(
                "SELECT peer_id, service_id FROM served_custom_domains WHERE domain = ?",
            )
            .bind(domain)
            .fetch_optional(&self.pool)
            .await?,
        )
    }

    /// 按自定义域名反查回环后端端口（HTTP 代理路由兜底）。
    pub async fn served_publish_by_custom_domain(&self, domain: &str) -> Result<Option<i64>> {
        Ok(
            sqlx::query_scalar("SELECT remote_port FROM served_custom_domains WHERE domain = ?")
                .bind(domain)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// 某条发布绑定的自定义域名列表。
    pub async fn served_custom_domains_for(
        &self,
        peer_id: &str,
        service_id: &str,
    ) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT domain FROM served_custom_domains \
             WHERE peer_id = ? AND service_id = ? ORDER BY domain",
        )
        .bind(peer_id)
        .bind(service_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// 按 CNAME 反查发布记录（HTTP 代理路由兜底）。
    pub async fn served_publish_by_cname(&self, cname: &str) -> Result<Option<ServedPublish>> {
        Ok(sqlx::query_as::<_, ServedPublish>(
            "SELECT peer_id, service_id, name, proto, remote_port, first_seen, last_seen, cname, custom_domains \
             FROM served_publishes WHERE cname = ?",
        )
        .bind(cname)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// 按 (peer, service) 取一条经本节点发布的记录。
    pub async fn served_publish(
        &self,
        peer_id: &str,
        service_id: &str,
    ) -> Result<Option<ServedPublish>> {
        Ok(sqlx::query_as::<_, ServedPublish>(
            "SELECT peer_id, service_id, name, proto, remote_port, first_seen, last_seen, cname, custom_domains \
             FROM served_publishes WHERE peer_id = ? AND service_id = ?",
        )
        .bind(peer_id)
        .bind(service_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// 服务端改入口端口（TCP/UDP）：同时更新自定义域名映射里的端口。
    pub async fn update_served_publish_port(
        &self,
        peer_id: &str,
        service_id: &str,
        remote_port: i64,
        now: i64,
    ) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE served_publishes SET remote_port = ?, last_seen = ? \
             WHERE peer_id = ? AND service_id = ?",
        )
        .bind(remote_port)
        .bind(now)
        .bind(peer_id)
        .bind(service_id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        sqlx::query(
            "UPDATE served_custom_domains SET remote_port = ? WHERE peer_id = ? AND service_id = ?",
        )
        .bind(remote_port)
        .bind(peer_id)
        .bind(service_id)
        .execute(&self.pool)
        .await?;
        Ok(affected > 0)
    }

    /// 服务端改 HTTP/HTTPS 短码。
    pub async fn update_served_publish_cname(
        &self,
        peer_id: &str,
        service_id: &str,
        cname: &str,
        now: i64,
    ) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE served_publishes SET cname = ?, last_seen = ? \
             WHERE peer_id = ? AND service_id = ?",
        )
        .bind(cname)
        .bind(now)
        .bind(peer_id)
        .bind(service_id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// 删除一条发布记录（含自定义域名映射）；返回原 CNAME。
    pub async fn remove_served_publish(
        &self,
        peer_id: &str,
        service_id: &str,
    ) -> Result<Option<String>> {
        let cname: Option<String> = sqlx::query_scalar(
            "SELECT cname FROM served_publishes WHERE peer_id = ? AND service_id = ?",
        )
        .bind(peer_id)
        .bind(service_id)
        .fetch_optional(&self.pool)
        .await?;
        sqlx::query("DELETE FROM served_publishes WHERE peer_id = ? AND service_id = ?")
            .bind(peer_id)
            .bind(service_id)
            .execute(&self.pool)
            .await?;
        sqlx::query("DELETE FROM served_custom_domains WHERE peer_id = ? AND service_id = ?")
            .bind(peer_id)
            .bind(service_id)
            .execute(&self.pool)
            .await?;
        Ok(cname.filter(|value| !value.is_empty()))
    }

    pub async fn list_served_publishes(&self) -> Result<Vec<ServedPublish>> {
        Ok(sqlx::query_as::<_, ServedPublish>(
            "SELECT peer_id, service_id, name, proto, remote_port, first_seen, last_seen, cname, custom_domains \
             FROM served_publishes ORDER BY last_seen DESC, peer_id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// 标记用户本端的虚拟 IP（与 `virtual_ip` 表同一套语义）。
    pub async fn virtual_ip(&self) -> Result<Option<String>> {
        Ok(
            sqlx::query_scalar::<_, String>("SELECT virtual_ip FROM virtual_ip WHERE id = 1")
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// 持久化本机虚拟 IP（幂等：重复写入覆盖同一条，`id` 恒为 1）。
    pub async fn set_virtual_ip(&self, virtual_ip: &str, assigned_at: i64) -> Result<()> {
        sqlx::query(
            "INSERT INTO virtual_ip (id, virtual_ip, assigned_at) VALUES (1, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET virtual_ip = excluded.virtual_ip, \
             assigned_at = excluded.assigned_at",
        )
        .bind(virtual_ip)
        .bind(assigned_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 只更新单个访问服务的状态；无记录时返回 false。
    pub async fn update_access_service_state(&self, id: i64, state: &str) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE access_services SET state = ?, updated_at = strftime('%s','now') WHERE id = ?",
        )
        .bind(state)
        .bind(id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// 持久化本地入口实际监听端口（端口冲突 +1 递增后的结果）。
    pub async fn update_access_service_local_port(&self, id: i64, port: u16) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE access_services SET local_port = ?, updated_at = strftime('%s','now') WHERE id = ?",
        )
        .bind(i64::from(port))
        .bind(id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// 删除访问记录；无记录时返回 false。
    pub async fn delete_access_service(&self, id: i64) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM access_services WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    // ---------- blacklist ----------

    pub async fn add_to_blacklist(&self, peer_id: &str, reason: &str) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO blacklist (peer_id, reason, created_at)
            VALUES (?, ?, CURRENT_TIMESTAMP)
            ON CONFLICT(peer_id) DO UPDATE SET
                reason = excluded.reason,
                created_at = excluded.created_at
            "#,
        )
        .bind(peer_id)
        .bind(reason)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn is_peer_blacklisted(&self, peer_id: &str) -> Result<bool> {
        let exists =
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM blacklist WHERE peer_id = ?")
                .bind(peer_id)
                .fetch_one(&self.pool)
                .await?;
        Ok(exists > 0)
    }

    pub async fn get_blacklist_entry(&self, peer_id: &str) -> Result<Option<BlacklistEntry>> {
        Ok(sqlx::query_as::<_, BlacklistEntry>(
            "SELECT peer_id, reason, created_at FROM blacklist WHERE peer_id = ?",
        )
        .bind(peer_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn list_blacklist(&self) -> Result<Vec<BlacklistEntry>> {
        Ok(sqlx::query_as::<_, BlacklistEntry>(
            "SELECT peer_id, reason, created_at FROM blacklist ORDER BY peer_id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Insert or refresh one remote-desktop history row.
    pub async fn upsert_rdp_recent(
        &self,
        service_id: &str,
        name: &str,
        password: &str,
        peer_id: &str,
        last_seen: i64,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO rdp_recent (service_id, name, password, peer_id, last_seen) \
             VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT(service_id) DO UPDATE SET \
                name = CASE WHEN excluded.name <> '' THEN excluded.name ELSE rdp_recent.name END, \
                password = excluded.password, \
                peer_id = excluded.peer_id, \
                last_seen = excluded.last_seen",
        )
        .bind(service_id)
        .bind(name)
        .bind(password)
        .bind(peer_id)
        .bind(last_seen)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 读取最近连接记录；名称缺失（旧库）时返回空串，由界面回退显示 ID。
    pub async fn list_rdp_recent(&self, limit: i64) -> Result<Vec<RdpRecent>> {
        Ok(sqlx::query_as::<_, RdpRecent>(
            "SELECT service_id, name, password, peer_id, last_seen FROM rdp_recent \
             ORDER BY last_seen DESC LIMIT ?",
        )
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn remove_rdp_recent(&self, service_id: &str) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM rdp_recent WHERE service_id = ?")
            .bind(service_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    pub async fn remove_from_blacklist(&self, peer_id: &str) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM blacklist WHERE peer_id = ?")
            .bind(peer_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    // ---------- access control (blacklist / whitelist) ----------

    pub async fn access_control_mode(&self) -> Result<AccessControlMode> {
        let mode = sqlx::query_scalar::<_, String>("SELECT mode FROM access_control WHERE id = 1")
            .fetch_optional(&self.pool)
            .await?;
        Ok(AccessControlMode::from_db(
            mode.as_deref().unwrap_or("blacklist"),
        ))
    }

    pub async fn access_control(&self) -> Result<AccessControl> {
        Ok(self.access_control_mode().await?.access_control())
    }

    /// 设置准入策略。黑名单和白名单互斥；两者都 false 表示关闭准入控制。
    pub async fn set_access_control(
        &self,
        blacklist_enabled: bool,
        whitelist_enabled: bool,
    ) -> Result<()> {
        if blacklist_enabled && whitelist_enabled {
            anyhow::bail!("黑名单和白名单不能同时开启");
        }
        let mode = if whitelist_enabled {
            AccessControlMode::Whitelist
        } else if blacklist_enabled {
            AccessControlMode::Blacklist
        } else {
            AccessControlMode::Disabled
        };
        sqlx::query(
            r#"
            INSERT INTO access_control (id, mode) VALUES (1, ?)
            ON CONFLICT(id) DO UPDATE SET mode = excluded.mode
            "#,
        )
        .bind(mode.as_db())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 对端是否被当前准入策略拒绝。
    pub async fn peer_access_denied(&self, peer_id: &str) -> Result<Option<AccessDeniedReason>> {
        match self.access_control_mode().await? {
            AccessControlMode::Blacklist => {
                if self.is_peer_blacklisted(peer_id).await? {
                    Ok(Some(AccessDeniedReason::Blacklist))
                } else {
                    Ok(None)
                }
            }
            AccessControlMode::Whitelist => {
                if self.is_peer_whitelisted(peer_id).await? {
                    Ok(None)
                } else {
                    Ok(Some(AccessDeniedReason::NotWhitelisted))
                }
            }
            AccessControlMode::Disabled => Ok(None),
        }
    }

    /// 当前生效的黑名单（仅黑名单模式）。白名单/关闭模式下返回空，
    pub async fn active_blacklist(&self) -> Result<Vec<String>> {
        if self.access_control_mode().await? != AccessControlMode::Blacklist {
            return Ok(Vec::new());
        }
        Ok(self
            .list_blacklist()
            .await?
            .into_iter()
            .map(|entry| entry.peer_id)
            .collect())
    }

    pub async fn add_to_whitelist(&self, peer_id: &str, reason: &str) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO whitelist (peer_id, reason, created_at)
            VALUES (?, ?, CURRENT_TIMESTAMP)
            ON CONFLICT(peer_id) DO UPDATE SET
                reason = excluded.reason,
                created_at = excluded.created_at
            "#,
        )
        .bind(peer_id)
        .bind(reason)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn is_peer_whitelisted(&self, peer_id: &str) -> Result<bool> {
        let exists =
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM whitelist WHERE peer_id = ?")
                .bind(peer_id)
                .fetch_one(&self.pool)
                .await?;
        Ok(exists > 0)
    }

    pub async fn get_whitelist_entry(&self, peer_id: &str) -> Result<Option<WhitelistEntry>> {
        Ok(sqlx::query_as::<_, WhitelistEntry>(
            "SELECT peer_id, reason, created_at FROM whitelist WHERE peer_id = ?",
        )
        .bind(peer_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn list_whitelist(&self) -> Result<Vec<WhitelistEntry>> {
        Ok(sqlx::query_as::<_, WhitelistEntry>(
            "SELECT peer_id, reason, created_at FROM whitelist ORDER BY peer_id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn remove_from_whitelist(&self, peer_id: &str) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM whitelist WHERE peer_id = ?")
            .bind(peer_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    // ---------- audit_logs (local, 5-day retention) ----------

    pub async fn append_local_audit(&self, event: &NewAuditLog) -> Result<i64> {
        let details = serde_json::to_string(&event.details).unwrap_or_else(|_| "{}".to_owned());
        let result = sqlx::query(
            "INSERT INTO audit_logs \
             (timestamp, actor_id, actor_ip, event_category, action, target, status, details, uploaded) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0)",
        )
        .bind(event.timestamp)
        .bind(&event.actor_id)
        .bind(&event.actor_ip)
        .bind(&event.event_category)
        .bind(&event.action)
        .bind(&event.target)
        .bind(&event.status)
        .bind(details)
        .execute(&self.pool)
        .await?;
        Ok(result.last_insert_rowid())
    }

    pub async fn query_local_audit(
        &self,
        filter: &AuditLogFilter,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<AuditLog>, i64)> {
        let (rows, total) = self
            .local_audit_page(filter, limit.clamp(1, 500), offset.max(0))
            .await?;
        Ok((
            rows.into_iter().map(LocalAuditRow::into_log).collect(),
            total,
        ))
    }

    pub async fn pending_local_audit(&self, limit: i64) -> Result<Vec<(i64, AuditLog)>> {
        let rows = sqlx::query_as::<_, LocalAuditRow>(
            "SELECT id, timestamp, actor_id, actor_ip, event_category, action, target, \
             status, details, uploaded FROM audit_logs WHERE uploaded = 0 \
             ORDER BY id ASC LIMIT ?",
        )
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let id = row.id;
                (id, row.into_log())
            })
            .collect())
    }

    pub async fn mark_local_audit_uploaded(&self, ids: &[i64]) -> Result<()> {
        for id in ids {
            sqlx::query("UPDATE audit_logs SET uploaded = 1 WHERE id = ?")
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    pub async fn purge_local_audit_before(&self, cutoff: i64) -> Result<u64> {
        let result = sqlx::query("DELETE FROM audit_logs WHERE timestamp < ?")
            .bind(cutoff)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }

    async fn local_audit_page(
        &self,
        filter: &AuditLogFilter,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<LocalAuditRow>, i64)> {
        let count_sql = "SELECT COUNT(*) FROM audit_logs WHERE \
            (? IS NULL OR timestamp >= ?) AND (? IS NULL OR timestamp <= ?) AND \
            (? IS NULL OR actor_id = ?) AND (? IS NULL OR event_category = ?) AND \
            (? IS NULL OR action = ?) AND (? IS NULL OR status = ?) AND \
            (? IS NULL OR target = ?)";
        let count = sqlx::query_scalar::<_, i64>(count_sql)
            .bind(filter.from)
            .bind(filter.from)
            .bind(filter.to)
            .bind(filter.to)
            .bind(&filter.actor_id)
            .bind(&filter.actor_id)
            .bind(&filter.event_category)
            .bind(&filter.event_category)
            .bind(&filter.action)
            .bind(&filter.action)
            .bind(&filter.status)
            .bind(&filter.status)
            .bind(&filter.target)
            .bind(&filter.target)
            .fetch_one(&self.pool)
            .await?;
        let list_sql = "SELECT id, timestamp, actor_id, actor_ip, event_category, action, \
            target, status, details, uploaded FROM audit_logs WHERE \
            (? IS NULL OR timestamp >= ?) AND (? IS NULL OR timestamp <= ?) AND \
            (? IS NULL OR actor_id = ?) AND (? IS NULL OR event_category = ?) AND \
            (? IS NULL OR action = ?) AND (? IS NULL OR status = ?) AND \
            (? IS NULL OR target = ?) \
            ORDER BY timestamp DESC, id DESC LIMIT ? OFFSET ?";
        let rows = sqlx::query_as::<_, LocalAuditRow>(list_sql)
            .bind(filter.from)
            .bind(filter.from)
            .bind(filter.to)
            .bind(filter.to)
            .bind(&filter.actor_id)
            .bind(&filter.actor_id)
            .bind(&filter.event_category)
            .bind(&filter.event_category)
            .bind(&filter.action)
            .bind(&filter.action)
            .bind(&filter.status)
            .bind(&filter.status)
            .bind(&filter.target)
            .bind(&filter.target)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;
        Ok((rows, count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db_path(tag: &str) -> String {
        std::env::temp_dir()
            .join(format!("taromesh-client-{tag}-{}.db", uuid::Uuid::new_v4()))
            .to_string_lossy()
            .into_owned()
    }

    fn sample_passive(id: &str) -> PassiveService {
        PassiveService {
            id: id.into(),
            name: format!("{id}-web"),
            proto: "tcp".into(),
            localaddr: "127.0.0.1".into(),
            localport: 8082,
            password: "pw-123".into(),
            is_published: true,
            state: service_state::LISTENING.into(),
            exinfo: String::new(),
        }
    }

    fn sample_publish(id: &str) -> PublishService {
        PublishService {
            id: id.into(),
            name: format!("{id}-svc"),
            proto: "tcp".into(),
            localaddr: "127.0.0.1".into(),
            localport: 9090,
            remotepeerid: "peer_a".into(),
            remoteport: 8082,
            state: service_state::DISCONNECTED.into(),
            disabled: 0,
            last_error: String::new(),
            updated_at: 0,
            cname: String::new(),
            domain: String::new(),
            web_port: 0,
            custom_domains: String::new(),
        }
    }

    #[tokio::test]
    async fn peer_identity_clear_and_legacy_migration() -> Result<()> {
        let path = temp_db_path("identity");
        {
            let database = Database::init(&path).await?;
            database.set_peer_identity("a20001", 1).await?;
            assert_eq!(database.peer_identity().await?.as_deref(), Some("a20001"));
            database.clear_peer_identity().await?;
            assert_eq!(database.peer_identity().await?, None);
        }

        // 升级路径：旧独立身份库里的 ID 要搬进合并后的新库，且不重复搬。
        let legacy = temp_db_path("identity-legacy");
        {
            let legacy_db = Database::init(&legacy).await?;
            legacy_db.set_peer_identity("a20002", 2).await?;
        }
        let migrated = Database::init(&path).await?;
        assert!(migrated.migrate_legacy_identity(&legacy).await?);
        assert_eq!(migrated.peer_identity().await?.as_deref(), Some("a20002"));
        assert!(!migrated.migrate_legacy_identity(&legacy).await?);
        Ok(())
    }

    #[tokio::test]
    async fn passive_and_publish_services_crud_roundtrip() -> Result<()> {
        let path = temp_db_path("crud");
        let database = Database::init(&path).await?;

        let passive = sample_passive("svc-1");
        database.add_passive_service(&passive).await?;
        let loaded = database
            .get_passive_service_by_id("svc-1")
            .await?
            .expect("被动服务应存在");
        assert_eq!(loaded, passive);
        assert_eq!(database.list_passive_services().await?.len(), 1);

        assert!(
            database
                .update_passive_service_state("svc-1", service_state::CONNECTED)
                .await?
        );
        assert_eq!(
            database
                .get_passive_service_by_id("svc-1")
                .await?
                .expect("仍存在")
                .state,
            service_state::CONNECTED
        );
        assert!(
            !database
                .update_passive_service_state("missing", "x")
                .await?
        );

        // 注册分配身份：改 ID + 回填密码（old_id != new_id）。
        assert!(
            database
                .update_passive_service_identity("svc-1", "svc-registered", "new-pw")
                .await?
        );
        assert!(database.get_passive_service_by_id("svc-1").await?.is_none());
        let rekeyed = database
            .get_passive_service_by_id("svc-registered")
            .await?
            .expect("改名后仍存在");
        assert_eq!(rekeyed.password, "new-pw");
        assert_eq!(rekeyed.name, passive.name, "改 ID 不应丢其它字段");

        let publish = sample_publish("pub-1");
        database.add_publish_service(&publish).await?;
        let mut loaded = database
            .get_publish_service_by_id("pub-1")
            .await?
            .expect("发布服务应存在");
        // 更新时间由数据库写入（strftime now），不参与逐字段等价比较。
        loaded.updated_at = 0;
        assert_eq!(loaded, publish);
        assert_eq!(database.list_publish_services().await?.len(), 1);

        assert!(
            database
                .update_publish_service_state("pub-1", service_state::CONNECTED)
                .await?
        );
        // 对端自动分配端口的持久化。
        assert!(
            database
                .update_publish_service_remote_port("pub-1", 9100)
                .await?
        );
        let updated = database
            .get_publish_service_by_id("pub-1")
            .await?
            .expect("仍存在");
        assert_eq!(updated.state, service_state::CONNECTED);
        assert_eq!(updated.remoteport, 9100);
        assert!(
            !database
                .update_publish_service_remote_port("missing", 1)
                .await?
        );

        assert!(database.delete_passive_service("svc-registered").await?);
        assert!(database.delete_publish_service("pub-1").await?);
        assert!(database.list_passive_services().await?.is_empty());
        assert!(database.list_publish_services().await?.is_empty());
        std::fs::remove_file(&path).ok();
        Ok(())
    }

    /// 应被迁移成新结构，**访问密码原样保留**、已有数据不丢失。
    #[tokio::test]
    async fn migrates_legacy_passive_services_schema() -> Result<()> {
        let path = temp_db_path("migrate");
        {
            let options = SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true);
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(options)
                .await?;
            sqlx::query(
                r#"
                CREATE TABLE passive_services (
                    id TEXT PRIMARY KEY,
                    password TEXT,
                    local_ip TEXT,
                    local_port INTEGER
                )
                "#,
            )
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO passive_services (id, password, local_ip, local_port) \
                 VALUES ('legacy-1', 'pw', '0.0.0.0', 7000)",
            )
            .execute(&pool)
            .await?;
            pool.close().await;
        }

        let database = Database::init(&path).await?;
        let migrated = database
            .get_passive_service_by_id("legacy-1")
            .await?
            .expect("旧记录应迁移保留");
        assert_eq!(migrated.name, "legacy-1");
        assert_eq!(migrated.proto, "tcp");
        assert_eq!(migrated.localaddr, "0.0.0.0");
        assert_eq!(migrated.localport, 7000);
        assert_eq!(migrated.password, "pw", "访问密码必须随迁移保留");
        assert_eq!(migrated.state, service_state::DISCONNECTED);
        std::fs::remove_file(&path).ok();
        Ok(())
    }

    /// 上一版 passive_services（有 state、缺 password）→ 原地补列，
    #[tokio::test]
    async fn adds_password_column_to_previous_schema() -> Result<()> {
        let path = temp_db_path("pw-column");
        {
            let options = SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true);
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(options)
                .await?;
            sqlx::query(
                r#"
                CREATE TABLE passive_services (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL DEFAULT '',
                    proto TEXT NOT NULL DEFAULT 'tcp',
                    localaddr TEXT NOT NULL DEFAULT '127.0.0.1',
                    localport INTEGER NOT NULL DEFAULT 0,
                    state TEXT NOT NULL DEFAULT 'Disconnected'
                )
                "#,
            )
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO passive_services (id, name, localport, state) \
                 VALUES ('web-1', 'web', 8082, 'Connected')",
            )
            .execute(&pool)
            .await?;
            pool.close().await;
        }

        let database = Database::init(&path).await?;
        let migrated = database
            .get_passive_service_by_id("web-1")
            .await?
            .expect("既有行应保留");
        assert_eq!(migrated.password, "", "补列后旧行密码为空（待注册）");
        assert_eq!(migrated.state, service_state::CONNECTED, "既有状态不动");
        assert!(
            database
                .update_passive_service_identity("web-1", "web-1", "filled-pw")
                .await?
        );
        assert_eq!(
            database
                .get_passive_service_by_id("web-1")
                .await?
                .expect("仍存在")
                .password,
            "filled-pw"
        );
        std::fs::remove_file(&path).ok();
        Ok(())
    }

    /// 旧表 `public_services` 在 init 时整表改名为 `publish_services`，
    #[tokio::test]
    async fn renames_public_services_table_to_publish() -> Result<()> {
        let path = temp_db_path("rename");
        {
            let options = SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true);
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(options)
                .await?;
            sqlx::query(
                r#"
                CREATE TABLE public_services (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL DEFAULT '',
                    proto TEXT NOT NULL DEFAULT 'tcp',
                    localaddr TEXT NOT NULL DEFAULT '127.0.0.1',
                    localport INTEGER NOT NULL DEFAULT 0,
                    remotepeerid TEXT NOT NULL DEFAULT '',
                    remoteport INTEGER NOT NULL DEFAULT 0,
                    state TEXT NOT NULL DEFAULT 'Disconnected'
                )
                "#,
            )
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO public_services \
                 (id, name, proto, localport, remotepeerid, remoteport, state) \
                 VALUES ('pub-old', 'tomcat', 'tcp', 9090, 'peer_b', 0, 'PeerOffline')",
            )
            .execute(&pool)
            .await?;
            pool.close().await;
        }

        let database = Database::init(&path).await?;
        let migrated = database
            .get_publish_service_by_id("pub-old")
            .await?
            .expect("改名后旧记录应可读");
        assert_eq!(migrated.name, "tomcat");
        assert_eq!(migrated.remotepeerid, "peer_b");
        assert_eq!(migrated.state, service_state::PEER_OFFLINE);
        // 旧表名不应再被读写：直接查它应已不存在。
        let old_table = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='public_services'",
        )
        .fetch_one(&database.pool)
        .await?;
        assert_eq!(old_table, 0, "旧表名应已改名");
        std::fs::remove_file(&path).ok();
        Ok(())
    }

    /// 访问服务（ToDesk 访客侧）CRUD：自增主键、状态更新、端口回写、
    #[tokio::test]
    async fn access_services_crud_roundtrip() -> Result<()> {
        let path = temp_db_path("access");
        let database = Database::init(&path).await?;

        let access = AccessService {
            id: 0, // 自增，插入时忽略
            name: "wireguard1".into(),
            passive_service_id: "svc-global-1".into(),
            password: "pw-visit".into(),
            local_port: 9090,
            state: service_state::DISCONNECTED.into(),
            exinfo: String::new(),
            updated_at: 0,
        };
        let id = database.add_access_service(&access).await?;
        assert!(id > 0, "应返回自增主键");
        let loaded = database
            .get_access_service_by_id(id)
            .await?
            .expect("访问记录应存在");
        assert_eq!(loaded.name, "wireguard1");
        assert_eq!(loaded.passive_service_id, "svc-global-1");
        assert_eq!(loaded.password, "pw-visit");
        assert_eq!(loaded.local_port, 9090);
        assert_eq!(loaded.state, service_state::DISCONNECTED);
        assert_eq!(database.list_access_services().await?.len(), 1);

        // 状态推进：Disconnected → Connecting → Connected。
        assert!(
            database
                .update_access_service_state(id, service_state::CONNECTING)
                .await?
        );
        assert!(
            database
                .update_access_service_state(id, service_state::CONNECTED)
                .await?
        );
        assert_eq!(
            database
                .get_access_service_by_id(id)
                .await?
                .expect("仍存在")
                .state,
            service_state::CONNECTED
        );
        assert!(!database.update_access_service_state(999, "x").await?);

        // 端口冲突 +1 后的回写。
        assert!(database.update_access_service_local_port(id, 9091).await?);
        assert_eq!(
            database
                .get_access_service_by_id(id)
                .await?
                .expect("仍存在")
                .local_port,
            9091
        );
        assert!(!database.update_access_service_local_port(999, 1).await?);

        // 重命名只改名称，不动 updated_at（列表排序不受影响）。
        let before_rename = database
            .get_access_service_by_id(id)
            .await?
            .expect("仍存在")
            .updated_at;
        assert!(database.rename_access_service(id, "我的服务器").await?);
        let renamed = database
            .get_access_service_by_id(id)
            .await?
            .expect("仍存在");
        assert_eq!(renamed.name, "我的服务器");
        assert_eq!(renamed.updated_at, before_rename, "重命名不应改排序时间");
        assert!(!database.rename_access_service(999, "x").await?);

        // 第二条记录指向同一被动服务：按 passive_service_id 反查得两条。
        let second = AccessService {
            id: 0,
            name: "wireguard2".into(),
            passive_service_id: "svc-global-1".into(),
            password: "pw-visit-2".into(),
            local_port: 0,
            state: service_state::DISCONNECTED.into(),
            exinfo: String::new(),
            updated_at: 0,
        };
        let id2 = database.add_access_service(&second).await?;
        assert_ne!(id, id2, "自增主键必须互不相同");
        let by_passive = database
            .list_access_services_by_passive_id("svc-global-1")
            .await?;
        assert_eq!(by_passive.len(), 2);
        assert!(database
            .list_access_services_by_passive_id("missing")
            .await?
            .is_empty());

        // 整行更新（改密码）。
        let mut updated = loaded.clone();
        updated.password = "pw-new".into();
        assert!(database.update_access_service(&updated).await?.is_some());
        assert_eq!(
            database
                .get_access_service_by_id(id)
                .await?
                .expect("仍存在")
                .password,
            "pw-new"
        );

        assert!(database.delete_access_service(id).await?);
        assert!(!database.delete_access_service(id).await?);
        assert_eq!(database.list_access_services().await?.len(), 1);
        std::fs::remove_file(&path).ok();
        Ok(())
    }

    #[tokio::test]
    async fn blacklist_crud() -> Result<()> {
        let path = temp_db_path("blacklist");
        let database = Database::init(&path).await?;
        assert!(!database.is_peer_blacklisted("peer-a").await?);
        database.add_to_blacklist("peer-a", "abuse").await?;
        assert!(database.is_peer_blacklisted("peer-a").await?);
        assert_eq!(database.list_blacklist().await?.len(), 1);
        assert!(database.remove_from_blacklist("peer-a").await?);
        assert!(!database.is_peer_blacklisted("peer-a").await?);
        std::fs::remove_file(&path).ok();
        Ok(())
    }

    #[tokio::test]
    async fn access_control_defaults_and_whitelist_crud() -> Result<()> {
        let path = temp_db_path("access-control");
        let database = Database::init(&path).await?;

        // 默认：黑名单开启、白名单关闭。
        assert_eq!(
            database.access_control().await?,
            AccessControl {
                blacklist_enabled: true,
                whitelist_enabled: false,
            }
        );

        database.add_to_whitelist("allow-a", "trusted").await?;
        assert!(database.is_peer_whitelisted("allow-a").await?);
        assert_eq!(database.list_whitelist().await?.len(), 1);

        database
            .set_access_control(false, true)
            .await
            .expect("开启白名单");
        assert_eq!(database.peer_access_denied("allow-a").await?, None);
        assert_eq!(
            database.peer_access_denied("other").await?,
            Some(AccessDeniedReason::NotWhitelisted)
        );
        // 白名单模式下黑名单表仍保留，但不参与准入。
        database.add_to_blacklist("allow-a", "old-entry").await?;
        assert_eq!(database.peer_access_denied("allow-a").await?, None);
        // 白名单模式下 active_blacklist 不生效。
        assert!(database.active_blacklist().await?.is_empty());

        // 黑白名单互斥。
        assert!(database.set_access_control(true, true).await.is_err());

        // 全部关闭：谁都不拒绝。
        database.set_access_control(false, false).await?;
        assert_eq!(database.peer_access_denied("other").await?, None);

        // 切回黑名单：黑名单表重新生效。
        database.set_access_control(true, false).await?;
        assert_eq!(
            database.peer_access_denied("allow-a").await?,
            Some(AccessDeniedReason::Blacklist)
        );
        assert_eq!(database.active_blacklist().await?, vec!["allow-a"]);

        assert!(database.remove_from_whitelist("allow-a").await?);
        assert!(!database.is_peer_whitelisted("allow-a").await?);
        std::fs::remove_file(&path).ok();
        Ok(())
    }

    #[tokio::test]
    async fn publish_service_update_persists_cname_and_domain() -> Result<()> {
        let db = Database::init(":memory:").await?;
        let mut service = PublishService {
            id: "web-1".into(),
            name: "web".into(),
            proto: "http".into(),
            localaddr: "127.0.0.1".into(),
            localport: 8080,
            remotepeerid: "peer-b".into(),
            remoteport: 0,
            state: service_state::CONNECTED.into(),
            disabled: 0,
            last_error: String::new(),
            updated_at: 0,
            cname: String::new(),
            domain: String::new(),
            web_port: 0,
            custom_domains: String::new(),
        };
        db.add_publish_service(&service).await?;
        service.cname = "abc12".into();
        service.domain = "example.com".into();
        assert!(db.update_publish_service(&service).await?.is_some());

        let loaded = db
            .get_publish_service_by_id("web-1")
            .await?
            .expect("记录应存在");
        assert_eq!(loaded.cname, "abc12");
        assert_eq!(loaded.domain, "example.com");
        Ok(())
    }

    #[tokio::test]
    async fn served_publish_allocates_stable_unique_cname() -> Result<()> {
        let db = Database::init(":memory:").await?;

        let first = db
            .record_served_publish("peer-a", "svc-1", "web", "http", 10001, "", &[], 10)
            .await?
            .expect("HTTP 发布应分配 CNAME");
        assert_eq!(first.len(), 5, "CNAME 必须是 5 位: {first}");
        assert!(
            first
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit()),
            "CNAME 只能是数字+小写字母: {first}"
        );

        // 同一 (peer, service) 重发必须复用同一个 CNAME（不能每次重连换域名）。
        let again = db
            .record_served_publish("peer-a", "svc-1", "web", "http", 10002, "", &[], 20)
            .await?
            .expect("重发应复用 CNAME");
        assert_eq!(again, first);

        // 另一个服务必须拿到不同的 CNAME。
        let second = db
            .record_served_publish("peer-a", "svc-2", "web2", "https", 10003, "", &[], 20)
            .await?
            .expect("HTTPS 发布应分配 CNAME");
        assert_ne!(second, first);

        // 普通 TCP/UDP 发布不分配 CNAME。
        assert!(db
            .record_served_publish("peer-a", "svc-3", "tcp", "tcp", 10004, "", &[], 20)
            .await?
            .is_none());

        let row = db
            .served_publish_by_cname(&first)
            .await?
            .expect("按 CNAME 应能反查到记录");
        assert_eq!(row.peer_id, "peer-a");
        assert_eq!(row.remote_port, 10002);

        assert_eq!(
            db.remove_served_publish("peer-a", "svc-1").await?,
            Some(first.clone())
        );
        assert!(db.served_publish_by_cname(&first).await?.is_none());
        Ok(())
    }

    /// 发布方带着上次的短码回来时必须复用；被占用或格式非法才重新分配。
    #[tokio::test]
    async fn served_publish_reuses_requested_cname_when_free() -> Result<()> {
        let db = Database::init(":memory:").await?;

        let first = db
            .record_served_publish("peer-a", "svc-1", "web", "http", 10001, "abc12", &[], 10)
            .await?
            .expect("首次发布应复用请求的短码");
        assert_eq!(first, "abc12");

        // 同一条发布重发（Server 侧记录还在）时仍复用原短码。
        let same = db
            .record_served_publish("peer-a", "svc-1", "web", "http", 10002, "zzzzz", &[], 20)
            .await?
            .expect("重发应复用已有短码");
        assert_eq!(same, "abc12");

        // 断开（记录被删除）后带旧短码重连：复用。
        db.remove_served_publish("peer-a", "svc-1").await?;
        let reconnected = db
            .record_served_publish("peer-a", "svc-1", "web", "http", 10003, "abc12", &[], 30)
            .await?
            .expect("重连应复用旧短码");
        assert_eq!(reconnected, "abc12");

        // 别的发布正在用同一短码：不能抢占，重新分配。
        let other = db
            .record_served_publish("peer-b", "svc-1", "web2", "https", 10004, "abc12", &[], 40)
            .await?
            .expect("另一条发布应拿到新短码");
        assert_ne!(other, "abc12");
        assert_eq!(other.len(), 5);

        // 格式非法（长度/字符集不对）不采信，回退随机分配。
        let invalid = db
            .record_served_publish("peer-c", "svc-1", "web3", "http", 10005, "NOT-1", &[], 50)
            .await?
            .expect("非法短码应回退分配");
        assert_ne!(invalid, "NOT-1");
        assert_eq!(invalid.len(), 5);
        assert!(invalid
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit()));
        Ok(())
    }

    /// 自定义域名落到独立映射表：可反查后端端口，删除发布时一起清掉；
    /// 服务端改端口/短码后映射同步更新。
    #[tokio::test]
    async fn served_custom_domains_and_entry_updates_persist() -> Result<()> {
        let db = Database::init(":memory:").await?;
        let domains = vec!["www.example.com".to_owned(), "app.example.com".to_owned()];
        db.record_served_publish("peer-a", "svc-1", "web", "http", 10001, "", &domains, 10)
            .await?;
        assert_eq!(
            db.served_publish_by_custom_domain("www.example.com")
                .await?,
            Some(10001)
        );
        assert_eq!(
            db.served_custom_domains_for("peer-a", "svc-1").await?.len(),
            2
        );
        assert_eq!(
            db.custom_domain_owner("app.example.com").await?,
            Some(("peer-a".to_owned(), "svc-1".to_owned()))
        );

        // 改端口：发布记录与自定义域名映射都要跟着变。
        assert!(
            db.update_served_publish_port("peer-a", "svc-1", 10009, 20)
                .await?
        );
        assert_eq!(
            db.served_publish_by_custom_domain("app.example.com")
                .await?,
            Some(10009)
        );

        // 改短码。
        assert!(
            db.update_served_publish_cname("peer-a", "svc-1", "new12", 30)
                .await?
        );
        let row = db.served_publish("peer-a", "svc-1").await?.expect("记录");
        assert_eq!(row.cname, "new12");

        // 删除发布：自定义域名映射一并清空。
        db.remove_served_publish("peer-a", "svc-1").await?;
        assert!(db
            .served_publish_by_custom_domain("www.example.com")
            .await?
            .is_none());
        Ok(())
    }

    /// WS/WSS 与 HTTP/HTTPS 一样走泛域名入口：允许自定义域名、分配短码；
    /// 非 Web 协议不分配短码，自定义域名映射被清空。
    #[tokio::test]
    async fn websocket_publish_records_domains_and_cname() -> Result<()> {
        let db = Database::init(":memory:").await?;
        for proto in ["ws", "wss"] {
            let cname = db
                .record_served_publish(
                    "peer-w",
                    format!("svc-{proto}").as_str(),
                    "chat",
                    proto,
                    9090,
                    "",
                    &["chat.example.com".to_owned()],
                    10,
                )
                .await?
                .expect("web 发布必须分配短码");
            assert!(!cname.is_empty(), "{proto} 应拿到短码");
            assert_eq!(
                db.served_publish_by_custom_domain("chat.example.com")
                    .await?,
                Some(9090),
                "{proto} 自定义域名应映射到回环端口",
            );
            assert_eq!(
                db.served_publish_by_cname(&cname)
                    .await?
                    .map(|row| row.proto),
                Some(proto.to_owned()),
            );
        }

        // 非 Web 协议：不分配短码，自定义域名一律清空。
        assert!(db
            .record_served_publish(
                "peer-t",
                "svc-t",
                "ssh",
                "tcp",
                20001,
                "",
                &["x.example.com".to_owned()],
                10
            )
            .await?
            .is_none());
        assert!(db
            .served_publish_by_custom_domain("x.example.com")
            .await?
            .is_none());
        Ok(())
    }

    #[tokio::test]
    async fn rdp_recent_is_upserted_and_limited() -> Result<()> {
        let db = Database::init(":memory:").await?;
        db.upsert_rdp_recent("100000001", "Rdp1", "pw1", "peer_a", 10)
            .await?;
        db.upsert_rdp_recent("100000002", "Rdp2", "pw2", "peer_b", 20)
            .await?;
        // 空名称重连不清掉用户自定义名称；显式名称才覆盖。
        db.upsert_rdp_recent("100000001", "", "pw3", "peer_a", 30)
            .await?;
        let rows = db.list_rdp_recent(10).await?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].service_id, "100000001");
        assert_eq!(rows[0].name, "Rdp1");
        assert_eq!(rows[0].password, "pw3");

        // 最近连接可随时重命名。
        assert!(db.rename_rdp_recent("100000001", "办公室电脑").await?);
        assert_eq!(db.list_rdp_recent(10).await?[0].name, "办公室电脑");
        assert!(!db.rename_rdp_recent("missing", "x").await?);
        db.upsert_rdp_recent("100000001", "Rdp9", "pw4", "peer_a", 40)
            .await?;
        assert_eq!(db.list_rdp_recent(10).await?[0].name, "Rdp9");
        assert!(db.remove_rdp_recent("100000002").await?);
        assert_eq!(db.list_rdp_recent(10).await?.len(), 1);
        Ok(())
    }
}
