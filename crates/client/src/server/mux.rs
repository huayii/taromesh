//! 443 端口 TLS 多路复用。

use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use anyhow::Result;
use rustls::ServerConfig;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_rustls::TlsAcceptor;
use tracing::{debug, info, warn};

use super::http;
use crate::service_manager::ServiceManager;

/// TLS 握手超时：防止慢速 ClientHello 长期占用连接。
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// 连接内部 TURN/TCP 的超时。
const TURN_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// 无 SNI 连接（客户端用 IP 连接）的协议嗅探超时。
const SNIFF_TIMEOUT: Duration = Duration::from_millis(500);
/// STUN 报文头固定的 magic cookie（RFC 5389），偏移 4..8。
const STUN_MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];

/// 接受 443 连接并按 SNI 分发。
pub async fn serve(
    listener: TcpListener,
    tls: Arc<ServerConfig>,
    manager: ServiceManager,
    base_domain: String,
    turn_internal: Option<SocketAddr>,
    turn_sni: String,
) {
    let acceptor = TlsAcceptor::from(tls);
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => {
                let acceptor = acceptor.clone();
                let manager = manager.clone();
                let base_domain = base_domain.clone();
                let turn_sni = turn_sni.clone();
                let peer_ip = peer.ip();
                tokio::spawn(async move {
                    if let Err(error) = handle(
                        stream,
                        acceptor,
                        &manager,
                        &base_domain,
                        turn_internal,
                        &turn_sni,
                        peer_ip,
                    )
                    .await
                    {
                        debug!(%peer, %error, "443 连接结束");
                    }
                });
            }
            Err(error) => {
                warn!(%error, "443 监听 accept 失败");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

async fn handle(
    stream: TcpStream,
    acceptor: TlsAcceptor,
    manager: &ServiceManager,
    base_domain: &str,
    turn_internal: Option<SocketAddr>,
    turn_sni: &str,
    peer_ip: IpAddr,
) -> Result<()> {
    let mut tls = match timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => return Err(error.into()),
        Err(_) => return Ok(()), // 握手超时：直接丢弃连接
    };

    let sni = tls
        .get_ref()
        .1
        .server_name()
        .map(|name| name.to_ascii_lowercase());
    if let Some(sni) = &sni {
        if is_turn_host(sni, base_domain, turn_sni) {
            match turn_internal {
                Some(internal) => {
                    info!(%sni, %internal, "TURN/TLS 连接已识别，转发到内嵌 TURN");
                    return forward_turn(&mut tls, internal, &[]).await;
                }
                None => {
                    warn!(%sni, "TURN SNI 命中但 TURN 未启用，按 HTTP 处理");
                }
            }
        }
    }

    let base = base_domain.trim().trim_matches('.').to_ascii_lowercase();
    let sni_is_base = !base.is_empty()
        && sni
            .as_deref()
            .is_some_and(|name| name.trim().trim_end_matches('.') == base);
    if sni.is_some() && !(sni_is_base && turn_internal.is_some()) {
        // 有 SNI 且既不是 TURN 主机名也不是需要嗅探的裸 base_domain：按 HTTPS 反向代理处理。
        return http::proxy_http_for_peer(tls, manager, base_domain, Vec::new(), Some(peer_ip))
            .await;
    }

    // 无 SNI（如 `turns:<ip>:443`）或 SNI 等于裸 base_domain（如 `turns:<base_domain>:8443`）：
    // 先嗅探前 8 字节，命中 STUN magic cookie 则转发到内嵌 TURN。
    let mut prefix = Vec::with_capacity(8);
    sniff_prefix(&mut tls, &mut prefix).await?;
    if prefix.len() >= 8 && prefix[4..8] == STUN_MAGIC_COOKIE {
        if let Some(internal) = turn_internal {
            info!(%internal, ?sni, "TURN/TLS（按 STUN 报文识别）转发到内嵌 TURN");
            return forward_turn(&mut tls, internal, &prefix).await;
        }
        warn!("检测到 TURN/TLS 报文，但 TURN 未启用，按 HTTP 处理");
    }
    http::proxy_http_for_peer(tls, manager, base_domain, prefix, Some(peer_ip)).await
}

/// 读到至少 8 字节（或超时/对端关闭），用于无 SNI 时的协议嗅探。
async fn sniff_prefix<S>(stream: &mut S, prefix: &mut Vec<u8>) -> Result<()>
where
    S: AsyncRead + Unpin,
{
    let mut chunk = [0u8; 8];
    while prefix.len() < 8 {
        match timeout(SNIFF_TIMEOUT, stream.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(count)) => prefix.extend_from_slice(&chunk[..count]),
            Ok(Err(error)) => return Err(error.into()),
            // 超时：没有数据可嗅探，按 HTTP 处理（后续 read_header 会等）。
            Err(_) => break,
        }
    }
    Ok(())
}

async fn forward_turn<S>(client: &mut S, internal: SocketAddr, prefix: &[u8]) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut backend = timeout(TURN_CONNECT_TIMEOUT, TcpStream::connect(internal))
        .await
        .map_err(|_| anyhow::anyhow!("连接内嵌 TURN 超时: {internal}"))??;
    // 嗅探阶段已经读走的字节必须先写回 TURN 后端。
    if !prefix.is_empty() {
        backend.write_all(prefix).await?;
    }
    let (from_client, from_backend) = tokio::io::copy_bidirectional(client, &mut backend).await?;
    debug!(%internal, from_client, from_backend, "TURN/TLS 会话结束");
    Ok(())
}

/// SNI 是否命中 TURN 主机名。
pub fn is_turn_host(sni: &str, base_domain: &str, turn_sni: &str) -> bool {
    let sni = sni.trim().trim_end_matches('.');
    let turn_sni = turn_sni.trim().trim_end_matches('.');
    if sni.is_empty() || turn_sni.is_empty() {
        return false;
    }
    if turn_sni.contains('.') {
        return sni.eq_ignore_ascii_case(turn_sni);
    }
    let base = base_domain.trim().trim_matches('.');
    if base.is_empty() {
        return false;
    }
    let expected = format!("{turn_sni}.{base}");
    sni.eq_ignore_ascii_case(&expected)
}

#[cfg(test)]
mod tests {
    use super::is_turn_host;

    #[test]
    fn matches_turn_sni() {
        assert!(is_turn_host("turn.example.com", "example.com", "turn"));
        assert!(is_turn_host("TURN.Example.COM", "example.com", "turn"));
        assert!(is_turn_host("turn.example.com", "", "turn.example.com"));
    }

    #[test]
    fn rejects_other_sni() {
        assert!(!is_turn_host("abc12.example.com", "example.com", "turn"));
        assert!(!is_turn_host(
            "turn.example.com.evil",
            "example.com",
            "turn"
        ));
        assert!(!is_turn_host("turn.example.com", "", "turn"));
        assert!(!is_turn_host("", "example.com", "turn"));
        assert!(!is_turn_host("turn.example.com", "example.com", "relay"));
    }

    /// 443 分流集成测试：同一 TLS 监听上
    #[tokio::test]
    async fn tls_mux_routes_turn_and_https_by_sni() {
        use std::sync::Arc;

        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        use tokio_rustls::TlsConnector;

        use crate::{service_manager::ServiceManager, storage::Database};

        let database = Database::init(":memory:").await.expect("内存库");
        let manager = ServiceManager::new(database).await.expect("服务管理器");
        manager.set_http_domain("example.com");

        // HTTP 后端：校验 Host 后返回 200。
        let backend = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("HTTP 后端");
        let backend_port = backend.local_addr().expect("后端地址").port();
        let cname = manager
            .record_served_publish("peer-a", "svc-1", "web", "http", backend_port, "", &[])
            .await
            .expect("分配 CNAME");
        let expected_host = format!("{cname}.example.com");
        let expected_host_for_backend = expected_host.clone();
        let backend_task = tokio::spawn(async move {
            let (mut socket, _) = backend.accept().await.expect("后端 accept");
            let mut request = [0u8; 2048];
            let read = socket.read(&mut request).await.expect("读取请求");
            let text = String::from_utf8_lossy(&request[..read]);
            assert!(
                text.contains(&format!("Host: {expected_host_for_backend}")),
                "后端应收到 Host={expected_host_for_backend}: {text}"
            );
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .await
                .expect("写响应");
        });

        // 内嵌 TURN/TCP：原样回显。
        let internal = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("TURN 内部监听");
        let internal_addr = internal.local_addr().expect("TURN 内部地址");
        let turn_task = tokio::spawn(async move {
            // 三次：turn.example.com（4 字节）、无 SNI STUN（8 字节）、裸 base_domain STUN（8 字节）。
            for expected in [4usize, 8, 8] {
                let (mut socket, _) = internal.accept().await.expect("TURN 内部 accept");
                let mut payload = vec![0u8; expected];
                socket
                    .read_exact(&mut payload)
                    .await
                    .expect("读取 TURN 载荷");
                socket.write_all(&payload).await.expect("回写 TURN 载荷");
            }
        });

        // 证书覆盖本次实际会用到的名字：三个 DNS 名 + 回环 IP（无 SNI 用例）。
        let key_pair = rcgen::KeyPair::generate().expect("生成密钥");
        let mut params = rcgen::CertificateParams::new(vec![
            "example.com".to_owned(),
            "turn.example.com".to_owned(),
            expected_host.clone(),
        ])
        .expect("证书参数");
        params
            .subject_alt_names
            .push(rcgen::SanType::IpAddress(std::net::IpAddr::V4(
                std::net::Ipv4Addr::LOCALHOST,
            )));
        let cert = params.self_signed(&key_pair).expect("生成自签证书");
        let cert_der = CertificateDer::from(cert.der().to_vec());
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key_pair.serialize_der()));
        let server_tls = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der.clone()], key)
            .expect("服务端 TLS 配置");

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("443 监听");
        let listen_addr = listener.local_addr().expect("443 地址");
        tokio::spawn(super::serve(
            listener,
            Arc::new(server_tls),
            manager.clone(),
            "example.com".to_owned(),
            Some(internal_addr),
            "turn".to_owned(),
        ));

        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert_der).expect("信任测试证书");
        let client_tls = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(client_tls));

        let tcp = tokio::net::TcpStream::connect(listen_addr)
            .await
            .expect("连接 443");
        let server_name = ServerName::try_from("turn.example.com").expect("SNI");
        let mut tls = connector
            .connect(server_name, tcp)
            .await
            .expect("TURN/TLS 握手");
        tls.write_all(b"PING").await.expect("写 TURN 载荷");
        let mut echoed = [0u8; 4];
        tls.read_exact(&mut echoed).await.expect("读 TURN 回显");
        assert_eq!(&echoed, b"PING");

        let tcp = tokio::net::TcpStream::connect(listen_addr)
            .await
            .expect("连接 443");
        let server_name = ServerName::try_from(expected_host.clone()).expect("SNI");
        let mut tls = connector
            .connect(server_name, tcp)
            .await
            .expect("HTTPS 握手");
        let request =
            format!("GET / HTTP/1.1\r\nHost: {expected_host}\r\nConnection: close\r\n\r\n");
        tls.write_all(request.as_bytes())
            .await
            .expect("写 HTTPS 请求");
        let mut response = Vec::new();
        tls.read_to_end(&mut response).await.expect("读 HTTPS 响应");
        let response = String::from_utf8_lossy(&response);
        assert!(response.contains("200 OK"), "响应: {response}");
        assert!(response.ends_with("ok"), "响应: {response}");

        // 客户端用 **IP** 连接 turns:<ip>:443 时 rustls 不发送 SNI；
        let tcp = tokio::net::TcpStream::connect(listen_addr)
            .await
            .expect("连接 443");
        let ip_name = ServerName::try_from("127.0.0.1").expect("IP ServerName");
        let mut tls = connector
            .connect(ip_name, tcp)
            .await
            .expect("无 SNI TLS 握手");
        let mut allocate = [0u8; 8];
        allocate[1] = 0x03; // Allocate request
        allocate[4..8].copy_from_slice(&super::STUN_MAGIC_COOKIE);
        tls.write_all(&allocate).await.expect("写 STUN Allocate");
        let mut echoed = [0u8; 8];
        tls.read_exact(&mut echoed)
            .await
            .expect("读 TURN 回显（无 SNI）");
        assert_eq!(echoed, allocate, "无 SNI 的 STUN 报文应走 TURN");

        // 裸 base_domain（如 `turns:signal-bj.example.com:8443`）带 SNI 时也应嗅探 STUN 并走 TURN。
        let tcp = tokio::net::TcpStream::connect(listen_addr)
            .await
            .expect("连接 443");
        let base_name = ServerName::try_from("example.com").expect("base ServerName");
        let mut tls = connector
            .connect(base_name, tcp)
            .await
            .expect("裸 base_domain TLS 握手");
        tls.write_all(&allocate).await.expect("写 STUN Allocate");
        let mut echoed = [0u8; 8];
        tls.read_exact(&mut echoed)
            .await
            .expect("读 TURN 回显（裸 base_domain）");
        assert_eq!(echoed, allocate, "裸 base_domain 的 STUN 报文应走 TURN");

        backend_task.await.expect("HTTP 后端任务");
        turn_task.await.expect("TURN 回显任务");
    }
}
