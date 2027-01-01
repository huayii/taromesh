//! 统一自动更新：地址解析、版本比较、SHA-256 校验、制品下载与暂存。

use std::cmp::Ordering;
use std::path::Path;

/// 清单支持的平台标识。
pub const PLATFORMS: &[&str] = &["windows", "linux", "macos", "android", "ios", "openwrt"];

/// 更新可用性信息（移动端 FFI 入口返回给宿主）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct UpdateInfo {
    /// 解析出的 Web Server 基地址；`None` = 更新禁用。
    pub update_base_url: Option<String>,
    pub disabled_reason: Option<&'static str>,
}

/// 从配置文件解析更新信息（移动端 FFI 入口）。
pub fn resolve_update_info(config_path: Option<&Path>) -> UpdateInfo {
    let config = match config_path {
        Some(path) if path.is_file() => appconfig::Config::load(path).unwrap_or_default(),
        _ => appconfig::Config::default(),
    };
    let env = std::env::var("TAROMESH_AUTO_UPDATE").ok();
    let update_base_url = crate::config::resolve_update_base_url(
        env.as_deref(),
        config.service.auto_update_url.trim(),
    );
    let disabled_reason = if update_base_url.is_some() {
        None
    } else {
        Some("not_configured")
    };
    UpdateInfo {
        update_base_url,
        disabled_reason,
    }
}

/// 版本字符串比较（`major.minor.patch[-pre][+build]`）。
pub fn version_compare(a: &str, b: &str) -> Ordering {
    common::version_compare(a, b)
}

/// 计算文件的 SHA-256（小写十六进制），流式计算避免整体读入内存。
pub fn verify_sha256_file(path: &Path, expected_hex: &str) -> std::io::Result<bool> {
    use std::io::Read;
    let expected = expected_hex.trim().to_ascii_lowercase();
    let mut file = std::fs::File::open(path)?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    let digest = ctx.finish();
    Ok(hex(&digest.as_ref()) == expected)
}

/// 把字节串转小写十六进制。
fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// 更新清单（`GET /api/v1/update/check` 的响应）。
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct UpdateManifest {
    #[serde(default)]
    pub update_available: bool,
    #[serde(default)]
    pub latest_version: Option<String>,
    #[serde(default)]
    pub min_version: Option<String>,
    #[serde(default)]
    pub version_code: i64,
    #[serde(default)]
    pub url_type: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub install_kind: Option<String>,
    #[serde(default)]
    pub variant: Option<String>,
    #[serde(default)]
    pub upgrade_mode: Option<String>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

impl UpdateManifest {
    /// 当前版本是否需要强制更新（`current < min_version`）。
    pub fn is_mandatory(&self, current_version: &str) -> bool {
        match self.min_version.as_deref().filter(|v| !v.trim().is_empty()) {
            Some(min) => version_compare(current_version, min) == Ordering::Less,
            None => false,
        }
    }
}

/// `download` 写入 stage 的升级元数据；`apply` 据此选择替换目录 / 安装器执行。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct StageMeta {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub install_kind: Option<String>,
    #[serde(default)]
    pub variant: Option<String>,
    #[serde(default)]
    pub upgrade_mode: Option<String>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
}

pub const STAGE_META_FILE: &str = ".taromesh-update.json";

/// 清单没有 `upgrade_mode` 时（旧服务端）推断桌面升级方式。
pub fn manifest_upgrade_mode(manifest: &UpdateManifest) -> &str {
    if let Some(mode) = manifest
        .upgrade_mode
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return mode;
    }
    match manifest.variant.as_deref().unwrap_or("") {
        "nsis" | "run" => "run-installer",
        "ipk-plain" | "ipk-compressed" => "opkg",
        "apk" => "apk",
        "link" => "store-link",
        "app" => "replace-app",
        "zip" => "replace-dir",
        _ if cfg!(target_os = "macos") => "replace-app",
        _ => "replace-dir",
    }
}

/// 把清单里的下载地址解析成绝对 URL。
pub fn resolve_download_url(base: &str, manifest: &UpdateManifest) -> Option<String> {
    let url = manifest.url.as_deref()?.trim();
    if url.is_empty() {
        return None;
    }
    let is_external = matches!(manifest.url_type.as_deref(), Some("external"));
    if is_external || url.starts_with("http://") || url.starts_with("https://") {
        return Some(url.to_owned());
    }
    let base = base.trim_end_matches('/');
    let path = if url.starts_with('/') {
        url.to_owned()
    } else {
        format!("/{url}")
    };
    Some(format!("{base}{path}"))
}

// ── 桌面端网络 + 制品暂存（仅 `update` feature，非移动端）───────────────
#[cfg(all(feature = "update", not(any(target_os = "android", target_os = "ios"))))]
pub use desktop::{check_update, check_update_response, download_and_stage};

#[cfg(all(feature = "update", not(any(target_os = "android", target_os = "ios"))))]
mod desktop {
    use super::{
        manifest_upgrade_mode, resolve_download_url, StageMeta, UpdateManifest, STAGE_META_FILE,
    };
    use anyhow::{bail, Context, Result};
    use std::path::Path;
    use std::time::Duration;

    fn write_stage_meta(stage_dir: &Path, meta: &StageMeta) -> Result<()> {
        let path = stage_dir.join(STAGE_META_FILE);
        let text = serde_json::to_vec_pretty(meta).context("序列化更新元数据失败")?;
        std::fs::write(&path, text)
            .with_context(|| format!("写入更新元数据 {} 失败", path.display()))
    }

    /// 当前平台标识。
    pub fn current_platform() -> &'static str {
        #[cfg(target_os = "windows")]
        {
            "windows"
        }
        #[cfg(target_os = "macos")]
        {
            "macos"
        }
        #[cfg(target_os = "linux")]
        {
            "linux"
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            "unknown"
        }
    }

    /// 当前架构标识（与清单 `arch` 对应）。
    pub fn current_arch() -> &'static str {
        match std::env::consts::ARCH {
            "x86_64" => "x86_64",
            "aarch64" => "aarch64",
            "x86" => "x86",
            "arm" => "arm",
            other => other,
        }
    }

    /// 更新器使用的 CA 路径：
    fn update_ca_path() -> Option<std::path::PathBuf> {
        if let Ok(value) = std::env::var("TAROMESH_UPDATE_CA_FILE") {
            let value = value.trim();
            if !value.is_empty() {
                return Some(std::path::PathBuf::from(value));
            }
        }
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(std::path::Path::to_path_buf))?;
        for candidate in [
            exe_dir.join("certs").join("dev-ca.crt"),
            exe_dir.join("..").join("certs").join("dev-ca.crt"),
        ] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    fn http_client() -> Result<reqwest::Client> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .user_agent(concat!("taromesh-updater/", env!("CARGO_PKG_VERSION")));
        // 私有化部署常用自签证书：允许用 TAROMESH_UPDATE_CA_FILE 追加 PEM 根证书。
        // 必须保留默认公共根证书，否则官方 Vercel 入口的自动更新会被私有 CA 挤掉。
        if let Some(ca) = update_ca_path() {
            let pem = std::fs::read(&ca)
                .with_context(|| format!("读取更新 CA 失败: {}", ca.display()))?;
            let cert = reqwest::Certificate::from_pem(&pem).context("解析更新 CA 失败")?;
            builder = builder.add_root_certificate(cert);
        }
        builder.build().context("创建更新 HTTP 客户端失败")
    }

    /// 查询更新。`base` 为 Web Server 基地址；`current` 为当前版本。
    pub async fn check_update_response(
        base: &str,
        channel: &str,
        current_version: &str,
        runtime: &str,
        install_kind: &str,
        variant: &str,
    ) -> Result<UpdateManifest> {
        let url = format!(
            "{}/api/v1/update/check?platform={}&arch={}&channel={}&current_version={}&runtime={}&install_kind={}&variant={}",
            base.trim_end_matches('/'),
            current_platform(),
            current_arch(),
            urlencode(channel),
            urlencode(current_version),
            urlencode(runtime),
            urlencode(install_kind),
            urlencode(variant),
        );
        let client = http_client()?;
        let resp = client.get(&url).send().await.context("更新检查请求失败")?;
        if !resp.status().is_success() {
            bail!("更新检查返回 HTTP {}", resp.status());
        }
        resp.json().await.context("解析更新清单失败")
    }

    /// 检查更新；没有可用更新（含“无兼容制品”）时返回 `None`。
    /// 需要透传服务端的 `message` 时使用 [`check_update_response`]。
    pub async fn check_update(
        base: &str,
        channel: &str,
        current_version: &str,
        runtime: &str,
        install_kind: &str,
        variant: &str,
    ) -> Result<Option<UpdateManifest>> {
        let manifest = check_update_response(
            base,
            channel,
            current_version,
            runtime,
            install_kind,
            variant,
        )
        .await?;
        Ok(manifest.update_available.then_some(manifest))
    }

    /// 下载制品到 `stage_dir` 并校验 SHA-256。
    ///
    /// - `replace-dir` / `replace-app`：解压 zip 到 stage；
    /// - `run-installer`：保留原始安装器文件在 stage（不解压）；
    /// - 其它模式（apk/opkg/store-link）不应由桌面更新器处理。
    ///
    /// 同时在 stage 写入 `.taromesh-update.json`，供独立进程的 `apply` 选择应用方式。
    pub async fn download_and_stage(
        base: &str,
        manifest: &UpdateManifest,
        stage_dir: &Path,
    ) -> Result<u64> {
        let url = resolve_download_url(base, manifest).context("清单缺少下载地址")?;
        let expected = manifest
            .sha256
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("清单缺少 sha256")?
            .to_ascii_lowercase();
        let mode = manifest_upgrade_mode(manifest).to_owned();

        std::fs::create_dir_all(stage_dir).context("创建暂存目录失败")?;
        let (tmp, installer_name) = if mode == "run-installer" {
            let name = manifest
                .file_name
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .and_then(|value| Path::new(value).file_name())
                .map(|value| value.to_string_lossy().into_owned())
                .or_else(|| {
                    url.split('?')
                        .next()
                        .and_then(|value| value.rsplit('/').next())
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "taromesh-installer".to_owned());
            (stage_dir.join(&name), Some(name))
        } else {
            (stage_dir.join(".artifact.download"), None)
        };
        let result = download_to_file(&url, &tmp).await;
        if let Err(err) = result {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }

        if !super::verify_sha256_file(&tmp, &expected)? {
            let _ = std::fs::remove_file(&tmp);
            bail!("SHA-256 校验失败：下载内容与清单不一致");
        }

        let size = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        match mode.as_str() {
            "replace-dir" | "replace-app" => {
                extract_zip(&tmp, stage_dir)?;
                let _ = std::fs::remove_file(&tmp);
            }
            "run-installer" => {
                // 保留原始安装器；apply 会按平台静默执行。
            }
            other => {
                let _ = std::fs::remove_file(&tmp);
                bail!("桌面更新器不支持升级方式: {other}");
            }
        }
        let meta = StageMeta {
            version: manifest.latest_version.clone(),
            install_kind: manifest.install_kind.clone(),
            variant: manifest.variant.clone(),
            upgrade_mode: Some(mode),
            file_name: installer_name,
            sha256: Some(expected),
        };
        write_stage_meta(stage_dir, &meta)?;
        Ok(size)
    }

    async fn download_to_file(url: &str, dest: &Path) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        let client = http_client()?;
        let mut resp = client.get(url).send().await.context("下载更新失败")?;
        if !resp.status().is_success() {
            bail!("下载返回 HTTP {}", resp.status());
        }
        let mut file = tokio::fs::File::create(dest)
            .await
            .context("创建临时文件失败")?;
        while let Some(chunk) = resp.chunk().await.context("读取下载流失败")? {
            file.write_all(&chunk).await.context("写入临时文件失败")?;
        }
        file.flush().await.ok();
        Ok(())
    }

    /// 解压 zip 到 `dest`，拒绝绝对路径与 `..` 穿越。
    fn extract_zip(zip_path: &Path, dest: &Path) -> Result<()> {
        let file = std::fs::File::open(zip_path).context("打开 zip 失败")?;
        let mut archive = zip::ZipArchive::new(file).context("解析 zip 失败")?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).context("读取 zip 条目失败")?;
            let Some(rel) = entry.enclosed_name() else {
                bail!("zip 含非法路径，已中止");
            };
            let out = dest.join(rel);
            if entry.is_dir() {
                std::fs::create_dir_all(&out).ok();
                continue;
            }
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent).ok();
            }
            let mut writer = std::fs::File::create(&out)
                .with_context(|| format!("写入 {} 失败", out.display()))?;
            std::io::copy(&mut entry, &mut writer)
                .with_context(|| format!("解压 {} 失败", out.display()))?;
            // Linux/macOS 的绿色包靠文件权限位判断可执行；`File::create`
            #[cfg(unix)]
            if let Some(mode) = entry.unix_mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode));
            }
        }
        Ok(())
    }

    /// 最小 URL 查询参数编码（仅转义非保留字符之外的部分）。
    fn urlencode(value: &str) -> String {
        let mut out = String::with_capacity(value.len());
        for b in value.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(b as char)
                }
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{resolve_download_url, version_compare, UpdateManifest};
    use std::cmp::Ordering;

    #[test]
    fn version_compare_numeric_not_lexical() {
        assert_eq!(version_compare("0.2.0", "0.10.0"), Ordering::Less);
        assert_eq!(version_compare("1.2.0", "1.1.9"), Ordering::Greater);
        assert_eq!(version_compare("1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(version_compare("1.0.0", "1.0.0-rc1"), Ordering::Greater);
        assert_eq!(version_compare("1.0.0+build5", "1.0.0"), Ordering::Equal);
    }

    #[test]
    fn resolves_download_url() {
        let local = UpdateManifest {
            url_type: Some("local".into()),
            url: Some("/api/v1/update/download/windows/x86_64/0.2.0".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_download_url("https://h:7080", &local).as_deref(),
            Some("https://h:7080/api/v1/update/download/windows/x86_64/0.2.0")
        );
        let external = UpdateManifest {
            url_type: Some("external".into()),
            url: Some("https://cdn.example/taromesh.zip".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_download_url("https://h:7080", &external).as_deref(),
            Some("https://cdn.example/taromesh.zip")
        );
        let missing = UpdateManifest::default();
        assert_eq!(resolve_download_url("https://h:7080", &missing), None);
    }

    #[test]
    fn manifest_parses_install_profile_and_no_compatible_message() {
        let manifest: UpdateManifest = serde_json::from_str(
            r#"{"update_available":false,"message":"No compatible package","runtime":"openwrt-19.07","install_kind":"opkg","variant":"ipk-compressed","upgrade_mode":"opkg"}"#,
        )
        .unwrap();
        assert!(!manifest.update_available);
        assert_eq!(manifest.message.as_deref(), Some("No compatible package"));
        assert_eq!(manifest.runtime.as_deref(), Some("openwrt-19.07"));
        assert_eq!(manifest.install_kind.as_deref(), Some("opkg"));
        assert_eq!(manifest.variant.as_deref(), Some("ipk-compressed"));
        assert_eq!(manifest.upgrade_mode.as_deref(), Some("opkg"));
    }

    #[test]
    fn sha256_verify_matches() {
        let dir = std::env::temp_dir().join(format!("taromesh-update-sha-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        let file = dir.join("blob");
        std::fs::write(&file, b"abc").ok();
        // "abc" 的 SHA-256。
        let expect = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(super::verify_sha256_file(&file, expect).unwrap());
        assert!(!super::verify_sha256_file(&file, &"0".repeat(64)).unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(all(feature = "update", not(any(target_os = "android", target_os = "ios"))))]
    #[test]
    fn upgrade_mode_uses_server_value_and_infers_for_legacy_servers() {
        let explicit = UpdateManifest {
            upgrade_mode: Some("run-installer".into()),
            ..Default::default()
        };
        assert_eq!(super::manifest_upgrade_mode(&explicit), "run-installer");

        let legacy = UpdateManifest::default();
        #[cfg(target_os = "macos")]
        assert_eq!(super::manifest_upgrade_mode(&legacy), "replace-app");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(super::manifest_upgrade_mode(&legacy), "replace-dir");

        // 空字符串等同于未设置。
        let blank = UpdateManifest {
            upgrade_mode: Some(" ".into()),
            ..Default::default()
        };
        #[cfg(not(target_os = "macos"))]
        assert_eq!(super::manifest_upgrade_mode(&blank), "replace-dir");
    }
}
