//! TLS 基础设施：三端（Signal / Client / Web-Server）共用的证书加载与

use std::{
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, anyhow};
use rustls::{ClientConfig, RootCertStore, ServerConfig};

/// 读取 PEM 编码的 CA 证书原文。
pub fn ca_pem(path: &Path) -> Result<Vec<u8>> {
    let bytes =
        std::fs::read(path).with_context(|| format!("读取 CA 证书失败: {}", path.display()))?;
    if bytes.is_empty() {
        return Err(anyhow!("CA 证书为空文件: {}", path.display()));
    }
    Ok(bytes)
}

/// 从 PEM 中解析出根证书集合（不做任何主机名校验，只是信任锚）。
pub fn root_store_from_ca(path: &Path) -> Result<RootCertStore> {
    let pem = ca_pem(path)?;
    let mut reader = BufReader::new(&pem[..]);
    let mut roots = RootCertStore::empty();
    for cert in rustls_pemfile::certs(&mut reader) {
        roots.add(cert.context("解析 CA 证书失败")?)?;
    }
    if roots.is_empty() {
        return Err(anyhow!("CA 证书里没有可用证书: {}", path.display()));
    }
    Ok(roots)
}

/// 构造服务端 TLS 配置（证书 + 私钥）。
pub fn server_config(cert: &Path, key: &Path) -> Result<Arc<ServerConfig>> {
    let cert_file =
        File::open(cert).with_context(|| format!("读取服务端证书失败: {}", cert.display()))?;
    let certs =
        rustls_pemfile::certs(&mut BufReader::new(cert_file)).collect::<Result<Vec<_>, _>>()?;
    if certs.is_empty() {
        return Err(anyhow!("服务端证书为空: {}", cert.display()));
    }
    let key_file =
        File::open(key).with_context(|| format!("读取服务端私钥失败: {}", key.display()))?;
    let private_key = rustls_pemfile::private_key(&mut BufReader::new(key_file))
        .context("解析服务端私钥失败")?
        .ok_or_else(|| anyhow!("私钥文件里没有可用私钥: {}", key.display()))?;
    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, private_key)
        .context("组装服务端 TLS 配置失败")?;
    Ok(Arc::new(config))
}

/// 构造客户端 TLS 配置。
pub fn client_config(ca: Option<&Path>) -> Result<Arc<ClientConfig>> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(ca) = ca {
        let extra = root_store_from_ca(ca)?;
        roots.extend(extra.roots);
    }
    Ok(Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ))
}

/// 按"证书 + 私钥"成对出现判定 TLS 是否启用（从环境变量取值）。
pub fn tls_paths(cert_env: &str, key_env: &str) -> Result<Option<(PathBuf, PathBuf)>> {
    tls_paths_from(
        std::env::var(cert_env).ok(),
        std::env::var(key_env).ok(),
        &format!("{cert_env}/{key_env}"),
    )
}

/// 按"证书 + 私钥"成对出现判定 TLS 是否启用。
pub fn tls_paths_from(
    cert: Option<String>,
    key: Option<String>,
    label: &str,
) -> Result<Option<(PathBuf, PathBuf)>> {
    match (cert, key) {
        (None, None) => Ok(None),
        (Some(cert), Some(key)) => {
            let cert = PathBuf::from(cert);
            let key = PathBuf::from(key);
            for (what, path) in [("证书", &cert), ("私钥", &key)] {
                if !path.is_file() {
                    return Err(anyhow!("{label} 指向的{what}不存在: {}", path.display()));
                }
            }
            Ok(Some((cert, key)))
        }
        (Some(_), None) => Err(anyhow!("{label} 只配了证书、私钥缺失，拒绝以明文降级")),
        (None, Some(_)) => Err(anyhow!("{label} 只配了私钥、证书缺失，拒绝以明文降级")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 不存在的路径必须报错，而不是静默退回"不校验证书"。
    #[test]
    fn ca_pem_missing_file_is_error() {
        let err = ca_pem(Path::new("definitely/not/here.crt")).expect_err("应报错");
        assert!(format!("{err:#}").contains("读取 CA 证书失败"));
    }

    /// 内容不是 PEM 证书时必须报错（否则会得到"零信任锚"的空配置）。
    #[test]
    fn root_store_rejects_non_certificate_content() {
        let dir = std::env::temp_dir().join("taromesh-tls-not-a-cert");
        std::fs::create_dir_all(&dir).expect("临时目录");
        let path = dir.join("garbage.crt");
        std::fs::write(&path, b"not a certificate").expect("写临时文件");
        let err = root_store_from_ca(&path).expect_err("应报错");
        assert!(
            err.to_string().contains("CA 证书里没有可用证书")
                || format!("{err:#}").contains("解析 CA 证书失败"),
            "错误信息应指向证书内容问题: {err:#}"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// 只配证书或只配私钥时必须拒绝启动：静默降级成明文会让"TLS 已开启"变成假象。
    #[test]
    fn tls_paths_requires_both_or_neither() {
        const LABEL: &str = "TAROMESH_TEST_TLS_CERT/KEY";

        // 两者都无 → 未启用 TLS。
        assert!(tls_paths_from(None, None, LABEL).expect("未配置").is_none());

        // 只给证书 → 拒绝。
        let err =
            tls_paths_from(Some("whatever.crt".into()), None, LABEL).expect_err("只配证书应拒绝");
        assert!(err.to_string().contains("拒绝以明文降级"));

        // 只给私钥 → 拒绝。
        let err =
            tls_paths_from(None, Some("whatever.key".into()), LABEL).expect_err("只配私钥应拒绝");
        assert!(err.to_string().contains("拒绝以明文降级"));

        // 两者都给但文件不存在 → 报错而不是回退明文。
        let err = tls_paths_from(
            Some("definitely-not-here.crt".into()),
            Some("definitely-not-here.key".into()),
            LABEL,
        )
        .expect_err("文件不存在应报错");
        assert!(err.to_string().contains("不存在"), "{err}");
    }

    /// 真实文件成对存在时返回路径（TLS 启用）。
    #[test]
    fn tls_paths_accepts_real_pair() {
        let dir = std::env::temp_dir().join("taromesh-tls-paths");
        std::fs::create_dir_all(&dir).expect("临时目录");
        let cert = dir.join("t.crt");
        let key = dir.join("t.key");
        std::fs::write(&cert, b"x").expect("写");
        std::fs::write(&key, b"x").expect("写");
        let got = tls_paths_from(
            Some(cert.display().to_string()),
            Some(key.display().to_string()),
            "TEST",
        )
        .expect("成对存在应通过")
        .expect("应启用 TLS");
        assert_eq!(got.0, cert);
        assert_eq!(got.1, key);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 无 CA 时也必须给出可用的系统根配置（公网 TURN/STUN 不受影响）。
    #[test]
    fn client_config_without_custom_ca_builds() {
        let _ = client_config(None).expect("系统根配置");
    }
}
