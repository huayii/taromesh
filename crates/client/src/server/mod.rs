//! clientd 专属服务端能力：内嵌 TURN、泛域名 HTTP/HTTPS 发布与 443 复用。

mod acme;
mod dnspod;
mod http;
mod mux;
mod turn;

use std::{net::SocketAddr, path::Path};

use anyhow::{bail, Context, Result};
use appconfig::{HttpConfig, TurnConfig};
use common::ServerNodeInfo;
use tokio::net::TcpListener;
use tracing::{info, warn};

use crate::service_manager::ServiceManager;

/// 启动 clientd 的服务端监听。
pub async fn start(
    http: &HttpConfig,
    turn: &TurnConfig,
    server_info: &ServerNodeInfo,
    service_manager: ServiceManager,
) -> Result<()> {
    let base_domain = normalize_domain(&http.base_domain)?;
    service_manager.set_http_domain(base_domain.clone());
    // 本服务器对外绑定的域名：客户端自定义域名不得落在其下（服务器自己
    // 发布到本机除外，见 ServiceManager::server_domain_conflicts）。
    service_manager.set_server_domain(server_info.domain.clone());

    // `[Http]` 默认开启。服务器还没填泛域名时不要把整个 clientd 卡在
    let http_configured = http.enabled && !base_domain.is_empty();
    if http.enabled && base_domain.is_empty() {
        warn!("[Http] 已启用但未配置 base_domain，跳过 HTTP/HTTPS 监听");
    }
    // 只有真正具备对应入口的进程才接受 web 发布。普通 client（没有
    let plain_http_enabled = http_configured && !http.http_listen.trim().is_empty();
    service_manager.set_http_publish_enabled(plain_http_enabled);

    // ---------- TLS：HTTPS 与 TURN/TLS 共用 ----------
    let auto_cert = http.auto_cert();
    let manual_tls = || -> Result<Option<std::sync::Arc<rustls::ServerConfig>>> {
        match (http.cert_file.trim(), http.key_file.trim()) {
            ("", "") => Ok(None),
            (cert, key) if cert.is_empty() || key.is_empty() => {
                if auto_cert {
                    warn!("[Http] cert_file/key_file 只配置了一半，自动证书模式下已忽略");
                    Ok(None)
                } else {
                    bail!("[Http] cert_file 与 key_file 必须成对配置");
                }
            }
            (cert, key) => Ok(Some(
                common::tls::server_config(Path::new(cert), Path::new(key))
                    .context("加载 HTTPS/TURN-TLS 证书失败")?,
            )),
        }
    };
    let tls = if http_configured && !http.https_listen.trim().is_empty() {
        if auto_cert {
            match acme::build_tls_config(http, &base_domain).await {
                Ok(tls) => Some(tls),
                Err(error) => {
                    warn!(
                        %error,
                        "自动申请证书失败；若配置了手动证书则回退，否则 HTTPS/TURN-TLS 不会监听"
                    );
                    match manual_tls()? {
                        Some(tls) => Some(tls),
                        None => None,
                    }
                }
            }
        } else {
            let manual = manual_tls()?;
            if manual.is_none() {
                warn!(
                    https_listen = %http.https_listen,
                    "未配置 [Http] cert_file/key_file，HTTPS 与 TURN/TLS 将不会监听"
                );
            }
            manual
        }
    } else {
        None
    };

    let mut https_port = None;
    let tls_started = tls.is_some();
    service_manager.set_https_publish_enabled(tls_started);
    if let Some(tls) = tls {
        let listen = parse_addr(&http.https_listen, 443, "[Http] https_listen")?;
        let listener = TcpListener::bind(listen)
            .await
            .with_context(|| format!("绑定 HTTPS/TURN-TLS 监听失败: {listen}"))?;
        let local = listener
            .local_addr()
            .with_context(|| format!("读取 HTTPS 监听地址失败: {listen}"))?;
        https_port = Some(local.port());
        info!(addr = %local, base_domain = %base_domain, "TLS 多路复用已监听（TURN/TLS + HTTPS）");

        let turn_internal = if turn.enabled {
            Some(parse_addr(
                &turn.internal_tcp_listen,
                53490,
                "[Turn] internal_tcp_listen",
            )?)
        } else {
            None
        };
        tokio::spawn(mux::serve(
            listener,
            tls,
            service_manager.clone(),
            base_domain.clone(),
            turn_internal,
            http.turn_sni.clone(),
        ));
    }

    // ---------- 明文 HTTP ----------
    let mut http_port = None;
    if http_configured && !http.http_listen.trim().is_empty() {
        let listen = parse_addr(&http.http_listen, 80, "[Http] http_listen")?;
        let listener = TcpListener::bind(listen)
            .await
            .with_context(|| format!("绑定 HTTP 泛域名监听失败: {listen}"))?;
        let local = listener
            .local_addr()
            .with_context(|| format!("读取 HTTP 监听地址失败: {listen}"))?;
        http_port = Some(local.port());
        info!(addr = %local, base_domain = %base_domain, "HTTP 泛域名入口已监听");
        tokio::spawn(http::serve(
            listener,
            service_manager.clone(),
            base_domain.clone(),
        ));
    }

    // 把实际监听的端口交给服务管理器：发布应答（PublishAck）用它补全
    // `http://<cname>.<base_domain>:<port>`，非 80/443 部署不再丢端口。
    service_manager.set_public_ports(http_port, https_port);

    // ---------- 内嵌 TURN ----------
    if turn.enabled {
        turn::spawn(turn, server_info, https_port)?;
    }

    Ok(())
}

/// 归一化泛域名根：去空白/首尾点、转小写；拒绝 URL、端口等错误输入。
pub fn normalize_domain(value: &str) -> Result<String> {
    let domain = value.trim().trim_matches('.').to_ascii_lowercase();
    if domain.is_empty() {
        return Ok(domain);
    }
    if domain.contains('/')
        || domain.contains(':')
        || domain.contains('\\')
        || domain.chars().any(char::is_whitespace)
    {
        bail!("[Http] base_domain 只能是域名，不能包含协议/端口/路径: {value}");
    }
    Ok(domain)
}

/// 解析监听地址；空字符串回退到默认端口（绑定 `0.0.0.0`）。
pub(crate) fn parse_addr(value: &str, default_port: u16, field: &str) -> Result<SocketAddr> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(SocketAddr::from(([0, 0, 0, 0], default_port)));
    }
    value
        .parse()
        .with_context(|| format!("{field} 不是合法监听地址: {value}"))
}

/// 对外公布 IP：`[Turn] external_ip` > `[Server] ipv4` > `[Server] ipv6`。
pub(crate) fn external_ip(configured: &str, info: &ServerNodeInfo) -> Result<std::net::IpAddr> {
    let candidate = configured.trim();
    let candidate = if !candidate.is_empty() {
        candidate
    } else if !info.addr4.trim().is_empty() {
        info.addr4.trim()
    } else if !info.addr6.trim().is_empty() {
        info.addr6.trim()
    } else {
        warn!(
            "[Turn] 未配置 external_ip，且 [Server] 没有对外地址，回退 127.0.0.1；\
             公网部署必须显式配置"
        );
        "127.0.0.1"
    };
    candidate
        .parse()
        .with_context(|| format!("TURN 对外 IP 非法: {candidate}"))
}
