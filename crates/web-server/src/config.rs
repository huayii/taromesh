//! `config.ini` 加载（Web Server）。

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use appconfig::ini::{parse, Sections};
use tracing::{debug, info};

const CONFIG_FILE_NAME: &str = "config.ini";

/// `[WebServer]` 键 -> 现有环境变量。配置文件优先。
const WEB_KEYS: &[(&str, &str)] = &[
    ("database", "TAROMESH_WEB_DB"),
    ("port", "WEB_SERVER_PORT"),
    ("loglevel", "TAROMESH_LOG"),
    ("admin_password", "WEB_ADMIN_PASSWORD"),
    ("jwt_secret", "WEB_JWT_SECRET"),
    ("system_server_token", "TAROMESH_SYSTEM_SERVER_TOKEN"),
    ("system_server_password", "TAROMESH_SYSTEM_SERVER_PASSWORD"),
    ("internal_token", "TAROMESH_INTERNAL_TOKEN"),
    ("signal_nodes", "TAROMESH_SIGNAL_NODES"),
    ("signal_ca_file", "SIGNAL_CA_FILE"),
    ("tls_cert_file", "WEB_TLS_CERT_FILE"),
    ("tls_key_file", "WEB_TLS_KEY_FILE"),
    ("stun_servers", "TAROMESH_STUN_SERVERS"),
    ("support_email", "TAROMESH_SUPPORT_EMAIL"),
    ("support_phone", "TAROMESH_SUPPORT_PHONE"),
    // 品牌信息（商业化定制）：About 页面与应用图标/名称动态加载。
    ("branding_name", "TAROMESH_BRANDING_NAME"),
    ("branding_email", "TAROMESH_BRANDING_EMAIL"),
    ("branding_phone", "TAROMESH_BRANDING_PHONE"),
    ("branding_text", "TAROMESH_BRANDING_TEXT"),
    ("branding_logo_file", "TAROMESH_BRANDING_LOGO_FILE"),
];

/// `[Update]` 键 -> 环境变量。自动更新制品的存放与服务配置。
const UPDATE_KEYS: &[(&str, &str)] = &[
    ("artifact_dir", "TAROMESH_UPDATE_ARTIFACT_DIR"),
    ("external_base_url", "TAROMESH_UPDATE_EXTERNAL_BASE_URL"),
    ("channel", "TAROMESH_UPDATE_CHANNEL"),
    // 预留：清单/制品签名公钥（Ed25519）。当前仅透传，供后续校验扩展。
    ("signing_public_key", "TAROMESH_UPDATE_SIGNING_PUBLIC_KEY"),
];

/// `[Smtp]` 键 -> 现有邮件环境变量。
const SMTP_KEYS: &[(&str, &str)] = &[
    ("host", "TAROMESH_SMTP_HOST"),
    ("port", "TAROMESH_SMTP_PORT"),
    ("from", "TAROMESH_SMTP_FROM"),
    ("user", "TAROMESH_SMTP_USER"),
    ("password", "TAROMESH_SMTP_PASSWORD"),
    ("domain", "TAROMESH_SMTP_DOMAIN"),
    ("timeout_ms", "TAROMESH_SMTP_TIMEOUT_MS"),
    ("dry_run", "TAROMESH_SMTP_DRY_RUN"),
];

pub fn load_and_apply() -> Result<()> {
    let explicit = explicit_config_path(env::args().skip(1));
    let path = explicit.clone().unwrap_or_else(|| default_config_path());
    load_from_path(&path, explicit.is_some())
}

/// 从指定路径加载并应用。
fn load_from_path(path: &Path, explicit: bool) -> Result<()> {
    if !path.is_file() {
        if explicit {
            return Err(anyhow::anyhow!("指定的配置文件不存在: {}", path.display()));
        }
        debug!(config = %path.display(), "未找到 config.ini，继续使用环境变量/默认值");
        return Ok(());
    }
    let text = fs::read_to_string(path)
        .with_context(|| format!("读取配置文件失败: {}", path.display()))?;
    let sections = parse(&text).with_context(|| format!("解析配置文件失败: {}", path.display()))?;
    let applied = apply_sections(&sections);
    info!(
        config = %path.display(),
        applied,
        "已加载 Web Server 配置文件（配置文件优先于环境变量）"
    );
    Ok(())
}

fn default_config_path() -> PathBuf {
    env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
        .join(CONFIG_FILE_NAME)
}

/// 从启动参数中提取 `--config <path>` 或 `--config=<path>`。
fn explicit_config_path<I>(args: I) -> Option<PathBuf>
where
    I: IntoIterator<Item = String>,
{
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--config" {
            return args.next().map(PathBuf::from);
        }
        if let Some(value) = arg.strip_prefix("--config=") {
            if !value.trim().is_empty() {
                return Some(PathBuf::from(value));
            }
        }
    }
    None
}

fn section<'a>(
    sections: &'a Sections,
    names: &[&str],
) -> Option<&'a std::collections::BTreeMap<String, String>> {
    names.iter().find_map(|name| sections.get(*name))
}

/// 把配置文件里**出现且非空**的键映射成环境变量名。
fn mapped_values(sections: &Sections) -> Vec<(&'static str, String)> {
    let mut values = Vec::new();
    if let Some(web) = section(sections, &["WebServer", "web-server", "web_server"]) {
        for (key, env_name) in WEB_KEYS {
            if let Some(value) = web.get(*key) {
                let value = value.trim();
                if !value.is_empty() {
                    values.push((*env_name, value.to_owned()));
                }
            }
        }
    }
    if let Some(smtp) = section(sections, &["Smtp", "SMTP", "smtp"]) {
        for (key, env_name) in SMTP_KEYS {
            if let Some(value) = smtp.get(*key) {
                let value = value.trim();
                if !value.is_empty() {
                    values.push((*env_name, value.to_owned()));
                }
            }
        }
    }
    if let Some(update) = section(sections, &["Update", "UPDATE", "update"]) {
        for (key, env_name) in UPDATE_KEYS {
            if let Some(value) = update.get(*key) {
                let value = value.trim();
                if !value.is_empty() {
                    values.push((*env_name, value.to_owned()));
                }
            }
        }
    }
    values
}

fn apply_sections(sections: &Sections) -> usize {
    let values = mapped_values(sections);
    for (env_name, value) in &values {
        // 配置文件明确出现的键覆盖环境变量；未出现的键不动。
        env::set_var(env_name, value);
    }
    values.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_explicit_config_argument() {
        let path = explicit_config_path(
            ["--config", "deploy/web.ini"]
                .into_iter()
                .map(str::to_owned),
        );
        assert_eq!(path, Some(PathBuf::from("deploy/web.ini")));
        let path = explicit_config_path(["--config=deploy/web.ini"].into_iter().map(str::to_owned));
        assert_eq!(path, Some(PathBuf::from("deploy/web.ini")));
        assert_eq!(explicit_config_path(std::iter::empty()), None);
    }

    #[test]
    fn maps_web_and_smtp_keys() {
        let text = r#"
[WebServer]
database=./data/web.db
port=18080
loglevel=debug
admin_password=secret
internal_token=web-signal-secret
signal_nodes=sig-1=https://127.0.0.1:8081
[Smtp]
host=smtp.example.com
port=587
from=noreply@example.com
dry_run=1
"#;
        let sections = parse(text).expect("解析");
        let values = mapped_values(&sections);
        let find = |name: &str| {
            values
                .iter()
                .find(|(env_name, _)| *env_name == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(find("TAROMESH_WEB_DB"), Some("./data/web.db"));
        assert_eq!(find("WEB_SERVER_PORT"), Some("18080"));
        assert_eq!(find("TAROMESH_LOG"), Some("debug"));
        assert_eq!(
            find("TAROMESH_SIGNAL_NODES"),
            Some("sig-1=https://127.0.0.1:8081")
        );
        assert_eq!(find("TAROMESH_SMTP_HOST"), Some("smtp.example.com"));
        assert_eq!(find("TAROMESH_INTERNAL_TOKEN"), Some("web-signal-secret"));
        assert_eq!(find("TAROMESH_SMTP_DRY_RUN"), Some("1"));
    }

    /// `[Update]` 段映射到更新相关环境变量。
    #[test]
    fn maps_update_keys() {
        let text = r#"
[Update]
artifact_dir=/srv/taromesh/updates
external_base_url=https://cdn.example/taromesh
channel=beta
signing_public_key=abcdef
"#;
        let sections = parse(text).expect("解析");
        let values = mapped_values(&sections);
        let find = |name: &str| {
            values
                .iter()
                .find(|(env_name, _)| *env_name == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(
            find("TAROMESH_UPDATE_ARTIFACT_DIR"),
            Some("/srv/taromesh/updates")
        );
        assert_eq!(
            find("TAROMESH_UPDATE_EXTERNAL_BASE_URL"),
            Some("https://cdn.example/taromesh")
        );
        assert_eq!(find("TAROMESH_UPDATE_CHANNEL"), Some("beta"));
        assert_eq!(find("TAROMESH_UPDATE_SIGNING_PUBLIC_KEY"), Some("abcdef"));
    }

    /// 空值 == 没配置：不能覆盖外部环境变量（`internal_token=` 会把共享密钥
    #[test]
    fn blank_values_are_treated_as_unset() {
        let text = "[WebServer]
port=
loglevel=info
internal_token=
";
        let sections = parse(text).expect("解析");
        let values = mapped_values(&sections);
        assert!(
            values.iter().all(|(name, _)| *name != "WEB_SERVER_PORT"),
            "空 port 必须视为未配置"
        );
        assert!(
            values
                .iter()
                .all(|(name, _)| *name != "TAROMESH_INTERNAL_TOKEN"),
            "空密钥必须视为未配置"
        );
        assert!(values
            .iter()
            .any(|(name, value)| *name == "TAROMESH_LOG" && value == "info"));
    }

    /// `--config` 指向不存在的文件必须失败；默认路径缺失则静默忽略。
    #[test]
    fn explicit_missing_config_is_an_error_but_default_is_not() {
        let missing = std::env::temp_dir().join("taromesh-web-config-does-not-exist.ini");
        assert!(
            load_from_path(&missing, true).is_err(),
            "--config 指向不存在的文件必须报错"
        );
        assert!(
            load_from_path(&missing, false).is_ok(),
            "默认路径缺失应静默忽略"
        );
    }
}
