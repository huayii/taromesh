//! Web Server 的持久化（SQLite / PostgreSQL，由连接串决定）：节点信息、用户策略、
//! Signal 节点登记与用户/绑定。

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::Path,
};

use anyhow::Result;
use common::{format_ipv4, UserPolicy};
use sqlx::any::{AnyConnectOptions, AnyPoolOptions};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{AnyPool, ConnectOptions};
use subtle::ConstantTimeEq;

use crate::virtual_ip;

/// 未配置 `TAROMESH_WEB_DB` 时的默认库路径。
pub const DEFAULT_DB_PATH: &str = "./taromesh-web.db";

/// 数据库路径：`TAROMESH_WEB_DB` 优先，未配置（或为空白）时回退默认值。
pub fn db_path_from_env() -> String {
    env::var("TAROMESH_WEB_DB")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_DB_PATH.to_owned())
}

pub use shared_control::models::PeerMetaRecord;

/// `peers_meta` 的管理属性投影（与 [`crate::PeerMeta`] 一一对应）。
#[derive(sqlx::FromRow)]
struct PeerMetaRow {
    peer_id: String,
    role: String,
    user_type: String,
    policy: String,
    services: String,
}

pub use shared_control::models::ServerNodeRecord;

use shared_control::models::{AuditLog, AuditLogFilter, AuditLogRow, NewAuditLog, PolicyRow};

pub use shared_control::models::SignalNodeRecord;

/// Signal 节点在线状态：注册通过、且心跳未超时。
pub const SIGNAL_STATUS_ONLINE: &str = "Online";
/// Signal 节点离线状态：从未注册、超时未同步（见 web-server 的
pub const SIGNAL_STATUS_OFFLINE: &str = "Offline";

/// 用户角色（`GET /api/v1/users` 的 role 取值集合）。
pub const ROLE_SYSTEM: &str = "System";
pub const ROLE_FREE: &str = "Free";
pub const ROLE_VIP: &str = "VIP";
pub const ROLE_ENTERPRISE: &str = "Enterprise";
pub const ROLE_ADMIN: &str = "Admin";

/// 角色是否合法（创建用户时校验，拒绝列表之外的自由发挥值）。
pub fn is_valid_role(role: &str) -> bool {
    matches!(
        role,
        ROLE_SYSTEM | ROLE_FREE | ROLE_VIP | ROLE_ENTERPRISE | ROLE_ADMIN
    )
}

/// 计算用户**此刻**生效的角色：VIP 到期后自动按 Free 处理。
pub fn effective_role(role: &str, vip_expires_at: i64, now: i64) -> String {
    if role.eq_ignore_ascii_case(ROLE_VIP) && vip_expires_at > 0 && vip_expires_at <= now {
        ROLE_FREE.to_owned()
    } else {
        role.to_owned()
    }
}

/// VIP 剩余天数（向上取整）；非 VIP / 无到期时间返回 `None`。
pub fn vip_days_left(role: &str, vip_expires_at: i64, now: i64) -> Option<i64> {
    if !role.eq_ignore_ascii_case(ROLE_VIP) || vip_expires_at <= 0 {
        return None;
    }
    let remaining = vip_expires_at - now;
    if remaining <= 0 {
        Some(0)
    } else {
        Some((remaining + 86_399) / 86_400)
    }
}

pub use shared_control::models::UserRow;

pub use shared_control::models::PasswordResetRecord;

/// 登录会话的签名密钥环境变量。
pub const JWT_SECRET_ENV: &str = "WEB_JWT_SECRET";

/// 签发会话票据：`base64(payload).base64(HMAC-SHA256)`。
pub fn sign_session(account: &str, role: &str, expires_at: i64, secret: &str) -> String {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let payload = serde_json::json!({
        "sub": account,
        "role": role,
        "exp": expires_at,
    });
    let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap_or_default());
    let signature = hmac_sha256(secret.as_bytes(), encoded.as_bytes());
    format!("{encoded}.{}", URL_SAFE_NO_PAD.encode(signature))
}

/// 校验会话票据，返回 `(账号, 角色)`。
pub fn verify_session(token: &str, secret: &str, now: i64) -> Option<(String, String)> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let (encoded, signature) = token.split_once('.')?;
    let expected = hmac_sha256(secret.as_bytes(), encoded.as_bytes());
    let provided = URL_SAFE_NO_PAD.decode(signature).ok()?;
    // 常量时间比较：先比长度兜住短输入，再整体比对。
    if provided.len() != expected.len() || provided.ct_eq(&expected).unwrap_u8() != 1 {
        return None;
    }
    let payload: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded).ok()?).ok()?;
    let account = payload.get("sub")?.as_str()?.to_owned();
    let role = payload.get("role")?.as_str()?.to_owned();
    let expires_at = payload.get("exp")?.as_i64()?;
    if expires_at <= now {
        return None;
    }
    Some((account, role))
}

/// HMAC-SHA256（复用 sha2，不为一个登录接口再引第三方 HMAC 依赖）。
fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    const BLOCK: usize = 64;
    let mut key_block = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        key_block[..digest.len()].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let (mut inner_key, mut outer_key) = ([0x36u8; BLOCK], [0x5cu8; BLOCK]);
    for index in 0..BLOCK {
        inner_key[index] ^= key_block[index];
        outer_key[index] ^= key_block[index];
    }
    let mut inner = Sha256::new();
    inner.update(inner_key);
    inner.update(message);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_key);
    outer.update(inner_digest);
    outer.finalize().to_vec()
}

/// 口令哈希的 bcrypt cost。
const BCRYPT_COST: u32 = 12;

/// 默认管理员账号名。
pub const DEFAULT_ADMIN_ACCOUNT: &str = "admin";

/// 内置的系统 Server 账号名：Server 节点注册时使用的默认归属用户。
pub const SYSTEM_SERVER_ACCOUNT: &str = "system_server";

/// 这个值是公开的（仓库里就能查到），因此**不再作为新装默认值**：
pub const SYSTEM_SERVER_TOKEN: &str = "system_server_test_token";

/// 覆盖内置系统 Server 账号 Token 的环境变量名。
pub const SYSTEM_SERVER_TOKEN_ENV: &str = "TAROMESH_SYSTEM_SERVER_TOKEN";

/// 显式配置的 Token；未配置（或空白）返回 `None`。
pub fn system_server_token_override() -> Option<String> {
    env::var(SYSTEM_SERVER_TOKEN_ENV)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// 覆盖内置系统 Server 账号口令的环境变量名。
pub const SYSTEM_SERVER_PASSWORD_ENV: &str = "TAROMESH_SYSTEM_SERVER_PASSWORD";

/// 与 Token 同理：只在识别"旧库还在用默认口令"时使用，新装一律随机。
pub const SYSTEM_SERVER_PASSWORD: &str = "system";

/// 显式配置的口令；未配置（或空白）返回 `None`。
pub fn system_server_password_override() -> Option<String> {
    env::var(SYSTEM_SERVER_PASSWORD_ENV)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// 生成一个 32 位十六进制随机值（UUID v4，约 122 bit 熵）。
pub fn generate_secret() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// 播种内置 `system_server` 账号的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemServerSeed {
    /// 账号是否本次新建。
    pub created: bool,
    pub token_changed: bool,
    /// 新 Token；仅 `token_changed` 时有值。
    pub token: Option<String>,
    pub password_rotated: bool,
}

pub fn hash_password(password: &str) -> Result<String> {
    Ok(bcrypt::hash(password, BCRYPT_COST)?)
}

/// 找回密码验证码的哈希：`base64(sha256(email|code))`。
pub fn hash_reset_code(email: &str, code: &str) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(email.trim().to_ascii_lowercase().as_bytes());
    hasher.update(b"|");
    hasher.update(code.trim().as_bytes());
    STANDARD.encode(hasher.finalize())
}

/// 校验口令是否匹配哈希。
pub fn verify_password(password: &str, hash: &str) -> bool {
    bcrypt::verify(password, hash).unwrap_or(false)
}

pub use shared_control::models::{PeerBinding, PeerServiceRecord};

/// 数据库连接池封装（SQLite / PostgreSQL 由 URL 决定）。公开方法一律返回 `anyhow::Result`。
///
/// ponytail: 用 `sqlx::Any` 而不是为两个后端各写一套仓储/特征对象——代价是只能
/// 用两者的公共子集（`$N` 占位符、整数存布尔、NULL 靠哨兵）。要接第三种后端
/// （MySQL）或用到后端专有类型时，再把这层换成按 backend 分派的实现。
#[derive(Debug, Clone)]
pub struct Database {
    pool: AnyPool,
    /// 后端是否为 PostgreSQL（SQLite 需要单连接与专有迁移）。
    postgres: bool,
}

impl Database {
    /// 只读访问底层连接池（仅测试用）。
    #[cfg(test)]
    pub fn pool(&self) -> &AnyPool {
        &self.pool
    }

    /// 是否为 PostgreSQL 后端。
    pub fn is_postgres(&self) -> bool {
        self.postgres
    }
}

/// 迁移 DDL 的「列已存在」判定：SQLite 报 `duplicate column`，Postgres 报 `already exists`。
fn is_duplicate_column(message: &str) -> bool {
    message.contains("duplicate column") || message.contains("already exists")
}

/// 是否为 PostgreSQL 连接串（`postgres://` / `postgresql://`）。
fn is_postgres_url(target: &str) -> bool {
    let lower = target.trim().to_ascii_lowercase();
    lower.starts_with("postgres://") || lower.starts_with("postgresql://")
}

impl Database {
    /// 打开（必要时创建）数据库并建表。
    ///
    /// `db_path` 既可以是 SQLite 文件路径（也支持 `:memory:`），
    /// 也可以是 `postgres://user:pass@host/db` 形式的连接串。
    pub async fn init(db_path: &str) -> Result<Self> {
        // Any 后端必须先注册驱动，否则首次连接会 panic。
        static INSTALL: std::sync::Once = std::sync::Once::new();
        INSTALL.call_once(sqlx::any::install_default_drivers);

        let target = db_path.trim();
        let postgres = is_postgres_url(target);
        let url = if postgres {
            target.to_owned()
        } else if target == ":memory:" {
            "sqlite::memory:".to_owned()
        } else {
            if let Some(parent) = Path::new(target).parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)?;
                }
            }
            // 借 SQLite 的选项构造器拼出 URL（会正确转义 Windows 路径里的 \ 与空格）。
            SqliteConnectOptions::new()
                .filename(target)
                .create_if_missing(true)
                .to_url_lossy()
                .to_string()
        };
        let options: AnyConnectOptions = url.parse()?;
        let mut pool_options = AnyPoolOptions::new();
        if !postgres {
            // 单连接避免 SQLite 并发写锁把本进程自己卡死。
            pool_options = pool_options.max_connections(1);
        }
        let pool = pool_options.connect_with(options).await?;
        let database = Self { pool, postgres };
        database.create_tables().await?;
        Ok(database)
    }

    /// 按 [`db_path_from_env`] 打开数据库。
    pub async fn from_env() -> Result<Self> {
        let path = db_path_from_env();
        let database = Self::init(&path).await?;
        // Postgres 连接串里带口令，别原样打日志。
        if database.is_postgres() {
            tracing::info!(backend = "postgresql", "数据库已就绪");
        } else {
            tracing::info!(backend = "sqlite", db_url = %path, "数据库已就绪");
        }
        Ok(database)
    }

    /// 建表。拆库后不再需要与 `signal` 侧对齐 DDL——两边各管各的文件，
    async fn create_tables(&self) -> Result<()> {
        // Postgres 没有 AUTOINCREMENT：自增主键要换成 BIGSERIAL。
        let postgres = self.is_postgres();
        for statement in shared_control::models::SCHEMA_SQL.iter().copied() {
            let sql = if postgres {
                statement.replace("INTEGER PRIMARY KEY AUTOINCREMENT", "BIGSERIAL PRIMARY KEY")
            } else {
                statement.to_owned()
            };
            sqlx::query(&sql).execute(&self.pool).await?;
        }
        // last_seen），管理属性（role/user_type/policy/services）是后加的。
        for column in [
            "ALTER TABLE peers_meta ADD COLUMN role TEXT NOT NULL DEFAULT 'node'",
            "ALTER TABLE peers_meta ADD COLUMN user_type TEXT NOT NULL DEFAULT 'no_user'",
            "ALTER TABLE peers_meta ADD COLUMN policy TEXT NOT NULL DEFAULT 'no_user'",
            "ALTER TABLE peers_meta ADD COLUMN services TEXT NOT NULL DEFAULT '[]'",
            "ALTER TABLE peers_meta ADD COLUMN app_version TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE peers_meta ADD COLUMN os_name TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE peers_meta ADD COLUMN os_version TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE peers_meta ADD COLUMN mac_address TEXT NOT NULL DEFAULT ''",
        ] {
            if let Err(error) = sqlx::query(column).execute(&self.pool).await {
                let message = error.to_string();
                if !is_duplicate_column(&message) {
                    return Err(error.into());
                }
            }
        }
        // 按环境变量现算）。重复列名说明迁移已做过，忽略；其余错误上抛。
        if let Err(error) =
            sqlx::query("ALTER TABLE policies ADD COLUMN stuns TEXT NOT NULL DEFAULT '[]'")
                .execute(&self.pool)
                .await
        {
            let message = error.to_string();
            if !is_duplicate_column(&message) {
                return Err(error.into());
            }
        }
        // 绑定登录）。重复列名说明迁移已做过，忽略；其余错误上抛。
        for column in [
            "ALTER TABLE users ADD COLUMN password_hash TEXT NOT NULL DEFAULT ''",
            // VIP 有效期与「设置已变更」标记（需求 #3 / #7）。
            "ALTER TABLE users ADD COLUMN vip_expires_at INTEGER NOT NULL DEFAULT 0",
            // 管理员禁用标记（1 = 禁用）。
            "ALTER TABLE users ADD COLUMN disabled BIGINT NOT NULL DEFAULT 0",
            "ALTER TABLE users ADD COLUMN settings_updated_at INTEGER NOT NULL DEFAULT 0",
        ] {
            if let Err(error) = sqlx::query(column).execute(&self.pool).await {
                let message = error.to_string();
                if !is_duplicate_column(&message) {
                    return Err(error.into());
                }
            }
        }
        // 自动更新制品：安装形态 / 包变体 / 运行时基线（旧库补空列，旧行作为 legacy）。
        for column in [
            "ALTER TABLE update_artifacts ADD COLUMN runtime TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE update_artifacts ADD COLUMN install_kind TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE update_artifacts ADD COLUMN variant TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE update_artifacts ADD COLUMN upgrade_mode TEXT NOT NULL DEFAULT ''",
        ] {
            if let Err(error) = sqlx::query(column).execute(&self.pool).await {
                let message = error.to_string();
                if !is_duplicate_column(&message) {
                    return Err(error.into());
                }
            }
        }
        // 唯一键从 (platform,arch,channel,version) 扩成包含 runtime/install_kind/variant。
        sqlx::query("DROP INDEX IF EXISTS idx_update_artifacts_unique")
            .execute(&self.pool)
            .await?;
        sqlx::query(shared_control::models::UPDATE_ARTIFACTS_UNIQUE_INDEX_SQL)
            .execute(&self.pool)
            .await?;
        // `/users/peers` 才能告诉客户端哪个 ID 是组网服务。
        self.migrate_peer_services().await?;
        if let Err(error) =
            sqlx::query("ALTER TABLE peer_services ADD COLUMN name TEXT NOT NULL DEFAULT ''")
                .execute(&self.pool)
                .await
        {
            let message = error.to_string();
            if !is_duplicate_column(&message) {
                return Err(error.into());
            }
        }
        Ok(())
    }

    /// 新结构只保留 `id` / `peer_id` / `name` / `created_at`——本地服务
    async fn migrate_peer_services(&self) -> Result<()> {
        // SQLite 专有迁移（sqlite_master / pragma_table_info / IFNULL）；
        // Postgres 由 SCHEMA_SQL 直接建成新结构，无需迁移。
        if self.is_postgres() {
            return Ok(());
        }
        let has_table = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='peer_services'",
        )
        .fetch_one(&self.pool)
        .await?;
        if has_table == 0 {
            return Ok(());
        }
        let column_count = |name: &str| {
            let sql = format!(
                "SELECT COUNT(*) FROM pragma_table_info('peer_services') WHERE name='{name}'"
            );
            async move {
                sqlx::query_scalar::<_, i64>(&sql)
                    .fetch_one(&self.pool)
                    .await
            }
        };
        let legacy = column_count("password").await? > 0 || column_count("localport").await? > 0;
        if !legacy {
            return Ok(());
        }
        sqlx::query(
            r#"
            CREATE TABLE peer_services_v2 (
                id TEXT PRIMARY KEY,
                peer_id TEXT NOT NULL,
                name TEXT NOT NULL DEFAULT '',
                created_at INTEGER NOT NULL DEFAULT 0
            )
            "#,
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"
            INSERT INTO peer_services_v2 (id, peer_id, created_at)
            SELECT id, peer_id, IFNULL(created_at, 0) FROM peer_services
            "#,
        )
        .execute(&self.pool)
        .await?;
        sqlx::query("DROP TABLE peer_services")
            .execute(&self.pool)
            .await?;
        sqlx::query("ALTER TABLE peer_services_v2 RENAME TO peer_services")
            .execute(&self.pool)
            .await?;
        tracing::info!("peer_services 已从旧 schema 迁移（服务端不再存密码与本地服务细节）");
        Ok(())
    }

    // ---------- peers_meta ----------

    /// 记录/刷新一个节点的地址与在线状态。
    pub async fn upsert_peer(
        &self,
        peer_id: &str,
        remote_ip: &str,
        is_online: bool,
        last_seen: i64,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO peers_meta (peer_id, remote_ip, is_online, last_seen)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT(peer_id) DO UPDATE SET
                remote_ip = excluded.remote_ip,
                is_online = excluded.is_online,
                last_seen = excluded.last_seen
            "#,
        )
        .bind(peer_id)
        .bind(remote_ip)
        .bind(i64::from(is_online))
        .bind(last_seen)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_peers(&self) -> Result<Vec<PeerMetaRecord>> {
        Ok(sqlx::query_as::<_, PeerMetaRecord>(
            "SELECT peer_id, remote_ip, is_online, last_seen, app_version, os_name, os_version, mac_address FROM peers_meta ORDER BY peer_id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// 更新节点设备信息；空字段保留旧值（移动端拿不到 MAC 时不清空历史）。
    pub async fn upsert_peer_device(
        &self,
        peer_id: &str,
        device: &common::ClientDeviceInfo,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO peers_meta (peer_id, app_version, os_name, os_version, mac_address)
            VALUES ($1, $2, $3, $4, $5)
            ON CONFLICT(peer_id) DO UPDATE SET
                app_version = CASE WHEN excluded.app_version <> '' THEN excluded.app_version ELSE peers_meta.app_version END,
                os_name = CASE WHEN excluded.os_name <> '' THEN excluded.os_name ELSE peers_meta.os_name END,
                os_version = CASE WHEN excluded.os_version <> '' THEN excluded.os_version ELSE peers_meta.os_version END,
                mac_address = CASE WHEN excluded.mac_address <> '' THEN excluded.mac_address ELSE peers_meta.mac_address END
            "#,
        )
        .bind(peer_id)
        .bind(device.app_version.trim())
        .bind(device.os_name.trim())
        .bind(device.os_version.trim())
        .bind(device.mac_address.trim())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 删除一个 Peer 的在线快照与管理属性（身份漂移清理用）。
    pub async fn delete_peer(&self, peer_id: &str) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM peers_meta WHERE peer_id = $1")
            .bind(peer_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// 读回所有 Peer 的管理属性（`role/user_type/policy/services`）。
    pub async fn list_peer_meta(&self) -> Result<Vec<(String, crate::PeerMeta)>> {
        let rows = sqlx::query_as::<_, PeerMetaRow>(
            "SELECT peer_id, role, user_type, policy, services FROM peers_meta ORDER BY peer_id",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let services = serde_json::from_str::<Vec<u16>>(&row.services).unwrap_or_default();
                (
                    row.peer_id,
                    crate::PeerMeta {
                        role: row.role,
                        user_type: row.user_type,
                        policy: row.policy,
                        services,
                    },
                )
            })
            .collect())
    }

    /// 写入一个 Peer 的管理属性（升级等管理操作）。
    pub async fn get_peer_meta(&self, peer_id: &str) -> Result<Option<crate::PeerMeta>> {
        let row = sqlx::query_as::<_, PeerMetaRow>(
            "SELECT peer_id, role, user_type, policy, services FROM peers_meta WHERE peer_id=$1",
        )
        .bind(peer_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| crate::PeerMeta {
            role: row.role,
            user_type: row.user_type,
            policy: row.policy,
            services: serde_json::from_str::<Vec<u16>>(&row.services).unwrap_or_default(),
        }))
    }

    pub async fn set_peer_meta(&self, peer_id: &str, meta: &crate::PeerMeta) -> Result<()> {
        let services = serde_json::to_string(&meta.services)?;
        sqlx::query(
            r#"
            INSERT INTO peers_meta (peer_id, role, user_type, policy, services)
            VALUES ($1, $2, $3, $4, $5)
            ON CONFLICT(peer_id) DO UPDATE SET
                role = excluded.role,
                user_type = excluded.user_type,
                policy = excluded.policy,
                services = excluded.services
            "#,
        )
        .bind(peer_id)
        .bind(&meta.role)
        .bind(&meta.user_type)
        .bind(&meta.policy)
        .bind(&services)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ---------- policies ----------

    /// 保存一个套餐的策略；`relays` / `stuns` 原样序列化成 JSON 文本。
    pub async fn save_policy(&self, user_type: &str, policy: &UserPolicy, now: i64) -> Result<()> {
        let relays = serde_json::to_string(&policy.relays)?;
        let stuns = serde_json::to_string(&policy.stuns)?;
        sqlx::query(
            r#"
            INSERT INTO policies
                (user_type, max_connections, max_publish_ports, rate_limit_kbps, relays, stuns, updated_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            ON CONFLICT(user_type) DO UPDATE SET
                max_connections = excluded.max_connections,
                max_publish_ports = excluded.max_publish_ports,
                rate_limit_kbps = excluded.rate_limit_kbps,
                relays = excluded.relays,
                stuns = excluded.stuns,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(user_type)
        .bind(i64::from(policy.max_connections))
        .bind(i64::from(policy.max_publish_ports))
        .bind(policy.rate_limit_kbps.map(i64::from))
        .bind(relays)
        .bind(stuns)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn load_policy(&self, user_type: &str) -> Result<Option<UserPolicy>> {
        // Any 驱动解不出 NULL（见 PolicyRow 注释），用 COALESCE 换成哨兵/默认值。
        let row = sqlx::query_as::<_, PolicyRow>(
            "SELECT max_connections, max_publish_ports, \
                    COALESCE(rate_limit_kbps, -1) AS rate_limit_kbps, \
                    relays, COALESCE(stuns, '[]') AS stuns \
             FROM policies WHERE user_type = $1",
        )
        .bind(user_type)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| row.to_user_policy()))
    }

    // ---------- settings（通用键值） ----------

    pub async fn get_setting(&self, key: &str) -> Result<Option<String>> {
        Ok(
            sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = $1")
                .bind(key)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    pub async fn set_setting(&self, key: &str, value: &str, now: i64) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO settings (key, value, updated_at)
            VALUES ($1, $2, $3)
            ON CONFLICT(key) DO UPDATE SET
                value = excluded.value,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(key)
        .bind(value)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ---------- billing_orders ----------

    pub async fn insert_billing_order(
        &self,
        id: &str,
        account: &str,
        plan: &str,
        amount: i64,
        now: i64,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO billing_orders (id, account, plan, amount, status, created_at)
            VALUES ($1, $2, $3, $4, 'pending', $5)
            "#,
        )
        .bind(id)
        .bind(account)
        .bind(plan)
        .bind(amount)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 返回 `(account, plan, amount, status, provider_trade_no, paid_at)`。
    #[allow(clippy::type_complexity)]
    pub async fn billing_order(
        &self,
        id: &str,
    ) -> Result<Option<(String, String, i64, String, String, i64)>> {
        Ok(
            sqlx::query_as::<_, (String, String, i64, String, String, i64)>(
                "SELECT account, plan, amount, status, provider_trade_no, paid_at \
             FROM billing_orders WHERE id = $1",
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await?,
        )
    }

    /// 标记订单已支付；已支付过则返回 `false`（幂等）。
    pub async fn mark_billing_order_paid(
        &self,
        id: &str,
        trade_no: &str,
        now: i64,
    ) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE billing_orders SET status = 'paid', provider_trade_no = $1, paid_at = $2 \
             WHERE id = $3 AND status <> 'paid'",
        )
        .bind(trade_no)
        .bind(now)
        .bind(id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// 给账号延长 VIP：角色置为 VIP，到期时间在「当前值与现在」的较大者上累加。
    pub async fn extend_vip(
        &self,
        account: &str,
        now: i64,
        duration_secs: i64,
    ) -> Result<Option<i64>> {
        let current =
            sqlx::query_scalar::<_, i64>("SELECT vip_expires_at FROM users WHERE account = $1")
                .bind(account)
                .fetch_optional(&self.pool)
                .await?;
        let Some(current) = current else {
            return Ok(None);
        };
        let expires = current.max(now) + duration_secs;
        sqlx::query("UPDATE users SET role = $1, vip_expires_at = $2 WHERE account = $3")
            .bind(ROLE_VIP)
            .bind(expires)
            .bind(account)
            .execute(&self.pool)
            .await?;
        Ok(Some(expires))
    }

    // ---------- signal_nodes ----------

    /// 写入/覆盖一个 Signal 节点的地址与同步状态。
    pub async fn upsert_signal_node(
        &self,
        id: &str,
        address: &str,
        status: &str,
        last_sync_at: i64,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO signal_nodes (id, address, status, last_sync_at)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT(id) DO UPDATE SET
                address = excluded.address,
                status = excluded.status,
                last_sync_at = excluded.last_sync_at
            "#,
        )
        .bind(id)
        .bind(address)
        .bind(status)
        .bind(last_sync_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 启动播种：白名单里配置过、库里还没有记录的节点先落一行
    pub async fn seed_signal_node(&self, id: &str, address: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO signal_nodes (id, address, status, last_sync_at) \
             VALUES ($1, $2, 'Offline', 0) ON CONFLICT(id) DO NOTHING",
        )
        .bind(id)
        .bind(address)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_signal_nodes(&self) -> Result<Vec<SignalNodeRecord>> {
        Ok(sqlx::query_as::<_, SignalNodeRecord>(
            "SELECT id, address, status, last_sync_at FROM signal_nodes ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// 删除一个已登记节点（GUI 删除用）；无记录时返回 false。
    pub async fn delete_signal_node(&self, id: &str) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM signal_nodes WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    // ---------- update_artifacts ----------

    /// 插入一条制品，返回自增 id；同一 (platform,arch,channel,version) 已存在时
    pub async fn insert_update_artifact(
        &self,
        a: &shared_control::models::NewUpdateArtifact,
        created_at: i64,
    ) -> Result<i64> {
        // 两个后端都不回填 last_insert_rowid，用 RETURNING 取回自增 id。
        let id = sqlx::query_scalar::<_, i64>(
            "INSERT INTO update_artifacts \
             (platform, arch, channel, version, version_code, url_type, file_name, url, \
              sha256, size, notes, min_version, published, runtime, install_kind, variant, \
              upgrade_mode, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18) \
             RETURNING id",
        )
        .bind(&a.platform)
        .bind(&a.arch)
        .bind(&a.channel)
        .bind(&a.version)
        .bind(a.version_code)
        .bind(&a.url_type)
        .bind(&a.file_name)
        .bind(&a.url)
        .bind(&a.sha256)
        .bind(a.size)
        .bind(&a.notes)
        .bind(&a.min_version)
        .bind(i64::from(a.published))
        .bind(&a.runtime)
        .bind(&a.install_kind)
        .bind(&a.variant)
        .bind(&a.upgrade_mode)
        .bind(created_at)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// 列出制品（可按 platform / channel 过滤），按版本从新到旧在内存里排序。
    pub async fn list_update_artifacts(
        &self,
        platform: Option<&str>,
        channel: Option<&str>,
    ) -> Result<Vec<shared_control::models::UpdateArtifactRow>> {
        let mut sql = String::from(
            "SELECT id, platform, arch, channel, version, version_code, url_type, file_name, \
             url, sha256, size, notes, min_version, published, runtime, install_kind, variant, \
             upgrade_mode, created_at \
             FROM update_artifacts WHERE 1=1",
        );
        if platform.is_some() {
            sql.push_str(" AND platform = $1");
        }
        if channel.is_some() {
            // 两个过滤条件同时存在时必须各占一个占位符，否则 Postgres 会报参数个数不符。
            sql.push_str(if platform.is_some() {
                " AND channel = $2"
            } else {
                " AND channel = $1"
            });
        }
        let mut query = sqlx::query_as::<_, shared_control::models::UpdateArtifactRow>(&sql);
        if let Some(platform) = platform {
            query = query.bind(platform);
        }
        if let Some(channel) = channel {
            query = query.bind(channel);
        }
        let mut rows = query.fetch_all(&self.pool).await?;
        rows.sort_by(|a, b| common::version_compare(&b.version, &a.version));
        Ok(rows)
    }

    pub async fn get_update_artifact(
        &self,
        id: i64,
    ) -> Result<Option<shared_control::models::UpdateArtifactRow>> {
        Ok(
            sqlx::query_as::<_, shared_control::models::UpdateArtifactRow>(
                "SELECT id, platform, arch, channel, version, version_code, url_type, file_name, \
             url, sha256, size, notes, min_version, published, runtime, install_kind, variant, \
             upgrade_mode, created_at \
             FROM update_artifacts WHERE id = $1",
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await?,
        )
    }

    /// 所有已发布、匹配 (platform, arch, channel) 的制品（由调用方挑最新版本）。
    pub async fn published_updates(
        &self,
        platform: &str,
        arch: &str,
        channel: &str,
    ) -> Result<Vec<shared_control::models::UpdateArtifactRow>> {
        Ok(
            sqlx::query_as::<_, shared_control::models::UpdateArtifactRow>(
                "SELECT id, platform, arch, channel, version, version_code, url_type, file_name, \
             url, sha256, size, notes, min_version, published, runtime, install_kind, variant, \
             upgrade_mode, created_at \
             FROM update_artifacts \
             WHERE platform = $1 AND arch = $2 AND channel = $3 AND published = 1",
            )
            .bind(platform)
            .bind(arch)
            .bind(channel)
            .fetch_all(&self.pool)
            .await?,
        )
    }

    /// 指定版本的所有已发布制品（忽略 channel；兼容旧下载路由，由调用方按 legacy 规则选行）。
    pub async fn published_updates_at_version(
        &self,
        platform: &str,
        arch: &str,
        version: &str,
    ) -> Result<Vec<shared_control::models::UpdateArtifactRow>> {
        Ok(
            sqlx::query_as::<_, shared_control::models::UpdateArtifactRow>(
                "SELECT id, platform, arch, channel, version, version_code, url_type, file_name, \
             url, sha256, size, notes, min_version, published, runtime, install_kind, variant, \
             upgrade_mode, created_at \
             FROM update_artifacts \
             WHERE platform = $1 AND arch = $2 AND version = $3 AND published = 1",
            )
            .bind(platform)
            .bind(arch)
            .bind(version)
            .fetch_all(&self.pool)
            .await?,
        )
    }

    /// 更新可编辑字段（notes / min_version / version_code / url / file_name / sha256 / size）。
    pub async fn update_update_artifact(
        &self,
        id: i64,
        notes: &str,
        min_version: &str,
        version_code: i64,
        url: &str,
        file_name: &str,
        sha256: &str,
        size: i64,
    ) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE update_artifacts SET notes = $1, min_version = $2, version_code = $3, \
             url = $4, file_name = $5, sha256 = $6, size = $7 WHERE id = $8",
        )
        .bind(notes)
        .bind(min_version)
        .bind(version_code)
        .bind(url)
        .bind(file_name)
        .bind(sha256)
        .bind(size)
        .bind(id)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// 发布/取消发布。
    pub async fn set_update_artifact_published(&self, id: i64, published: bool) -> Result<bool> {
        let affected = sqlx::query("UPDATE update_artifacts SET published = $1 WHERE id = $2")
            .bind(i64::from(published))
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// 删除制品，返回被删除的行（便于调用方清理本地文件）。
    pub async fn delete_update_artifact(
        &self,
        id: i64,
    ) -> Result<Option<shared_control::models::UpdateArtifactRow>> {
        let row = self.get_update_artifact(id).await?;
        if row.is_some() {
            sqlx::query("DELETE FROM update_artifacts WHERE id = $1")
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        Ok(row)
    }

    // ---------- users / peer_bindings ----------

    /// 创建用户。调用方须先用 [`Self::user_by_account`] /
    pub async fn create_user(
        &self,
        account: &str,
        email: &str,
        phone: &str,
        role: &str,
        vip_level: i64,
        token: &str,
        password_hash: &str,
        now: i64,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO users (account, email, phone, role, vip_level, token, password_hash, created_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#,
        )
        .bind(account)
        .bind(email)
        .bind(phone)
        .bind(role)
        .bind(vip_level)
        .bind(token)
        .bind(password_hash)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_users(&self) -> Result<Vec<UserRow>> {
        Ok(sqlx::query_as::<_, UserRow>(
            "SELECT account, email, phone, role, vip_level, created_at, \
             vip_expires_at, disabled, settings_updated_at FROM users ORDER BY account",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn user_by_account(&self, account: &str) -> Result<Option<UserRow>> {
        Ok(sqlx::query_as::<_, UserRow>(
            "SELECT account, email, phone, role, vip_level, created_at, \
             vip_expires_at, disabled, settings_updated_at FROM users WHERE account = $1",
        )
        .bind(account)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// 按登录口令查用户（`POST /api/v1/auth/login` 用）。
    pub async fn password_hash_of(&self, account: &str) -> Result<Option<String>> {
        Ok(
            sqlx::query_scalar::<_, String>("SELECT password_hash FROM users WHERE account = $1")
                .bind(account)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// 取用户绑定 token（账号密码登录成功后返回给客户端）。
    pub async fn token_of(&self, account: &str) -> Result<Option<String>> {
        Ok(
            sqlx::query_scalar::<_, String>("SELECT token FROM users WHERE account = $1")
                .bind(account)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// 按邮箱查用户（找回密码用；空邮箱不参与）。
    pub async fn user_by_email(&self, email: &str) -> Result<Option<UserRow>> {
        Ok(sqlx::query_as::<_, UserRow>(
            "SELECT account, email, phone, role, vip_level, created_at, \
             vip_expires_at, disabled, settings_updated_at FROM users \
             WHERE lower(email) = lower($1) AND email <> '' LIMIT 1",
        )
        .bind(email.trim())
        .fetch_optional(&self.pool)
        .await?)
    }

    /// 更新账号口令哈希（找回密码成功后调用）。
    pub async fn update_user_password(&self, account: &str, hash: &str) -> Result<bool> {
        let result = sqlx::query("UPDATE users SET password_hash = $1 WHERE account = $2")
            .bind(hash)
            .bind(account)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// 给没有 token 的账号补发一个绑定 token。
    pub async fn update_user_token(&self, account: &str, token: &str) -> Result<bool> {
        let result = sqlx::query("UPDATE users SET token = $1 WHERE account = $2")
            .bind(token)
            .bind(account)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// 补设/修改找回邮箱（老账号注册时没有邮箱时用）。
    pub async fn update_user_email(&self, account: &str, email: &str) -> Result<bool> {
        let result = sqlx::query("UPDATE users SET email = $1 WHERE account = $2")
            .bind(email.trim())
            .bind(account)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    // ---------- password_resets（找回密码验证码） ----------

    /// 保存/覆盖某邮箱的重置验证码（带过期时间与发送时间）。
    pub async fn save_password_reset(
        &self,
        email: &str,
        account: &str,
        code_hash: &str,
        expires_at: i64,
        sent_at: i64,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO password_resets (email, account, code_hash, expires_at, attempts, sent_at)
            VALUES ($1, $2, $3, $4, 0, $5)
            ON CONFLICT(email) DO UPDATE SET
                account = excluded.account,
                code_hash = excluded.code_hash,
                expires_at = excluded.expires_at,
                attempts = 0,
                sent_at = excluded.sent_at
            "#,
        )
        .bind(email.trim())
        .bind(account)
        .bind(code_hash)
        .bind(expires_at)
        .bind(sent_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 读取某邮箱的重置记录。
    pub async fn password_reset(&self, email: &str) -> Result<Option<PasswordResetRecord>> {
        Ok(sqlx::query_as::<_, PasswordResetRecord>(
            "SELECT account, code_hash, expires_at, attempts, sent_at \
             FROM password_resets WHERE lower(email) = lower($1)",
        )
        .bind(email.trim())
        .fetch_optional(&self.pool)
        .await?)
    }

    /// 验证码校验失败时累加尝试次数。
    pub async fn bump_password_reset_attempts(&self, email: &str) -> Result<()> {
        sqlx::query("UPDATE password_resets SET attempts = attempts + 1 WHERE email = $1")
            .bind(email.trim())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 重置成功后删除记录（验证码一次性使用）。
    pub async fn delete_password_reset(&self, email: &str) -> Result<bool> {
        let result = sqlx::query("DELETE FROM password_resets WHERE email = $1")
            .bind(email.trim())
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// 播种默认管理员：库里已有 `admin` 则不动，否则建号并写入口令哈希。
    pub async fn seed_default_admin(&self, password: &str, now: i64) -> Result<bool> {
        if self.user_by_account(DEFAULT_ADMIN_ACCOUNT).await?.is_some() {
            return Ok(false);
        }
        let hash = hash_password(password)?;
        sqlx::query(
            r#"
            INSERT INTO users (account, email, phone, role, vip_level, token, password_hash, created_at)
            VALUES ($1, '', '', $2, 0, '', $3, $4)
            "#,
        )
        .bind(DEFAULT_ADMIN_ACCOUNT)
        .bind(ROLE_ADMIN)
        .bind(&hash)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(true)
    }

    /// 播种内置的系统 Server 账号（`system_server`）。
    pub async fn seed_system_server_user(&self, now: i64) -> Result<SystemServerSeed> {
        self.seed_system_server_with(
            now,
            system_server_token_override(),
            system_server_password_override(),
        )
        .await
    }

    /// [`Self::seed_system_server_user`] 的可测试内核：显式值由调用方传入。
    pub async fn seed_system_server_with(
        &self,
        now: i64,
        token_override: Option<String>,
        password_override: Option<String>,
    ) -> Result<SystemServerSeed> {
        let mut seed = SystemServerSeed::default();
        let existing = self.user_by_account(SYSTEM_SERVER_ACCOUNT).await?.is_some();

        if !existing {
            let token = token_override.unwrap_or_else(generate_secret);
            let password = password_override.unwrap_or_else(generate_secret);
            let hash = hash_password(&password)?;
            sqlx::query(
                r#"
                INSERT INTO users (account, email, phone, role, vip_level, token, password_hash, created_at)
                VALUES ($1, '', '', $2, 0, $3, $4, $5)
                "#,
            )
            .bind(SYSTEM_SERVER_ACCOUNT)
            .bind(ROLE_SYSTEM)
            .bind(&token)
            .bind(&hash)
            .bind(now)
            .execute(&self.pool)
            .await?;
            seed.created = true;
            seed.token_changed = true;
            seed.token = Some(token);
            return Ok(seed);
        }

        // —— Token ——
        let current = self
            .user_token(SYSTEM_SERVER_ACCOUNT)
            .await?
            .unwrap_or_default();
        let next_token = match &token_override {
            Some(value) if value != &current => Some(value.clone()),
            Some(_) => None,
            None if current == SYSTEM_SERVER_TOKEN => Some(generate_secret()),
            None => None,
        };
        if let Some(token) = next_token {
            sqlx::query("UPDATE users SET token = $1 WHERE account = $2")
                .bind(&token)
                .bind(SYSTEM_SERVER_ACCOUNT)
                .execute(&self.pool)
                .await?;
            seed.token_changed = true;
            seed.token = Some(token);
        }

        // —— 口令 ——
        if let Some(password) = password_override {
            let hash = hash_password(&password)?;
            sqlx::query("UPDATE users SET password_hash = $1 WHERE account = $2")
                .bind(&hash)
                .bind(SYSTEM_SERVER_ACCOUNT)
                .execute(&self.pool)
                .await?;
        } else {
            let existing_hash = self
                .password_hash_of(SYSTEM_SERVER_ACCOUNT)
                .await?
                .unwrap_or_default();
            if !existing_hash.is_empty() && verify_password(SYSTEM_SERVER_PASSWORD, &existing_hash)
            {
                let hash = hash_password(&generate_secret())?;
                sqlx::query("UPDATE users SET password_hash = $1 WHERE account = $2")
                    .bind(&hash)
                    .bind(SYSTEM_SERVER_ACCOUNT)
                    .execute(&self.pool)
                    .await?;
                seed.password_rotated = true;
            }
        }
        Ok(seed)
    }

    /// 读取某个账号当前的绑定 Token（账号不存在或无 Token 时返回 `None`）。
    pub async fn user_token(&self, account: &str) -> Result<Option<String>> {
        Ok(
            sqlx::query_scalar::<_, String>("SELECT token FROM users WHERE account = $1")
                .bind(account)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// 按绑定凭据查归属用户；空 token 一律查不到（调用方应先拦 400）。
    pub async fn token_owner(&self, token: &str) -> Result<Option<UserRow>> {
        if token.is_empty() {
            return Ok(None);
        }
        Ok(sqlx::query_as::<_, UserRow>(
            "SELECT account, email, phone, role, vip_level, created_at, \
             vip_expires_at, disabled, settings_updated_at FROM users WHERE token = $1",
        )
        .bind(token)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// 更新用户资料（GUI 修改用）：改邮箱/手机号/角色/VIP 等级。
    pub async fn update_user(
        &self,
        account: &str,
        email: &str,
        phone: &str,
        role: &str,
        vip_level: i64,
        token: Option<&str>,
    ) -> Result<bool> {
        let affected = match token {
            Some(token) => sqlx::query(
                r#"
                    UPDATE users
                    SET email = $1, phone = $2, role = $3, vip_level = $4, token = $5
                    WHERE account = $6
                    "#,
            )
            .bind(email)
            .bind(phone)
            .bind(role)
            .bind(vip_level)
            .bind(token)
            .bind(account)
            .execute(&self.pool)
            .await?
            .rows_affected(),
            None => sqlx::query(
                r#"
                    UPDATE users SET email = $1, phone = $2, role = $3, vip_level = $4
                    WHERE account = $5
                    "#,
            )
            .bind(email)
            .bind(phone)
            .bind(role)
            .bind(vip_level)
            .bind(account)
            .execute(&self.pool)
            .await?
            .rows_affected(),
        };
        Ok(affected > 0)
    }

    /// 设置 VIP 到期时间（Unix 秒；0 = 不限期）。
    pub async fn set_user_vip_expiry(&self, account: &str, expires_at: i64) -> Result<bool> {
        let affected = sqlx::query("UPDATE users SET vip_expires_at = $1 WHERE account = $2")
            .bind(expires_at)
            .bind(account)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// 设置/清除管理员禁用标记，同时刷新设置更新时间。
    pub async fn set_user_disabled(&self, account: &str, disabled: bool, now: i64) -> Result<bool> {
        let affected = sqlx::query(
            "UPDATE users SET disabled = $1, settings_updated_at = $2 WHERE account = $3",
        )
        .bind(i64::from(disabled))
        .bind(now)
        .bind(account)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// 标记某用户的设置已变更（客户端在下次启动时据此决定是否重新加载）。
    pub async fn mark_settings_updated(&self, account: &str, now: i64) -> Result<()> {
        sqlx::query("UPDATE users SET settings_updated_at = $1 WHERE account = $2")
            .bind(now)
            .bind(account)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 把已过期但仍标记为 VIP 的账号降级为 Free，返回被降级的账号。
    pub async fn downgrade_expired_vips(&self, now: i64) -> Result<Vec<String>> {
        let accounts: Vec<String> = sqlx::query_scalar(
            "SELECT account FROM users \
             WHERE role = $1 AND vip_expires_at > 0 AND vip_expires_at <= $2",
        )
        .bind(ROLE_VIP)
        .bind(now)
        .fetch_all(&self.pool)
        .await?;
        if accounts.is_empty() {
            return Ok(accounts);
        }
        sqlx::query(
            "UPDATE users SET role = $1, settings_updated_at = $2 \
             WHERE role = $3 AND vip_expires_at > 0 AND vip_expires_at <= $4",
        )
        .bind(ROLE_FREE)
        .bind(now)
        .bind(ROLE_VIP)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(accounts)
    }

    /// 读取某用户的自定义品牌（未设置返回 `None`）。
    pub async fn user_branding(
        &self,
        account: &str,
    ) -> Result<Option<shared_control::models::UserBrandingRow>> {
        Ok(
            sqlx::query_as::<_, shared_control::models::UserBrandingRow>(
                "SELECT account, name, email, phone, text, logo_file, updated_at \
             FROM user_branding WHERE account = $1",
            )
            .bind(account)
            .fetch_optional(&self.pool)
            .await?,
        )
    }

    /// 写入/覆盖某用户的自定义品牌信息。
    #[allow(clippy::too_many_arguments)]
    pub async fn save_user_branding(
        &self,
        account: &str,
        name: &str,
        email: &str,
        phone: &str,
        text: &str,
        logo_file: &str,
        now: i64,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO user_branding (account, name, email, phone, text, logo_file, updated_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            ON CONFLICT(account) DO UPDATE SET
                name = excluded.name,
                email = excluded.email,
                phone = excluded.phone,
                text = excluded.text,
                logo_file = excluded.logo_file,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(account)
        .bind(name)
        .bind(email)
        .bind(phone)
        .bind(text)
        .bind(logo_file)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 读取某用户自定义的 Relay/STUN 覆盖。
    pub async fn user_policy(
        &self,
        account: &str,
    ) -> Result<Option<(Vec<common::RelayServer>, Vec<common::StunServer>)>> {
        let row = sqlx::query_as::<_, shared_control::models::UserPolicyRow>(
            "SELECT account, relays, stuns, updated_at FROM user_policies WHERE account = $1",
        )
        .bind(account)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| {
            let relays = serde_json::from_str(&row.relays).unwrap_or_default();
            let stuns = serde_json::from_str(&row.stuns).unwrap_or_default();
            (relays, stuns)
        }))
    }

    /// 写入/覆盖某用户自定义的 Relay/STUN 覆盖。
    pub async fn save_user_policy(
        &self,
        account: &str,
        relays: &[common::RelayServer],
        stuns: &[common::StunServer],
        now: i64,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO user_policies (account, relays, stuns, updated_at)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT(account) DO UPDATE SET
                relays = excluded.relays,
                stuns = excluded.stuns,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(account)
        .bind(serde_json::to_string(relays)?)
        .bind(serde_json::to_string(stuns)?)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 删除用户（GUI 删除用）；无记录时返回 false。
    pub async fn delete_user(&self, account: &str) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM users WHERE account = $1")
            .bind(account)
            .execute(&self.pool)
            .await?
            .rows_affected();
        if affected > 0 {
            sqlx::query("DELETE FROM peer_bindings WHERE account = $1")
                .bind(account)
                .execute(&self.pool)
                .await?;
            sqlx::query("DELETE FROM user_branding WHERE account = $1")
                .bind(account)
                .execute(&self.pool)
                .await?;
            sqlx::query("DELETE FROM user_policies WHERE account = $1")
                .bind(account)
                .execute(&self.pool)
                .await?;
        }
        Ok(affected > 0)
    }

    /// 解绑某用户名下的指定 Peer（GUI 用）；返回是否真的删掉了绑定。
    pub async fn remove_binding(&self, peer_id: &str) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM peer_bindings WHERE peer_id = $1")
            .bind(peer_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// 绑定（或改绑）一个 Peer 到用户：同一 peer_id 覆盖，同一 Peer 可换用户。
    pub async fn upsert_binding(&self, peer_id: &str, account: &str, now: i64) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO peer_bindings (peer_id, account, bound_at)
            VALUES ($1, $2, $3)
            ON CONFLICT(peer_id) DO UPDATE SET
                account = excluded.account,
                bound_at = excluded.bound_at
            "#,
        )
        .bind(peer_id)
        .bind(account)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn binding_by_peer(&self, peer_id: &str) -> Result<Option<PeerBinding>> {
        Ok(sqlx::query_as::<_, PeerBinding>(
            "SELECT peer_id, account, bound_at FROM peer_bindings WHERE peer_id = $1",
        )
        .bind(peer_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn list_bindings(&self) -> Result<Vec<PeerBinding>> {
        Ok(sqlx::query_as::<_, PeerBinding>(
            "SELECT peer_id, account, bound_at FROM peer_bindings ORDER BY peer_id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    // ---------- peer_services（被动服务注册 / 凭据签发） ----------

    /// 登记一条 Peer 托管的被动服务并签发访问凭据。
    pub async fn register_peer_service(
        &self,
        id: &str,
        peer_id: &str,
        name: &str,
        now: i64,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO peer_services (id, peer_id, name, created_at)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT(id) DO UPDATE SET name = excluded.name
            "#,
        )
        .bind(id)
        .bind(peer_id)
        .bind(name)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 补写已有服务的名称（升级老库用；不改 ID/归属）。
    pub async fn set_peer_service_name(&self, id: &str, name: &str) -> Result<()> {
        sqlx::query("UPDATE peer_services SET name = $1 WHERE id = $2")
            .bind(name)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 把一个已存在的服务 ID 重新挂到当前 Peer 名下。
    pub async fn reassign_peer_service(&self, id: &str, peer_id: &str) -> Result<bool> {
        let affected = sqlx::query("UPDATE peer_services SET peer_id = $1 WHERE id = $2")
            .bind(peer_id)
            .bind(id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// 把旧 Peer 名下的全部被动服务迁移到新 Peer（身份漂移清理用）。
    pub async fn reassign_peer_services(&self, old_peer: &str, new_peer: &str) -> Result<u64> {
        let affected = sqlx::query("UPDATE peer_services SET peer_id = $1 WHERE peer_id = $2")
            .bind(new_peer)
            .bind(old_peer)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected)
    }

    /// 列出某 Peer 注册的全部被动服务（GUI/对账用）。
    pub async fn list_peer_services(&self, peer_id: &str) -> Result<Vec<PeerServiceRecord>> {
        Ok(sqlx::query_as::<_, PeerServiceRecord>(
            r#"SELECT id, peer_id, name, created_at
               FROM peer_services WHERE peer_id = $1 ORDER BY id"#,
        )
        .bind(peer_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// 删除某 Peer 名下登记的全部被动服务（管理员删除节点时清理）。
    pub async fn delete_peer_services(&self, peer_id: &str) -> Result<u64> {
        let affected = sqlx::query("DELETE FROM peer_services WHERE peer_id = $1")
            .bind(peer_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected)
    }

    /// 按服务 ID 查询注册记录（访客侧路由解析用）。
    pub async fn peer_service_by_id(&self, id: &str) -> Result<Option<PeerServiceRecord>> {
        Ok(sqlx::query_as::<_, PeerServiceRecord>(
            r#"SELECT id, peer_id, name, created_at
               FROM peer_services WHERE id = $1"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    // ---------- peer_virtual_ips（虚拟 IPv4 分配） ----------

    /// 释放某个 Peer 的虚拟 IPv4（身份漂移清理用）。
    pub async fn delete_peer_virtual_ip(&self, peer_id: &str) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM peer_virtual_ips WHERE peer_id = $1")
            .bind(peer_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// 查某个 Peer 已登记的虚拟 IPv4；从未分配过返回 `None`。
    pub async fn peer_virtual_ip(&self, peer_id: &str) -> Result<Option<String>> {
        Ok(sqlx::query_scalar::<_, String>(
            "SELECT virtual_ip FROM peer_virtual_ips WHERE peer_id = $1",
        )
        .bind(peer_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// 写入/覆盖某个 Peer 的虚拟 IPv4。
    pub async fn assign_peer_virtual_ip(
        &self,
        peer_id: &str,
        virtual_ip: &str,
        now: i64,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO peer_virtual_ips (peer_id, virtual_ip, assigned_at)
            VALUES ($1, $2, $3)
            ON CONFLICT(peer_id) DO UPDATE SET
                virtual_ip = excluded.virtual_ip,
                assigned_at = excluded.assigned_at
            "#,
        )
        .bind(peer_id)
        .bind(virtual_ip)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 取某个 Peer 的虚拟 IPv4，没有就现分配一个并落库，**幂等**。
    pub async fn allocate_peer_id(&self, now: i64) -> Result<String> {
        const PREFIX: &str = "a";
        const FIRST: u32 = 20001;
        const MAX_PROBES: u32 = 100_000;

        let mut taken: HashSet<String> =
            sqlx::query_scalar::<_, String>("SELECT peer_id FROM peers_meta")
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .collect();
        taken.extend(
            sqlx::query_scalar::<_, String>("SELECT peer_id FROM peer_virtual_ips")
                .fetch_all(&self.pool)
                .await?,
        );
        taken.extend(
            sqlx::query_scalar::<_, String>("SELECT DISTINCT peer_id FROM peer_services")
                .fetch_all(&self.pool)
                .await?,
        );

        for index in 0..MAX_PROBES {
            let candidate = format!("{PREFIX}{}", FIRST + index);
            if taken.contains(&candidate) {
                continue;
            }
            // 主键冲突 = 另一个请求刚好抢到了同一个号段，换下一个继续。
            let inserted = sqlx::query(
                "INSERT INTO peers_meta (peer_id, remote_ip, is_online, last_seen) \
                 VALUES ($1, '', 0, $2) ON CONFLICT(peer_id) DO NOTHING",
            )
            .bind(&candidate)
            .bind(now)
            .execute(&self.pool)
            .await?;
            if inserted.rows_affected() == 1 {
                return Ok(candidate);
            }
        }
        anyhow::bail!("Peer ID 分配失败：连续 {MAX_PROBES} 个候选都已被占用")
    }

    pub async fn ensure_peer_virtual_ip(&self, peer_id: &str, now: i64) -> Result<String> {
        if let Some(existing) = self.peer_virtual_ip(peer_id).await? {
            return Ok(existing);
        }
        let taken: HashSet<String> =
            sqlx::query_scalar::<_, String>("SELECT virtual_ip FROM peer_virtual_ips")
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .collect();
        let slot = virtual_ip::probe(virtual_ip::random_probe_start(), |index| {
            !taken.contains(&format_ipv4(virtual_ip::address_of(index)))
        })
        .ok_or_else(|| {
            anyhow::anyhow!(
                "虚拟 IP 池已占满（{} 个可用地址全部被占用），无法为 {peer_id} 分配新地址",
                virtual_ip::POOL_SIZE
            )
        })?;
        let address = format_ipv4(virtual_ip::address_of(slot));
        self.assign_peer_virtual_ip(peer_id, &address, now).await?;
        tracing::info!(%peer_id, %address, "已分配虚拟 IPv4");
        Ok(address)
    }

    // ---------- server_nodes（Server 节点类型与端口范围） ----------

    /// 登记/更新一个 Server 节点。
    pub async fn upsert_server_node(
        &self,
        peer_id: &str,
        info: &common::ServerNodeInfo,
        token_account: &str,
        now: i64,
    ) -> Result<()> {
        sqlx::query(
            r#"
            INSERT INTO server_nodes
                (peer_id, addr4, addr6, domain, port_range_begin, port_range_end, token_account, updated_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT(peer_id) DO UPDATE SET
                addr4 = excluded.addr4,
                addr6 = excluded.addr6,
                domain = excluded.domain,
                port_range_begin = excluded.port_range_begin,
                port_range_end = excluded.port_range_end,
                token_account = excluded.token_account,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(peer_id)
        .bind(&info.addr4)
        .bind(&info.addr6)
        .bind(&info.domain)
        .bind(i64::from(info.port_range_begin.unwrap_or(0)))
        .bind(i64::from(info.port_range_end.unwrap_or(0)))
        .bind(token_account)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 删除一个 Server 节点记录（身份漂移清理用）。
    pub async fn delete_server_node(&self, peer_id: &str) -> Result<bool> {
        let affected = sqlx::query("DELETE FROM server_nodes WHERE peer_id = $1")
            .bind(peer_id)
            .execute(&self.pool)
            .await?
            .rows_affected();
        Ok(affected > 0)
    }

    /// 查一个 Server 节点记录；不是 Server 节点（或不存在）返回 `None`。
    pub async fn server_node(&self, peer_id: &str) -> Result<Option<ServerNodeRecord>> {
        Ok(sqlx::query_as::<_, ServerNodeRecord>(
            "SELECT peer_id, addr4, addr6, domain, port_range_begin, port_range_end, \
             token_account, updated_at FROM server_nodes WHERE peer_id = $1",
        )
        .bind(peer_id)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// 该 Peer 是否是 `server` 类型节点。
    pub async fn is_server_node(&self, peer_id: &str) -> Result<bool> {
        let count =
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM server_nodes WHERE peer_id = $1")
                .bind(peer_id)
                .fetch_one(&self.pool)
                .await?;
        Ok(count > 0)
    }

    /// 批量查节点类型：`peer_id` → `node` / `server`。
    pub async fn node_types(&self, peer_ids: &[String]) -> Result<HashMap<String, String>> {
        let mut types = HashMap::new();
        for peer_id in peer_ids {
            let node_type = if self.is_server_node(peer_id).await? {
                common::NODE_TYPE_SERVER
            } else {
                common::NODE_TYPE_NODE
            };
            types.insert(peer_id.clone(), node_type.to_owned());
        }
        Ok(types)
    }

    /// 全部 Server 节点记录（管理面展示用）。
    pub async fn list_server_nodes(&self) -> Result<Vec<ServerNodeRecord>> {
        Ok(sqlx::query_as::<_, ServerNodeRecord>(
            "SELECT peer_id, addr4, addr6, domain, port_range_begin, port_range_end, \
             token_account, updated_at FROM server_nodes ORDER BY peer_id",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    // ---------- audit_logs ----------

    /// Append one audit event and return its database id.
    pub async fn append_audit_log(&self, event: &NewAuditLog) -> Result<i64> {
        let details = serde_json::to_string(&event.details).unwrap_or_else(|_| "{}".to_owned());
        let id = sqlx::query_scalar::<_, i64>(
            "INSERT INTO audit_logs \
             (timestamp, actor_id, actor_ip, event_category, action, target, status, details) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id",
        )
        .bind(event.timestamp)
        .bind(&event.actor_id)
        .bind(&event.actor_ip)
        .bind(&event.event_category)
        .bind(&event.action)
        .bind(&event.target)
        .bind(&event.status)
        .bind(details)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// Query audit rows newest-first plus the total count for pagination.
    pub async fn query_audit_logs(
        &self,
        filter: &AuditLogFilter,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<AuditLog>, i64)> {
        let (items, total) = self
            .audit_logs_page(filter, limit.clamp(1, 500), offset.max(0))
            .await?;
        Ok((
            items.into_iter().map(AuditLogRow::into_log).collect(),
            total,
        ))
    }

    /// Export helper: same filters, no pagination (bounded by the caller).
    pub async fn export_audit_logs(
        &self,
        filter: &AuditLogFilter,
        limit: i64,
    ) -> Result<Vec<AuditLog>> {
        let (items, _) = self
            .audit_logs_page(filter, limit.clamp(1, 100_000), 0)
            .await?;
        Ok(items.into_iter().map(AuditLogRow::into_log).collect())
    }

    /// Remove audit rows older than `cutoff` (used for client/server retention).
    pub async fn purge_audit_logs_before(&self, cutoff: i64) -> Result<u64> {
        let result = sqlx::query("DELETE FROM audit_logs WHERE timestamp < $1")
            .bind(cutoff)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }

    async fn audit_logs_page(
        &self,
        filter: &AuditLogFilter,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<AuditLogRow>, i64)> {
        // Postgres 对裸 `$n IS NULL` 推断不出参数类型，必须显式 CAST；
        // 两个后端都接受 CAST(x AS BIGINT/TEXT)。
        let count_sql = "SELECT COUNT(*) FROM audit_logs WHERE \
            (CAST($1 AS BIGINT) IS NULL OR timestamp >= CAST($2 AS BIGINT)) AND \
            (CAST($3 AS BIGINT) IS NULL OR timestamp <= CAST($4 AS BIGINT)) AND \
            (CAST($5 AS TEXT) IS NULL OR actor_id = CAST($6 AS TEXT)) AND \
            (CAST($7 AS TEXT) IS NULL OR event_category = CAST($8 AS TEXT)) AND \
            (CAST($9 AS TEXT) IS NULL OR action = CAST($10 AS TEXT)) AND \
            (CAST($11 AS TEXT) IS NULL OR status = CAST($12 AS TEXT)) AND \
            (CAST($13 AS TEXT) IS NULL OR target = CAST($14 AS TEXT))";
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
            target, status, details FROM audit_logs WHERE \
            (CAST($1 AS BIGINT) IS NULL OR timestamp >= CAST($2 AS BIGINT)) AND \
            (CAST($3 AS BIGINT) IS NULL OR timestamp <= CAST($4 AS BIGINT)) AND \
            (CAST($5 AS TEXT) IS NULL OR actor_id = CAST($6 AS TEXT)) AND \
            (CAST($7 AS TEXT) IS NULL OR event_category = CAST($8 AS TEXT)) AND \
            (CAST($9 AS TEXT) IS NULL OR action = CAST($10 AS TEXT)) AND \
            (CAST($11 AS TEXT) IS NULL OR status = CAST($12 AS TEXT)) AND \
            (CAST($13 AS TEXT) IS NULL OR target = CAST($14 AS TEXT)) \
            ORDER BY timestamp DESC, id DESC LIMIT $15 OFFSET $16";
        let rows = sqlx::query_as::<_, AuditLogRow>(list_sql)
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
    use common::RelayServer;

    // ---------- 口令哈希与会话票据 ----------

    /// 同一口令两次哈希必须不同（各自随机盐），且都能校验通过。
    #[test]
    fn password_hash_is_salted_and_verifiable() {
        let first = hash_password("admin").expect("哈希");
        let second = hash_password("admin").expect("哈希");
        assert_ne!(first, second, "bcrypt 应带随机盐");
        assert!(verify_password("admin", &first));
        assert!(verify_password("admin", &second));
        assert!(!verify_password("wrong", &first), "错误口令必须校验失败");
        // 明文绝不能出现在存储形态里。
        assert!(!first.contains("admin"), "哈希里不得含明文");
        assert!(first.starts_with("$2"), "应为 bcrypt 模块标识: {first}");
    }

    /// 票据：正常往返、篡改载荷/签名、换密钥、过期都要被拒。
    #[test]
    fn session_token_rejects_tampering_and_expiry() {
        let secret = "unit-test-secret";
        let token = sign_session("admin", ROLE_ADMIN, 2_000, secret);
        assert_eq!(
            verify_session(&token, secret, 1_000),
            Some(("admin".to_owned(), ROLE_ADMIN.to_owned()))
        );

        // 改签名段 → 拒。
        let (payload, signature) = token.split_once('.').expect("两段");
        assert!(verify_session(
            &format!(
                "{payload}.{}",
                base64::Engine::encode(
                    &base64::engine::general_purpose::URL_SAFE_NO_PAD,
                    vec![0u8; 32]
                )
            ),
            secret,
            1_000
        )
        .is_none());

        // 改载荷（提权成别的角色）→ 签名不匹配，拒。
        let forged_payload = base64::Engine::encode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            br#"{"sub":"admin","role":"Admin","exp":2000}"#,
        );
        assert!(verify_session(&format!("{forged_payload}.{signature}"), secret, 1_000).is_none());

        // 换密钥签的票据 → 拒。
        assert!(verify_session(&token, "other-secret", 1_000).is_none());

        // 过期 → 拒。
        assert!(verify_session(&token, secret, 2_000).is_none());

        // 结构不合法 → 拒而不是 panic。
        for bad in ["", "abc", "a.b.c", "no-dot"] {
            assert!(
                verify_session(bad, secret, 1_000).is_none(),
                "{bad:?} 应被拒"
            );
        }
    }

    #[tokio::test]
    async fn audit_logs_are_filtered_and_paginated() -> Result<()> {
        let db = Database::init(&temp_db_path("audit-log")).await?;
        let first = NewAuditLog::new(
            "admin",
            "127.0.0.1",
            "auth",
            "login",
            "admin",
            "success",
            serde_json::json!({ "role": "Admin" }),
        );
        let second = NewAuditLog {
            timestamp: first.timestamp + 1,
            actor_id: "peer_a".into(),
            event_category: "service".into(),
            action: "access.connected".into(),
            target: "svc-1".into(),
            status: "success".into(),
            details: serde_json::json!({ "port": 19090 }),
            ..first.clone()
        };
        db.append_audit_log(&first).await?;
        db.append_audit_log(&second).await?;

        let filter = AuditLogFilter {
            event_category: Some("service".into()),
            ..Default::default()
        };
        let (items, total) = db.query_audit_logs(&filter, 10, 0).await?;
        assert_eq!(total, 1);
        assert_eq!(items[0].actor_id, "peer_a");
        let exported = db.export_audit_logs(&filter, 100).await?;
        assert_eq!(exported.len(), 1);
        assert_eq!(db.purge_audit_logs_before(second.timestamp + 1).await?, 2);
        Ok(())
    }

    #[tokio::test]
    async fn seed_default_admin_is_idempotent_and_password_protected() {
        let db = Database::init(&temp_db_path("admin-seed"))
            .await
            .expect("库");
        // 首次播种建号。
        assert!(
            db.seed_default_admin("admin", 1_000).await.expect("播种"),
            "首次应建号"
        );
        let hash = db
            .password_hash_of(DEFAULT_ADMIN_ACCOUNT)
            .await
            .expect("查询")
            .expect("账号存在");
        assert!(verify_password("admin", &hash), "默认口令应能校验");
        let user = db
            .user_by_account(DEFAULT_ADMIN_ACCOUNT)
            .await
            .expect("查询")
            .expect("账号存在");
        assert_eq!(user.role, ROLE_ADMIN);

        // 第二次播种不建号、不覆盖口令。
        assert!(
            !db.seed_default_admin("changed", 2_000)
                .await
                .expect("重复播种"),
            "重复播种不应再建号"
        );
        assert!(verify_password("admin", &hash), "重复播种不得覆盖既有口令");
    }

    #[tokio::test]
    async fn password_hash_is_empty_for_token_only_accounts() {
        let db = Database::init(&temp_db_path("token-user"))
            .await
            .expect("库");
        db.create_user("peer_user", "", "", ROLE_FREE, 0, "tok", "", 1)
            .await
            .expect("建号");
        assert_eq!(
            db.password_hash_of("peer_user").await.expect("查询"),
            Some(String::new()),
            "没有口令的账号应返回空串（调用方据此拒口令登录）"
        );
    }

    // ---------- 虚拟 IPv4 分配 ----------

    /// 点分十进制 → u32（测试里把库里的字符串还原成数值再判定网段）。
    fn parse_dotted(address: &str) -> u32 {
        address
            .split('.')
            .map(|octet| octet.parse::<u32>().expect("点分十进制 octet"))
            .fold(0u32, |value, octet| (value << 8) | octet)
    }

    /// 虚拟 IP：幂等领取、不同 Peer 不撞车、落盘后重启仍归同一个 Peer。
    #[tokio::test]
    async fn ensure_peer_virtual_ip_is_idempotent_and_persistent() -> Result<()> {
        let path = temp_db_path("virtual-ip");
        let first_for_peer_a = {
            let db = Database::init(&path).await?;
            // 从没分配过 → 现分配一个，且落在 CGNAT /10 的可分配区间内。
            let address = db.ensure_peer_virtual_ip("peer_a", 1_700_000_000).await?;
            assert!(
                virtual_ip::is_allocatable(parse_dotted(&address)),
                "分配结果必须可分配，得到 {address}"
            );
            // 重复领取是幂等的：同一 Peer 拿到同一个地址。
            assert_eq!(
                db.ensure_peer_virtual_ip("peer_a", 1_700_000_500).await?,
                address
            );
            assert_eq!(db.peer_virtual_ip("peer_a").await?, Some(address.clone()));
            let assigned_at: i64 = sqlx::query_scalar(
                "SELECT assigned_at FROM peer_virtual_ips WHERE peer_id = 'peer_a'",
            )
            .fetch_one(db.pool())
            .await?;
            assert_eq!(assigned_at, 1_700_000_000, "重复领取不得刷新首次分配时间");

            // 不同 Peer 拿到不同地址（唯一索引兜底，任何重号都会在这里炸）。
            let address_b = db.ensure_peer_virtual_ip("peer_b", 1_700_000_001).await?;
            assert_ne!(address_b, address, "两个 Peer 不能拿到同一个虚拟 IP");
            address
        };

        // 重开同一个库（= 服务重启）：地址必须原样还给同一个 Peer。
        let db = Database::init(&path).await?;
        assert_eq!(
            db.ensure_peer_virtual_ip("peer_a", 1_700_000_900).await?,
            first_for_peer_a,
            "重启后必须把同一个地址还给同一个 Peer"
        );
        assert!(
            db.peer_virtual_ip("ghost").await?.is_none(),
            "未分配过的 Peer 应查不到"
        );
        fs::remove_file(&path).ok();
        Ok(())
    }

    /// `assign_peer_virtual_ip` 是 UPSERT：同一 Peer 改地址只留一行；
    #[tokio::test]
    async fn assign_peer_virtual_ip_upserts_and_rejects_duplicates() -> Result<()> {
        let db = Database::init(&temp_db_path("virtual-ip-upsert")).await?;
        db.assign_peer_virtual_ip("peer_a", "100.64.7.23", 1)
            .await?;
        db.assign_peer_virtual_ip("peer_a", "100.64.7.24", 2)
            .await?;
        assert_eq!(
            db.peer_virtual_ip("peer_a").await?,
            Some("100.64.7.24".to_owned()),
            "UPSERT 应覆盖同一行而不是追加"
        );
        assert!(
            db.assign_peer_virtual_ip("peer_b", "100.64.7.24", 3)
                .await
                .is_err(),
            "地址重号必须被唯一索引挡下"
        );
        assert!(
            db.peer_virtual_ip("peer_b").await?.is_none(),
            "失败的写入不得留下痕迹"
        );
        Ok(())
    }

    /// VIP 到期：读取即降级、后台落盘，以及品牌/用户策略覆盖的往返。
    #[tokio::test]
    async fn vip_expiry_branding_and_per_user_policy_roundtrip() -> Result<()> {
        let now = 1_700_000_000;
        // 读取路径的角色计算：到期前 VIP、到期后 Free、无到期时间保持原角色。
        assert_eq!(effective_role(ROLE_VIP, 0, now), ROLE_VIP);
        assert_eq!(effective_role(ROLE_VIP, now + 10, now), ROLE_VIP);
        assert_eq!(effective_role(ROLE_VIP, now, now), ROLE_FREE);
        assert_eq!(effective_role(ROLE_FREE, now - 10, now), ROLE_FREE);
        assert_eq!(vip_days_left(ROLE_VIP, now + 86_400, now), Some(1));
        assert_eq!(vip_days_left(ROLE_VIP, now + 1, now), Some(1));
        assert_eq!(vip_days_left(ROLE_VIP, now, now), Some(0));
        assert_eq!(vip_days_left(ROLE_FREE, now + 86_400, now), None);

        let path = temp_db_path("vip-branding-policy");
        let db = Database::init(&path).await?;
        db.create_user("vip1", "", "", ROLE_VIP, 1, "tk-vip1", "", now)
            .await?;
        db.set_user_vip_expiry("vip1", now - 1).await?;
        let loaded = db.user_by_account("vip1").await?.expect("用户存在");
        assert_eq!(
            effective_role(&loaded.role, loaded.vip_expires_at, now),
            ROLE_FREE,
            "已过期的 VIP 读取时必须按 Free 处理"
        );
        assert_eq!(
            db.downgrade_expired_vips(now).await?,
            vec!["vip1".to_owned()]
        );
        assert_eq!(
            db.user_by_account("vip1").await?.expect("用户存在").role,
            ROLE_FREE
        );

        // 自定义品牌：写入 → 读回。
        db.save_user_branding(
            "vip1",
            "MyBrand",
            "a@b.com",
            "400",
            "hello",
            "vip1-logo.png",
            now,
        )
        .await?;
        let branding = db.user_branding("vip1").await?.expect("品牌存在");
        assert_eq!(branding.name, "MyBrand");
        assert_eq!(branding.logo_file, "vip1-logo.png");

        // 每用户 Relay/STUN 覆盖：写入 → 读回。
        let relays = vec![common::RelayServer {
            url: "turn:example.com:3478?transport=udp".into(),
            username: "u".into(),
            credential: "p".into(),
        }];
        let stuns = vec![common::StunServer {
            url: "stun:example.com:3478".into(),
        }];
        db.save_user_policy("vip1", &relays, &stuns, now).await?;
        let (read_relays, read_stuns) = db.user_policy("vip1").await?.expect("覆盖存在");
        assert_eq!(read_relays, relays);
        assert_eq!(read_stuns, stuns);

        // 删除用户时一并清理。
        assert!(db.delete_user("vip1").await?);
        assert!(db.user_branding("vip1").await?.is_none());
        assert!(db.user_policy("vip1").await?.is_none());
        fs::remove_file(&path).ok();
        Ok(())
    }

    /// 每个用例独立的临时库，避免并行测试互相覆盖。
    fn temp_db_path(tag: &str) -> String {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        std::env::temp_dir()
            .join(format!(
                "taromesh-web-{}-{tag}-{unique}.db",
                std::process::id()
            ))
            .to_string_lossy()
            .into_owned()
    }

    fn sample_policy(max: u32) -> UserPolicy {
        UserPolicy {
            max_connections: max,
            max_publish_ports: 2,
            rate_limit_kbps: Some(1024),
            relays: vec![RelayServer {
                url: "turn:198.18.243.149:3478?transport=udp".into(),
                username: "taromesh_user".into(),
                credential: "taromesh_password".into(),
            }],
            stuns: common::default_stun_servers(),
        }
    }

    #[test]
    fn db_path_prefers_env_then_defaults() {
        assert_eq!(
            db_path_from_env(),
            DEFAULT_DB_PATH,
            "默认 ./taromesh-web.db"
        );
    }

    /// 后端选择：只有 postgres(ql):// 走 PostgreSQL，其余（含 :memory:）仍是 SQLite。
    #[test]
    fn backend_is_chosen_by_url_scheme() {
        assert!(is_postgres_url("postgres://u:p@127.0.0.1:5432/db"));
        assert!(is_postgres_url("PostgreSQL://u:p@host/db"));
        assert!(is_postgres_url("  postgresql://u:p@host/db  "));
        for sqlite in ["./taromesh-web.db", ":memory:", "sqlite://x.db", ""] {
            assert!(!is_postgres_url(sqlite), "{sqlite:?} 不应走 PostgreSQL");
        }
    }

    /// :memory: 后端必须是 SQLite，且能正常建表读回。
    #[tokio::test]
    async fn memory_database_stays_on_sqlite() -> Result<()> {
        let db = Database::init(":memory:").await?;
        assert!(!db.is_postgres(), ":memory: 应走 SQLite");
        db.upsert_peer("peer-mem", "10.0.0.1", true, 42).await?;
        let peers = db.list_peers().await?;
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].last_seen, 42);
        Ok(())
    }

    #[tokio::test]
    async fn peer_meta_upserts_and_reloads_after_restart() -> Result<()> {
        let path = temp_db_path("peers");
        {
            let db = Database::init(&path).await?;
            db.upsert_peer("peer-a", "10.0.0.9", true, 1_700_000_100)
                .await?;
            db.upsert_peer("peer-b", "10.0.0.10", true, 1_700_000_101)
                .await?;
            // 上下线会覆盖同一行，而不是追加。
            db.upsert_peer("peer-a", "10.0.0.9", false, 1_700_000_200)
                .await?;
        }

        // 重新打开（等价于进程重启）后数据仍在。
        let db = Database::init(&path).await?;
        let peers = db.list_peers().await?;
        assert_eq!(peers.len(), 2);
        let peer_a = peers
            .iter()
            .find(|peer| peer.peer_id == "peer-a")
            .expect("peer-a 应在库中");
        assert!(!peer_a.is_online);
        assert_eq!(peer_a.remote_ip, "10.0.0.9");
        assert_eq!(peer_a.last_seen, 1_700_000_200);
        fs::remove_file(&path).ok();
        Ok(())
    }

    #[tokio::test]
    async fn peer_device_metadata_persists_and_blank_fields_do_not_erase_history() -> Result<()> {
        let db = Database::init(":memory:").await?;
        db.upsert_peer("peer-a", "203.0.113.9", true, 100).await?;
        db.upsert_peer_device(
            "peer-a",
            &common::ClientDeviceInfo {
                app_version: "0.1.4".into(),
                os_name: "Windows".into(),
                os_version: "10.0.26100".into(),
                mac_address: "AA:BB:CC:DD:EE:FF".into(),
            },
        )
        .await?;
        // 上下线刷新与空字段更新都不能清掉设备信息。
        db.upsert_peer("peer-a", "203.0.113.10", false, 200).await?;
        db.upsert_peer_device(
            "peer-a",
            &common::ClientDeviceInfo {
                app_version: "0.1.5".into(),
                ..Default::default()
            },
        )
        .await?;
        let peers = db.list_peers().await?;
        assert_eq!(peers.len(), 1);
        let peer = &peers[0];
        assert_eq!(peer.app_version, "0.1.5");
        assert_eq!(peer.os_name, "Windows");
        assert_eq!(peer.os_version, "10.0.26100");
        assert_eq!(peer.mac_address, "AA:BB:CC:DD:EE:FF");
        assert_eq!(peer.remote_ip, "203.0.113.10");
        assert!(!peer.is_online);
        Ok(())
    }

    /// 旧库迁移：没有 stuns 列的 policies 表在 init 后自动补列，
    #[tokio::test]
    async fn init_migrates_policies_without_stuns_column() -> Result<()> {
        let path = temp_db_path("policy-migrate");
        // 先按旧 schema 建库并写入一行策略（无 stuns 列）。
        {
            let options = sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true);
            let pool = sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(options)
                .await?;
            sqlx::query(
                "CREATE TABLE policies (
                    user_type TEXT PRIMARY KEY,
                    max_connections INTEGER NOT NULL,
                    max_publish_ports INTEGER NOT NULL,
                    rate_limit_kbps INTEGER,
                    relays TEXT NOT NULL DEFAULT '[]',
                    updated_at INTEGER NOT NULL DEFAULT 0
                )",
            )
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO policies (user_type, max_connections, max_publish_ports, relays)
                 VALUES ('vip_user', 77, 5, '[]')",
            )
            .execute(&pool)
            .await?;
            pool.close().await;
        }

        // Database::init 应补上 stuns 列，旧数据照常可读。
        let db = Database::init(&path).await?;
        let loaded = db
            .load_policy("vip_user")
            .await?
            .expect("迁移后旧策略行仍可读");
        assert_eq!(loaded.max_connections, 77);
        assert_eq!(loaded.stuns.len(), 4, "未配置 STUN 的旧数据应回落默认列表");
        // 迁移后自定义 STUN 列表能正常落盘并读回。
        let mut policy = sample_policy(88);
        policy.stuns = vec![common::StunServer {
            url: "stun:example.com:3478".into(),
        }];
        db.save_policy("vip_user", &policy, 1_700_000_000).await?;
        let reloaded = db.load_policy("vip_user").await?.expect("应可读回");
        assert_eq!(reloaded.stuns.len(), 1);
        assert_eq!(reloaded.stuns[0].url, "stun:example.com:3478");
        fs::remove_file(&path).ok();
        Ok(())
    }

    #[tokio::test]
    async fn policy_save_and_load_roundtrip() -> Result<()> {
        let path = temp_db_path("policy");
        let db = Database::init(&path).await?;

        assert!(db.load_policy("vip_user").await?.is_none());
        db.save_policy("vip_user", &sample_policy(100), 1_700_000_000)
            .await?;

        let loaded = db
            .load_policy("vip_user")
            .await?
            .expect("刚保存的策略应能读出");
        assert_eq!(loaded.max_connections, 100);
        assert_eq!(loaded.max_publish_ports, 2);
        assert_eq!(loaded.rate_limit_kbps, Some(1024));
        assert_eq!(loaded.relays.len(), 1);
        assert!(loaded.relays[0].url.contains(":3478"));
        // STUN 列表也要完整落盘并原样读回，而不是每次现算。
        assert_eq!(loaded.stuns, sample_policy(100).stuns);
        assert_eq!(loaded.stuns.len(), 4);

        // 覆盖保存 + 不限速的 None 也要能往返。
        db.save_policy("vip_user", &sample_policy(42), 1_700_000_100)
            .await?;
        let mut unlimited = sample_policy(7);
        unlimited.rate_limit_kbps = None;
        db.save_policy("free_user", &unlimited, 1_700_000_100)
            .await?;

        let free = db
            .load_policy("free_user")
            .await?
            .expect("free_user 应已保存");
        assert_eq!(free.max_connections, 7);
        assert_eq!(free.rate_limit_kbps, None, "不限速必须存成 NULL 而非 0");
        // 两个套餐互相独立：保存 free_user 不会动到 vip_user。
        assert_eq!(
            db.load_policy("vip_user").await?.unwrap().max_connections,
            42
        );
        fs::remove_file(&path).ok();
        Ok(())
    }

    /// `signal_nodes` 的播种 → 覆盖 → 读回全链路。
    #[tokio::test]
    async fn signal_node_upserts_seeds_and_reloads() -> Result<()> {
        let path = temp_db_path("signal-nodes");
        let db = Database::init(&path).await?;

        assert!(db.list_signal_nodes().await?.is_empty(), "初始不应有记录");
        // 播种：白名单里配置过但还没注册过的节点，先落一行 Offline。
        db.seed_signal_node("sig-1", "127.0.0.1:8081").await?;
        let nodes = db.list_signal_nodes().await?;
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].status, SIGNAL_STATUS_OFFLINE);
        assert_eq!(nodes[0].last_sync_at, 0);

        // 注册通过后覆盖成 Online；重复播种不能把在线状态冲掉。
        db.upsert_signal_node(
            "sig-1",
            "127.0.0.1:8081",
            SIGNAL_STATUS_ONLINE,
            1_700_000_100,
        )
        .await?;
        db.seed_signal_node("sig-1", "127.0.0.1:8081").await?;
        let nodes = db.list_signal_nodes().await?;
        assert_eq!(nodes.len(), 1, "播种不应产生第二行");
        assert_eq!(nodes[0].status, SIGNAL_STATUS_ONLINE);
        assert_eq!(nodes[0].last_sync_at, 1_700_000_100);

        // 重新打开（等价于进程重启）后记录仍在，按 id 排序。
        db.upsert_signal_node("sig-0", "10.0.0.1:8081", SIGNAL_STATUS_OFFLINE, 0)
            .await?;
        let db = Database::init(&path).await?;
        let nodes = db.list_signal_nodes().await?;
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].id, "sig-0");
        assert_eq!(nodes[1].id, "sig-1");
        assert_eq!(nodes[1].status, SIGNAL_STATUS_ONLINE);
        fs::remove_file(&path).ok();
        Ok(())
    }

    /// 用户与绑定关系的全链路：创建 → 按 token 找人 → 绑定/改绑 → 重启仍在。
    #[tokio::test]
    async fn users_and_bindings_roundtrip() -> Result<()> {
        let path = temp_db_path("users");
        let db = Database::init(&path).await?;

        assert!(db.list_users().await?.is_empty(), "初始不应有用户");
        assert!(db.list_bindings().await?.is_empty(), "初始不应有绑定");

        db.create_user(
            "alice",
            "a@x.com",
            "13800000000",
            ROLE_VIP,
            3,
            "tk-a",
            "",
            1_700_000_000,
        )
        .await?;
        db.create_user("bob", "", "", ROLE_FREE, 0, "tk-b", "", 1_700_000_001)
            .await?;
        let users = db.list_users().await?;
        assert_eq!(users.len(), 2);
        assert_eq!(users[0].account, "alice", "按账号排序");
        assert_eq!(users[0].role, ROLE_VIP);
        assert_eq!(users[0].vip_level, 3);
        assert_eq!(users[0].created_at, 1_700_000_000);
        assert_eq!(users[0].disabled, 0, "新用户默认启用");
        assert!(db.set_user_disabled("alice", true, 1_700_000_005).await?);
        assert_eq!(
            db.user_by_account("alice").await?.expect("alice").disabled,
            1
        );
        assert!(!db.set_user_disabled("ghost", true, 1_700_000_006).await?);
        assert!(db.set_user_disabled("alice", false, 1_700_000_007).await?);
        assert!(db.set_user_disabled("alice", true, 1_700_000_008).await?);

        // token 查人：命中 / 未命中 / 空串（空 token 永远查不到，防误绑全空凭据）。
        assert_eq!(
            db.token_owner("tk-a").await?.map(|user| user.account),
            Some("alice".into())
        );
        assert!(db.token_owner("tk-missing").await?.is_none());
        assert!(db.token_owner("").await?.is_none(), "空 token 必须查不到");

        // 绑定 + 改绑覆盖。
        db.upsert_binding("peer_a", "alice", 1_700_000_010).await?;
        db.upsert_binding("peer_b", "bob", 1_700_000_011).await?;
        db.upsert_binding("peer_b", "alice", 1_700_000_012).await?;
        let bindings = db.list_bindings().await?;
        assert_eq!(bindings.len(), 2, "改绑不应产生新行");
        let peer_b = db.binding_by_peer("peer_b").await?.expect("peer_b 有绑定");
        assert_eq!(peer_b.account, "alice", "改绑后归属 alice");
        assert_eq!(peer_b.bound_at, 1_700_000_012);
        assert!(db.binding_by_peer("peer_x").await?.is_none());

        // 重启后全部仍在。
        drop(db);
        let db = Database::init(&path).await?;
        assert_eq!(db.list_users().await?.len(), 2);
        assert_eq!(
            db.binding_by_peer("peer_a").await?.map(|b| b.account),
            Some("alice".into())
        );
        fs::remove_file(&path).ok();
        Ok(())
    }

    /// 旧库的 update_artifacts 没有安装形态/runtime 列、唯一键也只有
    /// (platform,arch,channel,version)。初始化后必须补列、重建唯一键，
    /// 并且允许同版本同时存在 portable 和 installed 行。
    #[tokio::test]
    async fn init_migrates_update_artifacts_for_multiple_variants() -> Result<()> {
        let path = temp_db_path("update-artifacts-migrate");
        {
            let options = sqlx::sqlite::SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true);
            let pool = sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(options)
                .await?;
            sqlx::query(
                "CREATE TABLE update_artifacts (\
                 id INTEGER PRIMARY KEY AUTOINCREMENT, platform TEXT NOT NULL, \
                 arch TEXT NOT NULL DEFAULT '', channel TEXT NOT NULL DEFAULT 'stable', \
                 version TEXT NOT NULL, version_code BIGINT NOT NULL DEFAULT 0, \
                 url_type TEXT NOT NULL DEFAULT 'local', file_name TEXT NOT NULL DEFAULT '', \
                 url TEXT NOT NULL DEFAULT '', sha256 TEXT NOT NULL, \
                 size BIGINT NOT NULL DEFAULT 0, notes TEXT NOT NULL DEFAULT '', \
                 min_version TEXT NOT NULL DEFAULT '', published BIGINT NOT NULL DEFAULT 0, \
                 created_at BIGINT NOT NULL DEFAULT 0)",
            )
            .execute(&pool)
            .await?;
            sqlx::query(
                "CREATE UNIQUE INDEX idx_update_artifacts_unique \
                 ON update_artifacts(platform, arch, channel, version)",
            )
            .execute(&pool)
            .await?;
            sqlx::query(
                "INSERT INTO update_artifacts \
                 (platform, arch, channel, version, url_type, file_name, sha256, published, created_at) \
                 VALUES ('windows', 'x86_64', 'stable', '0.1.0', 'local', 'old.zip', 'abc', 1, 0)",
            )
            .execute(&pool)
            .await?;
            pool.close().await;
        }

        let db = Database::init(&path).await?;
        let old = db.published_updates("windows", "x86_64", "stable").await?;
        assert_eq!(old.len(), 1);
        assert!(old[0].runtime.is_empty());
        assert!(old[0].install_kind.is_empty());

        let new_row = |install_kind: &str, variant: &str, upgrade_mode: &str| {
            shared_control::models::NewUpdateArtifact {
                platform: "windows".into(),
                arch: "x86_64".into(),
                channel: "stable".into(),
                version: "0.2.0".into(),
                url_type: "local".into(),
                file_name: "x.zip".into(),
                sha256: "b".repeat(64),
                size: 1,
                published: true,
                install_kind: install_kind.into(),
                variant: variant.into(),
                upgrade_mode: upgrade_mode.into(),
                ..Default::default()
            }
        };
        db.insert_update_artifact(&new_row("portable", "zip", "replace-dir"), 1)
            .await?;
        db.insert_update_artifact(&new_row("installed", "nsis", "run-installer"), 1)
            .await?;
        let rows = db.published_updates("windows", "x86_64", "stable").await?;
        assert_eq!(rows.len(), 3, "同版本不同安装形态应可共存");

        drop(db);
        let db = Database::init(&path).await?;
        assert_eq!(
            db.published_updates("windows", "x86_64", "stable")
                .await?
                .len(),
            3
        );
        fs::remove_file(&path).ok();
        Ok(())
    }

    /// 回归：唯一键引用了旧库需要 ALTER 补出的 runtime/install_kind 列。
    /// 它不能在通用 SCHEMA_SQL 里提前执行，否则 PostgreSQL 启动迁移会在
    /// 补列之前报 `column "runtime" does not exist`。
    #[test]
    fn update_artifact_unique_index_is_created_after_columns() {
        assert!(
            shared_control::models::SCHEMA_SQL
                .iter()
                .all(|statement| !statement.contains("idx_update_artifacts_unique")),
            "唯一键必须由启动迁移在 ALTER TABLE 之后创建"
        );
        assert!(
            shared_control::models::UPDATE_ARTIFACTS_UNIQUE_INDEX_SQL
                .contains("runtime, install_kind, variant"),
            "唯一键应包含安装形态/runtime 列"
        );
    }
}
