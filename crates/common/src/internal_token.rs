//! Web Server ↔ Signal 内部 API 的共享密钥。

use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use subtle::ConstantTimeEq;

/// 显式配置共享密钥的环境变量名。
pub const TOKEN_ENV: &str = "TAROMESH_INTERNAL_TOKEN";

/// 覆盖密钥文件路径的环境变量名。
pub const TOKEN_FILE_ENV: &str = "TAROMESH_INTERNAL_TOKEN_FILE";

/// 默认密钥文件名（与可执行文件同目录）。
pub const TOKEN_FILE_NAME: &str = "taromesh-internal.token";

/// 内部 API 的请求头名（小写，供 HeaderName::from_static 使用）。
pub const TOKEN_HEADER: &str = "x-internal-token";

/// 密钥来源，调用方用它决定启动日志的措辞。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenSource {
    /// 来自 TAROMESH_INTERNAL_TOKEN（跨机部署的推荐方式）。
    Env,
    /// 来自已存在的密钥文件。
    File,
    /// 密钥文件不存在，本次启动生成并落盘。
    GeneratedFile,
}

/// 解析结果：密钥值本身 + 来源（日志用）。
#[derive(Debug, Clone)]
pub struct InternalToken {
    value: String,
    source: TokenSource,
    path: Option<PathBuf>,
}

impl InternalToken {
    /// 密钥值（已去两侧空白，保证非空）。
    pub fn value(&self) -> &str {
        &self.value
    }

    /// 密钥来源。
    pub fn source(&self) -> TokenSource {
        self.source
    }

    /// 密钥文件路径；来自环境变量时为 None。
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// 构造一个只存在于内存中的密钥（测试用）。
    pub fn for_test(value: &str) -> Self {
        Self {
            value: value.to_owned(),
            source: TokenSource::Env,
            path: None,
        }
    }
}

/// 默认密钥文件路径：<exe_dir>/taromesh-internal.token。
pub fn default_token_path() -> PathBuf {
    env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
        .join(TOKEN_FILE_NAME)
}

/// 解析内部 API 共享密钥（见模块文档的优先级）。
pub fn resolve() -> io::Result<InternalToken> {
    let explicit = env::var(TOKEN_ENV)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let path = env::var(TOKEN_FILE_ENV)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_token_path);
    resolve_from(explicit.as_deref(), &path)
}

/// resolve 的可测试内核：显式值优先，否则读/建 path 指向的文件。
pub fn resolve_from(explicit: Option<&str>, path: &Path) -> io::Result<InternalToken> {
    if let Some(value) = explicit.map(str::trim).filter(|value| !value.is_empty()) {
        return Ok(InternalToken {
            value: value.to_owned(),
            source: TokenSource::Env,
            path: None,
        });
    }
    if let Some(value) = read_token_file(path)? {
        return Ok(InternalToken {
            value,
            source: TokenSource::File,
            path: Some(path.to_path_buf()),
        });
    }
    let value = create_token_file(path)?;
    Ok(InternalToken {
        value,
        source: TokenSource::GeneratedFile,
        path: Some(path.to_path_buf()),
    })
}

/// 常量时间比较：expected 为空一律拒绝（没配置就是 fail-closed）。
pub fn matches(expected: &str, provided: &str) -> bool {
    if expected.is_empty() {
        return false;
    }
    let expected = expected.as_bytes();
    let provided = provided.as_bytes();
    if expected.len() != provided.len() {
        return false;
    }
    expected.ct_eq(provided).into()
}

/// 生成一个 64 位十六进制随机串（两个 UUID v4，约 244 bit 熵）。
fn random_token() -> String {
    let mut token = uuid::Uuid::new_v4().simple().to_string();
    token.push_str(&uuid::Uuid::new_v4().simple().to_string());
    token
}

/// 读取已存在的密钥文件；不存在返回 Ok(None)，空文件/读失败返回错误。
fn read_token_file(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let text = text.trim();
            if text.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "内部 API 密钥文件 {} 是空的（可能上次写入未完成）：请删除该文件或设置 {TOKEN_ENV}",
                        path.display()
                    ),
                ));
            }
            Ok(Some(text.to_owned()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// 原子创建密钥文件并写入随机值；并发创建时读回已有文件。
fn create_token_file(path: &Path) -> io::Result<String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let token = random_token();
    match open_exclusive(path) {
        Ok(mut file) => {
            file.write_all(token.as_bytes())?;
            file.sync_all()?;
            Ok(token)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            // 竞争失败：读回赢家写的值。空文件最多等 1 秒（20 × 50ms）。
            for _ in 0..20 {
                if let Ok(text) = fs::read_to_string(path) {
                    let text = text.trim();
                    if !text.is_empty() {
                        return Ok(text.to_owned());
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "内部 API 密钥文件 {} 在 1 秒内仍未写入内容：请删除该文件或设置 {TOKEN_ENV}",
                    path.display()
                ),
            ))
        }
        Err(error) => Err(error),
    }
}

/// 独占创建（Unix 上顺带把权限收成 0600：密钥不该让同机其他用户读到）。
fn open_exclusive(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个用例一个独立临时目录（不依赖 tempfile 之类的额外依赖）。
    fn temp_dir(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "taromesh-internal-token-test-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    #[test]
    fn explicit_token_wins_and_reads_no_file() {
        let dir = temp_dir("explicit");
        let path = dir.join(TOKEN_FILE_NAME);
        let token = resolve_from(Some("  configured-token  "), &path).expect("解析");
        assert_eq!(token.value(), "configured-token", "两侧空白应被裁掉");
        assert_eq!(token.source(), TokenSource::Env);
        assert!(token.path().is_none());
        assert!(!path.exists(), "显式配置时不应创建密钥文件");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn blank_explicit_token_falls_back_to_file() {
        let dir = temp_dir("blank");
        let path = dir.join(TOKEN_FILE_NAME);
        let token = resolve_from(Some("   "), &path).expect("解析");
        assert_eq!(token.source(), TokenSource::GeneratedFile, "空白值等于没配");
        assert_eq!(token.value().len(), 64, "随机值应为 64 位十六进制");
        assert!(token.value().chars().all(|c| c.is_ascii_hexdigit()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generated_file_is_reused_across_resolves() {
        let dir = temp_dir("reuse");
        let path = dir.join(TOKEN_FILE_NAME);
        let first = resolve_from(None, &path).expect("首次解析");
        assert_eq!(first.source(), TokenSource::GeneratedFile);
        assert_eq!(
            fs::read_to_string(&path).expect("密钥文件应已落盘").trim(),
            first.value()
        );
        let second = resolve_from(None, &path).expect("再次解析");
        assert_eq!(second.source(), TokenSource::File);
        assert_eq!(second.value(), first.value(), "重启后必须复用同一把密钥");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_file_is_read_not_regenerated() {
        let dir = temp_dir("existing");
        let path = dir.join(TOKEN_FILE_NAME);
        fs::write(&path, "  already-there  ").expect("预置文件");
        let token = resolve_from(None, &path).expect("解析");
        assert_eq!(token.value(), "already-there");
        assert_eq!(token.source(), TokenSource::File);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_existing_file_is_a_loud_error() {
        let dir = temp_dir("empty");
        let path = dir.join(TOKEN_FILE_NAME);
        fs::write(&path, "   ").expect("预置空文件");
        let error = resolve_from(None, &path).expect_err("空密钥文件必须报错，不能静默放行");
        assert!(
            error.to_string().contains("空"),
            "错误信息要告诉运维怎么修: {error}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn matches_is_constant_time_and_rejects_empty_expected() {
        assert!(matches("abc", "abc"));
        assert!(!matches("abc", "abd"));
        assert!(!matches("abc", "ab"));
        assert!(!matches("abc", ""));
        assert!(!matches("", ""), "没配置时必须一律拒绝");
        assert!(!matches("", "anything"));
    }
}
