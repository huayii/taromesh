//! SMTP 邮件发送（找回密码验证码）。

use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{env, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};
use tokio_rustls::{
    rustls::{pki_types::ServerName, ClientConfig, RootCertStore},
    TlsConnector,
};
use tracing::{info, warn};

/// SMTP 配置：全部来自环境变量。
#[derive(Debug, Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub from: String,
    pub user: String,
    pub password: String,
    /// EHLO 使用的域名（也是找回邮件里展示的服务域）。
    pub domain: String,
    pub timeout: Duration,
    /// 测试/诊断用：只打印验证码、不真正发信。
    pub dry_run: bool,
}

impl SmtpConfig {
    pub fn from_env() -> Self {
        let get = |primary: &str, fallback: &str| {
            env::var(primary)
                .ok()
                .or_else(|| env::var(fallback).ok())
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let host = get("TAROMESH_SMTP_HOST", "SMTP_HOST").unwrap_or_default();
        let port = get("TAROMESH_SMTP_PORT", "SMTP_PORT")
            .and_then(|value| value.parse().ok())
            .unwrap_or(587);
        let from = get("TAROMESH_SMTP_FROM", "SMTP_FROM").unwrap_or_default();
        let user = get("TAROMESH_SMTP_USER", "SMTP_USER").unwrap_or_else(|| from.clone());
        let password = get("TAROMESH_SMTP_PASSWORD", "SMTP_PASSWORD").unwrap_or_default();
        let domain =
            get("TAROMESH_SMTP_DOMAIN", "SMTP_DOMAIN").unwrap_or_else(|| "example.com".into());
        let timeout = get("TAROMESH_SMTP_TIMEOUT_MS", "SMTP_TIMEOUT_MS")
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(5000);
        let dry_run = get("TAROMESH_SMTP_DRY_RUN", "SMTP_DRY_RUN")
            .map(|value| matches!(value.as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false);
        Self {
            host,
            port,
            from,
            user,
            password,
            domain,
            timeout: Duration::from_millis(timeout.max(1000)),
            dry_run,
        }
    }

    pub fn is_configured(&self) -> bool {
        !self.host.is_empty()
            && !self.from.is_empty()
            && !self.user.is_empty()
            && !self.password.is_empty()
    }
}

/// 发送找回密码验证码。
pub async fn send_reset_code(config: &SmtpConfig, to: &str, code: &str) -> Result<()> {
    if config.dry_run {
        info!(to, code, "[SMTP dry-run] 找回密码验证码（未真正发信）");
        return Ok(());
    }
    if !config.is_configured() {
        bail!("SMTP 未配置（TAROMESH_SMTP_HOST/FROM/USER/PASSWORD）");
    }
    let subject = "TaroMesh password reset code";
    let body = format!(
        "Your TaroMesh password reset code is {code}.\r\n\
         It expires in 10 minutes. If you did not request it, ignore this email."
    );
    let operation = async {
        let mut tcp = TcpStream::connect((config.host.as_str(), config.port))
            .await
            .with_context(|| format!("连接 SMTP {}:{} 失败", config.host, config.port))?;
        if config.port == 465 {
            let mut tls = tls_connect(tcp, &config.host).await?;
            expect(&mut tls, 220, "SMTP 问候").await?;
            ehlo(&mut tls, config).await?;
            auth_and_deliver(&mut tls, config, to, subject, &body).await
        } else {
            expect(&mut tcp, 220, "SMTP 问候").await?;
            let capabilities = ehlo(&mut tcp, config).await?;
            if capabilities.to_ascii_lowercase().contains("starttls") {
                write_line(&mut tcp, "STARTTLS").await?;
                expect(&mut tcp, 220, "STARTTLS").await?;
                let mut tls = tls_connect(tcp, &config.host).await?;
                ehlo(&mut tls, config).await?;
                auth_and_deliver(&mut tls, config, to, subject, &body).await
            } else {
                // 绝不在明文连接上发 AUTH LOGIN：口令会原样暴露给路径上
                bail!(
                    "SMTP {}:{} 未提供 STARTTLS，拒绝明文发送凭据；请改用 465 端口或启用 STARTTLS",
                    config.host,
                    config.port
                );
            }
        }
    };
    match tokio::time::timeout(config.timeout, operation).await {
        Ok(result) => result,
        Err(_) => {
            warn!(timeout_ms = config.timeout.as_millis(), "SMTP 发送超时");
            Err(anyhow!("SMTP 发送超时"))
        }
    }
}

async fn tls_connect(
    tcp: TcpStream,
    host: &str,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let server_name = ServerName::try_from(host.to_owned())
        .map_err(|error| anyhow!("SMTP 服务器名非法: {error}"))?;
    connector
        .connect(server_name, tcp)
        .await
        .context("SMTP STARTTLS 握手失败")
}

async fn ehlo<S>(stream: &mut S, config: &SmtpConfig) -> Result<String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    write_line(stream, &format!("EHLO {}", config.domain)).await?;
    expect(stream, 250, "EHLO").await
}

async fn auth_and_deliver<S>(
    stream: &mut S,
    config: &SmtpConfig,
    to: &str,
    subject: &str,
    body: &str,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    write_line(stream, "AUTH LOGIN").await?;
    expect(stream, 334, "AUTH LOGIN").await?;
    write_line(stream, &STANDARD.encode(config.user.as_bytes())).await?;
    expect(stream, 334, "AUTH 用户名").await?;
    write_line(stream, &STANDARD.encode(config.password.as_bytes())).await?;
    expect(stream, 235, "AUTH 密码").await?;

    write_line(stream, &format!("MAIL FROM:<{}>", config.from)).await?;
    expect(stream, 250, "MAIL FROM").await?;
    write_line(stream, &format!("RCPT TO:<{to}>")).await?;
    let (code, text) = read_reply(stream).await?;
    if code != 250 && code != 251 {
        bail!("RCPT TO 失败: {text}");
    }
    write_line(stream, "DATA").await?;
    expect(stream, 354, "DATA").await?;
    let message = format!(
        "From: {}\r\nTo: {to}\r\nSubject: {subject}\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\
         Content-Transfer-Encoding: 8bit\r\n\r\n{body}\r\n.\r\n",
        config.from
    );
    stream.write_all(message.as_bytes()).await?;
    stream.flush().await?;
    expect(stream, 250, "邮件正文").await?;
    let _ = write_line(stream, "QUIT").await;
    Ok(())
}

async fn write_line<S>(stream: &mut S, line: &str) -> Result<()>
where
    S: AsyncWrite + Unpin,
{
    stream.write_all(line.as_bytes()).await?;
    stream.write_all(b"\r\n").await?;
    stream.flush().await?;
    Ok(())
}

async fn expect<S>(stream: &mut S, expected: u16, stage: &str) -> Result<String>
where
    S: AsyncRead + Unpin,
{
    let (code, text) = read_reply(stream).await?;
    if code != expected {
        bail!("{stage} 失败（期望 {expected}，实际 {code}）: {text}");
    }
    Ok(text)
}

async fn read_reply<S>(stream: &mut S) -> Result<(u16, String)>
where
    S: AsyncRead + Unpin,
{
    let mut all = String::new();
    loop {
        let line = read_line(stream).await?;
        all.push_str(&line);
        all.push('\n');
        if line.len() < 4 {
            bail!("SMTP 应答过短: {line}");
        }
        let code: u16 = line[0..3]
            .parse()
            .with_context(|| format!("SMTP 应答缺少状态码: {line}"))?;
        if line.as_bytes()[3] == b' ' {
            return Ok((code, all));
        }
    }
}

async fn read_line<S>(stream: &mut S) -> Result<String>
where
    S: AsyncRead + Unpin,
{
    let mut bytes = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        let read = stream.read(&mut byte).await?;
        if read == 0 {
            bail!("SMTP 连接提前关闭");
        }
        if byte[0] == b'\n' {
            break;
        }
        bytes.push(byte[0]);
        if bytes.len() > 4096 {
            bail!("SMTP 应答行过长");
        }
    }
    Ok(String::from_utf8_lossy(&bytes)
        .trim_end_matches('\r')
        .to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with(host: &str, from: &str, user: &str, password: &str) -> SmtpConfig {
        SmtpConfig {
            host: host.to_owned(),
            port: 587,
            from: from.to_owned(),
            user: user.to_owned(),
            password: password.to_owned(),
            domain: "example.com".to_owned(),
            timeout: Duration::from_secs(5),
            dry_run: false,
        }
    }

    /// 未配置完整就不算可用：任何一个必填项缺失都返回 false，
    #[test]
    fn is_configured_requires_every_credential() {
        assert!(config_with("smtp.example.com", "a@example.com", "a", "pw").is_configured());
        assert!(!config_with("", "a@example.com", "a", "pw").is_configured());
        assert!(!config_with("smtp.example.com", "", "a", "pw").is_configured());
        assert!(!config_with("smtp.example.com", "a@example.com", "", "pw").is_configured());
        assert!(!config_with("smtp.example.com", "a@example.com", "a", "").is_configured());
    }
}
