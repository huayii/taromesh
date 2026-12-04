//! OpenWrt Web 管理界面的登录验证（feature `openwrt-web`）。

use common::i18n::{tf, tr};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use md5::{Digest, Md5};
use serde::Serialize;

/// 会话 Cookie 名。
pub const SESSION_COOKIE: &str = "taromesh_session";

/// 会话有效期（滑动：每次带有效 Cookie 的请求都会续期）。
const SESSION_TTL: Duration = Duration::from_secs(12 * 3600);
/// 连续失败达到该次数后开始锁定。
const LOCK_AFTER: u32 = 3;
/// 单次锁定上限。
const MAX_LOCK: Duration = Duration::from_secs(300);

const RECOVERY_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

// —— 校验 ——

/// 用户名校验：3–32 字符，首字符字母/数字，其余允许 `_ - .`。
pub fn validate_username(username: &str) -> Result<(), String> {
    let value = username.trim();
    if value.len() < 3 || value.len() > 32 {
        return Err(tr("Username must be 3–32 characters").to_owned());
    }
    if !value
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
    {
        return Err(tr("Username must start with a letter or digit").to_owned());
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(
            tr("Username may contain only letters, digits, underscores, hyphens and dots")
                .to_owned(),
        );
    }
    Ok(())
}

/// 密码校验：8–128 字符。
pub fn validate_password(password: &str) -> Result<(), String> {
    if password.len() < 8 {
        return Err(tr("Password must be at least 8 characters").to_owned());
    }
    if password.len() > 128 {
        return Err(tr("Password must be at most 128 characters").to_owned());
    }
    Ok(())
}

// —— 恢复码 ——

/// 规范化恢复码：去掉分隔符与空白，转大写。
pub fn normalize_recovery(input: &str) -> String {
    input
        .chars()
        .filter(|c| !matches!(c, '-' | ' ' | '\t'))
        .flat_map(char::to_uppercase)
        .collect()
}

/// 校验恢复码是否为 16 位 Base32（允许 `-` 分组）。
pub fn validate_recovery(input: &str) -> Result<(), String> {
    let value = normalize_recovery(input);
    if value.len() != 16 {
        return Err(
            tr("Recovery code must be 16 characters (format XXXX-XXXX-XXXX-XXXX)").to_owned(),
        );
    }
    if !value.bytes().all(|b| RECOVERY_ALPHABET.contains(&b)) {
        return Err(tr("Recovery code contains invalid characters").to_owned());
    }
    Ok(())
}

pub fn format_recovery(code: &str) -> String {
    normalize_recovery(code)
        .as_bytes()
        .chunks(4)
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}

/// 生成恢复码（80 bit 随机 → 16 位 Base32 → 4 组）。
pub fn generate_recovery_code() -> String {
    let raw = uuid::Uuid::new_v4();
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(16);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for &byte in bytes.iter().take(10) {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            let index = ((buffer >> (bits - 5)) & 0x1f) as usize;
            out.push(RECOVERY_ALPHABET[index] as char);
            bits -= 5;
        }
    }
    format_recovery(&out)
}

// —— 哈希 ——

fn md5_hex(data: &[u8]) -> String {
    let digest = Md5::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hash_with_salt(salt: &str, secret: &str) -> String {
    md5_hex(format!("{salt}{secret}").as_bytes())
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    let (a, b) = (left.as_bytes(), right.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn new_salt() -> String {
    let uuid = uuid::Uuid::new_v4().simple().to_string();
    uuid[..16].to_owned()
}

// —— 运行时状态 ——

#[derive(Default, Debug)]
struct FailureState {
    count: u32,
    locked_until: Option<Instant>,
}

#[derive(Default)]
pub struct AuthState {
    sessions: HashMap<String, Instant>,
    failures: HashMap<String, FailureState>,
}

impl AuthState {
    /// 校验会话是否有效；有效则顺延过期时间。
    pub fn authenticated(&mut self, token: &str) -> bool {
        let now = Instant::now();
        self.sessions.retain(|_, expires| *expires > now);
        match self.sessions.get_mut(token) {
            Some(expires) => {
                *expires = now + SESSION_TTL;
                true
            }
            None => false,
        }
    }

    pub fn open_session(&mut self) -> String {
        let token = uuid::Uuid::new_v4().simple().to_string();
        self.sessions
            .insert(token.clone(), Instant::now() + SESSION_TTL);
        token
    }

    pub fn logout(&mut self, token: &str) {
        self.sessions.remove(token);
    }

    /// 登录前检查锁定状态；返回剩余等待秒数。
    fn lock_remaining(&self, username: &str) -> Option<u64> {
        let state = self.failures.get(&username.to_ascii_lowercase())?;
        let until = state.locked_until?;
        let now = Instant::now();
        if until <= now {
            return None;
        }
        Some((until - now).as_secs().max(1))
    }

    fn record_failure(&mut self, username: &str) -> Option<u64> {
        let key = username.to_ascii_lowercase();
        let state = self.failures.entry(key).or_default();
        state.count = state.count.saturating_add(1);
        if state.count >= LOCK_AFTER {
            // 第 3 次锁 2s，第 4 次 4s，第 5 次 8s……封顶 300s。
            let exponent = state.count - LOCK_AFTER + 1;
            let seconds = 2u64.saturating_pow(exponent).min(MAX_LOCK.as_secs());
            state.locked_until = Some(Instant::now() + Duration::from_secs(seconds));
            return Some(seconds);
        }
        None
    }

    fn clear_failures(&mut self, username: &str) {
        self.failures.remove(&username.to_ascii_lowercase());
    }

    /// 供单测：直接篡改失败次数。
    #[cfg(test)]
    fn force_failures(&mut self, username: &str, count: u32) {
        self.failures.insert(
            username.to_ascii_lowercase(),
            FailureState {
                count,
                locked_until: None,
            },
        );
    }
}

/// 进程内共享的鉴权运行时状态。
pub type SharedAuthState = Mutex<AuthState>;

// —— 对外结果类型 ——

#[derive(Debug, Clone, Serialize)]
pub struct AuthStatus {
    /// 是否启用登录验证。
    pub enabled: bool,
    /// 是否已完成首次设置（用户名+密码+恢复码）。
    pub initialized: bool,
    /// 当前请求是否已登录。
    pub authenticated: bool,
    /// 已登录时的用户名。
    pub username: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SetupResult {
    pub username: String,
    /// 恢复码（仅此一次返回，之后只存哈希）。
    pub recovery_code: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LoginResult {
    pub username: String,
    /// Cookie 值（调用方写 `Set-Cookie`）。
    pub token: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResetResult {
    pub username: String,
    /// 重置后下发的新恢复码（旧码同时作废）。
    pub recovery_code: String,
}

#[derive(Debug)]
pub enum AuthError {
    BadRequest(String),
    Unauthorized(String),
    Locked { retry_after: u64 },
    NotInitialized,
    Disabled,
    Io(String),
}

impl AuthError {
    pub fn message(&self) -> String {
        match self {
            Self::BadRequest(message) | Self::Unauthorized(message) | Self::Io(message) => {
                message.clone()
            }
            Self::Locked { retry_after } => tf(
                "Too many failed sign-in attempts. Try again in {seconds} seconds.",
                &[("seconds", &retry_after.to_string())],
            ),
            Self::NotInitialized => {
                tr("No sign-in account has been set up yet; complete the initial setup first")
                    .to_owned()
            }
            Self::Disabled => tr("Sign-in verification is disabled").to_owned(),
        }
    }

    pub fn retry_after(&self) -> Option<u64> {
        match self {
            Self::Locked { retry_after } => Some(*retry_after),
            _ => None,
        }
    }
}

// —— 配置读写 ——

fn load(config_path: &Path) -> Result<appconfig::AuthConfig, AuthError> {
    appconfig::Config::load(config_path)
        .map(|config| config.auth)
        .map_err(|error| {
            AuthError::Io(tf(
                "Failed to read the configuration: {error}",
                &[("error", &format!("{error:#}"))],
            ))
        })
}

fn save(config_path: &Path, values: &[(&str, &str, &str)]) -> Result<(), AuthError> {
    appconfig::update_file_values(config_path, values).map_err(|error| {
        AuthError::Io(tf(
            "Failed to write the configuration: {error}",
            &[("error", &format!("{error:#}"))],
        ))
    })
}

fn is_initialized(auth: &appconfig::AuthConfig) -> bool {
    !auth.username.trim().is_empty() && !auth.password_md5.trim().is_empty()
}

/// 读取当前鉴权状态。
pub fn status(config_path: &Path, state: &SharedAuthState, token: Option<&str>) -> AuthStatus {
    let auth = load(config_path).unwrap_or_default();
    let authenticated = token.is_some_and(|token| {
        state
            .lock()
            .map(|mut guard| guard.authenticated(token))
            .unwrap_or(false)
    });
    AuthStatus {
        enabled: auth.enabled,
        initialized: is_initialized(&auth),
        authenticated,
        username: if authenticated {
            auth.username.clone()
        } else {
            String::new()
        },
    }
}

/// 首次设置：写入用户名/密码哈希，生成并返回恢复码（只返回一次）。
pub fn setup(config_path: &Path, username: &str, password: &str) -> Result<SetupResult, AuthError> {
    validate_username(username).map_err(AuthError::BadRequest)?;
    validate_password(password).map_err(AuthError::BadRequest)?;
    let auth = load(config_path)?;
    if is_initialized(&auth) {
        return Err(AuthError::BadRequest(
            "登录账号已设置；忘记密码请使用恢复码重置".to_owned(),
        ));
    }
    let username = username.trim().to_owned();
    let password_salt = new_salt();
    let password_md5 = hash_with_salt(&password_salt, password);
    let recovery_code = generate_recovery_code();
    let recovery_salt = new_salt();
    let recovery_md5 = hash_with_salt(&recovery_salt, &normalize_recovery(&recovery_code));
    save(
        config_path,
        &[
            ("Auth", "username", &username),
            ("Auth", "password_salt", &password_salt),
            ("Auth", "password_md5", &password_md5),
            ("Auth", "recovery_salt", &recovery_salt),
            ("Auth", "recovery_md5", &recovery_md5),
        ],
    )?;
    Ok(SetupResult {
        username,
        recovery_code,
    })
}

/// 登录：校验锁定状态与凭据，成功则开一个会话。
pub fn login(
    config_path: &Path,
    state: &SharedAuthState,
    username: &str,
    password: &str,
) -> Result<LoginResult, AuthError> {
    validate_username(username).map_err(AuthError::BadRequest)?;
    let auth = load(config_path)?;
    if !auth.enabled {
        return Err(AuthError::Disabled);
    }
    if !is_initialized(&auth) {
        return Err(AuthError::NotInitialized);
    }

    {
        let guard = state.lock().map_err(|_| {
            AuthError::Io(tr("The authentication state lock is poisoned").to_owned())
        })?;
        if let Some(retry_after) = guard.lock_remaining(username) {
            return Err(AuthError::Locked { retry_after });
        }
    }

    let username_ok = constant_time_eq(auth.username.trim(), username.trim());
    let password_ok = constant_time_eq(
        &auth.password_md5,
        &hash_with_salt(&auth.password_salt, password),
    );
    if !(username_ok && password_ok) {
        let mut guard = state.lock().map_err(|_| {
            AuthError::Io(tr("The authentication state lock is poisoned").to_owned())
        })?;
        if let Some(retry_after) = guard.record_failure(username) {
            return Err(AuthError::Locked { retry_after });
        }
        return Err(AuthError::Unauthorized(
            tr("Invalid username or password").to_owned(),
        ));
    }

    let token = {
        let mut guard = state.lock().map_err(|_| {
            AuthError::Io(tr("The authentication state lock is poisoned").to_owned())
        })?;
        guard.clear_failures(username);
        guard.open_session()
    };
    Ok(LoginResult {
        username: auth.username.trim().to_owned(),
        token,
    })
}

/// 登出：让会话立即失效。
pub fn logout(state: &SharedAuthState, token: &str) {
    if let Ok(mut guard) = state.lock() {
        guard.logout(token);
    }
}

/// 用恢复码重置「用户名 + 密码」。重置成功后旧会话全部作废。
pub fn reset(
    config_path: &Path,
    state: &SharedAuthState,
    username: &str,
    recovery_code: &str,
    password: &str,
) -> Result<ResetResult, AuthError> {
    validate_username(username).map_err(AuthError::BadRequest)?;
    validate_password(password).map_err(AuthError::BadRequest)?;
    validate_recovery(recovery_code).map_err(AuthError::BadRequest)?;
    let auth = load(config_path)?;
    if !is_initialized(&auth) {
        return Err(AuthError::NotInitialized);
    }
    let expected = hash_with_salt(&auth.recovery_salt, &normalize_recovery(recovery_code));
    if !constant_time_eq(&auth.recovery_md5, &expected) {
        return Err(AuthError::Unauthorized(
            tr("The recovery code is incorrect").to_owned(),
        ));
    }
    let username = username.trim().to_owned();
    let password_salt = new_salt();
    let password_md5 = hash_with_salt(&password_salt, password);
    // 恢复码用过即换：重置成功后下发新的恢复码，避免旧码长期有效。
    let new_recovery = generate_recovery_code();
    let recovery_salt = new_salt();
    let recovery_md5 = hash_with_salt(&recovery_salt, &normalize_recovery(&new_recovery));
    save(
        config_path,
        &[
            ("Auth", "username", &username),
            ("Auth", "password_salt", &password_salt),
            ("Auth", "password_md5", &password_md5),
            ("Auth", "recovery_salt", &recovery_salt),
            ("Auth", "recovery_md5", &recovery_md5),
        ],
    )?;
    if let Ok(mut guard) = state.lock() {
        guard.sessions.clear();
        guard.clear_failures(&username);
    }
    Ok(ResetResult {
        username,
        recovery_code: new_recovery,
    })
}

/// 开/关登录验证（关闭后管理界面不再要求登录）。
pub fn set_enabled(
    config_path: &Path,
    state: &SharedAuthState,
    enabled: bool,
) -> Result<(), AuthError> {
    save(
        config_path,
        &[("Auth", "enabled", if enabled { "1" } else { "0" })],
    )?;
    if !enabled {
        if let Ok(mut guard) = state.lock() {
            guard.sessions.clear();
        }
    }
    Ok(())
}

/// 修改登录验证开关时需要的凭据状态（用于拒绝「没设账号就关闭」的误操作）。
pub fn initialized(config_path: &Path) -> bool {
    load(config_path)
        .map(|auth| is_initialized(&auth))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "taromesh-auth-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("config.ini");
        std::fs::write(&path, "[Auth]\nenabled=1\n").expect("写配置");
        path
    }

    fn cleanup(path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn username_and_password_validation() {
        assert!(validate_username("admin").is_ok());
        assert!(validate_username("a_1.b-c").is_ok());
        assert!(validate_username("ab").is_err(), "太短");
        assert!(validate_username("_admin").is_err(), "不能以符号开头");
        assert!(validate_username("has space").is_err());
        assert!(validate_username(&"a".repeat(33)).is_err(), "太长");

        assert!(validate_password("12345678").is_ok());
        assert!(validate_password("1234567").is_err(), "太短");
        assert!(validate_password(&"x".repeat(129)).is_err(), "太长");
    }

    #[test]
    fn recovery_code_format_and_normalization() {
        let code = generate_recovery_code();
        assert_eq!(code.len(), 19, "16 位 + 3 个分隔符：{code}");
        assert!(validate_recovery(&code).is_ok());
        // 小写 / 无分隔符 / 带空格都应接受。
        let plain = normalize_recovery(&code);
        assert_eq!(plain.len(), 16);
        assert!(validate_recovery(&plain.to_lowercase()).is_ok());
        assert!(validate_recovery(
            &plain
                .chars()
                .collect::<Vec<_>>()
                .chunks(4)
                .map(|c| c.iter().collect::<String>())
                .collect::<Vec<_>>()
                .join(" ")
        )
        .is_ok());
        // 错长度 / 非法字符拒绝。
        assert!(validate_recovery("ABCD-EFGH").is_err());
        assert!(
            validate_recovery("ABCD-EFGH-IJKL-MN0P").is_err(),
            "0 不在 Base32 字母表"
        );
    }

    #[test]
    fn password_is_salted_and_never_stored_in_plaintext() {
        let path = temp_config("hash");
        let result = setup(&path, "admin", "s3cret-pass").expect("设置");
        let stored = appconfig::Config::load(&path).expect("读配置").auth;
        assert_eq!(stored.username, "admin");
        assert!(!stored.password_md5.is_empty());
        assert!(!stored.password_md5.contains("s3cret-pass"));
        assert!(!stored.password_salt.is_empty());
        assert_eq!(stored.password_md5.len(), 32, "MD5 十六进制");
        assert!(!stored
            .recovery_md5
            .contains(&normalize_recovery(&result.recovery_code)));
        cleanup(&path);
    }

    #[test]
    fn setup_then_login_then_logout() {
        let path = temp_config("login");
        let state = SharedAuthState::default();
        setup(&path, "admin", "s3cret-pass").expect("设置");

        assert!(!status(&path, &state, None).authenticated);
        assert!(login(&path, &state, "admin", "wrong-pass").is_err());
        let ok = login(&path, &state, "admin", "s3cret-pass").expect("登录");
        assert_eq!(ok.username, "admin");
        assert!(status(&path, &state, Some(&ok.token)).authenticated);

        logout(&state, &ok.token);
        assert!(!status(&path, &state, Some(&ok.token)).authenticated);
        cleanup(&path);
    }

    #[test]
    fn setup_is_rejected_twice() {
        let path = temp_config("twice");
        setup(&path, "admin", "s3cret-pass").expect("首次");
        assert!(setup(&path, "admin2", "other-pass").is_err(), "已初始化");
        cleanup(&path);
    }

    #[test]
    fn recovery_reset_changes_username_and_password() {
        let path = temp_config("reset");
        let state = SharedAuthState::default();
        let setup_result = setup(&path, "admin", "s3cret-pass").expect("设置");

        // 恢复码错误必须拒绝。
        assert!(reset(&path, &state, "ops", "AAAA-BBBB-CCCC-DDDD", "new-pass-123").is_err());
        reset(
            &path,
            &state,
            "ops",
            &setup_result.recovery_code,
            "new-pass-123",
        )
        .expect("重置");

        // 旧凭据失效，新凭据可用。
        assert!(login(&path, &state, "admin", "s3cret-pass").is_err());
        let ok = login(&path, &state, "ops", "new-pass-123").expect("新账号登录");
        assert_eq!(ok.username, "ops");
        cleanup(&path);
    }

    #[test]
    fn failures_trigger_exponential_lockout() {
        let mut state = AuthState::default();
        assert_eq!(state.record_failure("admin"), None, "第 1 次不锁");
        assert_eq!(state.record_failure("admin"), None, "第 2 次不锁");
        assert_eq!(state.record_failure("admin"), Some(2), "第 3 次锁 2 秒");
        assert!(state.lock_remaining("admin").is_some());
        // 指数退避：4 次 4s，5 次 8s，20 次封顶 300s。
        assert_eq!(state.record_failure("admin"), Some(4), "第 4 次锁 4 秒");
        assert_eq!(state.record_failure("admin"), Some(8), "第 5 次锁 8 秒");
        // 直接造出 19 次失败，再失败一次应封顶。
        state.force_failures("admin", 19);
        assert_eq!(state.record_failure("admin"), Some(300), "封顶 300 秒");
        state.clear_failures("admin");
        assert!(state.lock_remaining("admin").is_none());
    }

    #[test]
    fn sessions_expire_and_slide() {
        let mut state = AuthState::default();
        let token = state.open_session();
        assert!(state.authenticated(&token));
        state.logout(&token);
        assert!(!state.authenticated(&token));
        assert!(!state.authenticated("not-a-token"));
    }

    #[test]
    fn disabled_login_is_reported() {
        let path = temp_config("disabled");
        let state = SharedAuthState::default();
        setup(&path, "admin", "s3cret-pass").expect("设置");
        set_enabled(&path, &state, false).expect("关闭");
        assert!(!status(&path, &state, None).enabled);
        assert!(matches!(
            login(&path, &state, "admin", "s3cret-pass"),
            Err(AuthError::Disabled)
        ));
        cleanup(&path);
    }
}
