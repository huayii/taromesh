//! HTTP/1.1 反向代理：按 Host 中的 CNAME 前缀路由到发布方回环后端。

use std::{net::IpAddr, time::Duration};

use anyhow::{anyhow, Result};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tracing::{debug, warn};

use crate::service_manager::ServiceManager;

/// 请求头上限。正常浏览器请求头只有几 KB；超过这个值直接断开，避免
const MAX_HEADER_BYTES: usize = 32 * 1024;
/// 连接发布方后端的超时。
const BACKEND_TIMEOUT: Duration = Duration::from_secs(5);

/// 接受明文 HTTP 连接。
pub async fn serve(listener: TcpListener, manager: ServiceManager, base_domain: String) {
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => {
                let manager = manager.clone();
                let base_domain = base_domain.clone();
                tokio::spawn(async move {
                    if let Err(error) = proxy_http_for_peer(
                        stream,
                        &manager,
                        &base_domain,
                        Vec::new(),
                        Some(peer.ip()),
                    )
                    .await
                    {
                        debug!(%peer, %error, "HTTP 代理连接结束");
                    }
                });
            }
            Err(error) => {
                // accept 失败通常是瞬时资源问题（EMFILE 等）。退避 200ms，
                warn!(%error, "HTTP 监听 accept 失败");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

/// 在一个已建立（或已终止 TLS）的字节流上完成一次 HTTP 反向代理。
#[cfg(test)]
pub async fn proxy_http<S>(stream: S, manager: &ServiceManager, base_domain: &str) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    proxy_http_with_prefix(stream, manager, base_domain, Vec::new()).await
}

/// 同 [`proxy_http`]，但允许调用方已经读过一段字节（协议嗅探）。
#[cfg(test)]
pub async fn proxy_http_with_prefix<S>(
    stream: S,
    manager: &ServiceManager,
    base_domain: &str,
    prefix: Vec<u8>,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    proxy_http_for_peer(stream, manager, base_domain, prefix, None).await
}

/// 反向代理请求，并把观察到的真实客户端 IP 写入转发头。
///
/// 自定义域名（ws.taromesh.com 等）由本机 clientd 的 443 入口终止 TLS 后，
/// 再回环到 Signal 的 127.0.0.1:8081；没有这个头时后端只能看到 127.0.0.1。
pub async fn proxy_http_for_peer<S>(
    mut stream: S,
    manager: &ServiceManager,
    base_domain: &str,
    prefix: Vec<u8>,
    client_ip: Option<IpAddr>,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut request = Vec::with_capacity(2048 + prefix.len());
    request.extend_from_slice(&prefix);
    let header_len = read_header(&mut stream, &mut request).await?;

    let Some(host) = header_host(&request[..header_len]) else {
        write_error(&mut stream, 400, "Bad Request", "缺少 Host 请求头").await?;
        return Ok(());
    };
    // 泛域名优先：绝大多数请求是 `<cname>.<base_domain>`，先在内存表/冷路径
    // 命中即可，不为每个请求多查一次自定义域名表。未命中再按完整 Host
    // 精确匹配用户绑定的自定义域名。
    let hostname = host_without_port(&host);
    let (port, label) = if let Some(cname) = cname_from_host(&host, base_domain) {
        match manager.http_backend(&cname).await {
            Some(port) => (port, cname),
            None => match manager.custom_backend(&hostname).await {
                Some(port) => (port, hostname.clone()),
                None => {
                    write_error(&mut stream, 404, "Not Found", "发布服务不存在或已下线").await?;
                    return Ok(());
                }
            },
        }
    } else {
        match manager.custom_backend(&hostname).await {
            Some(port) => (port, hostname.clone()),
            None => {
                write_error(&mut stream, 404, "Not Found", "未找到对应的发布服务").await?;
                return Ok(());
            }
        }
    };
    let cname = label;

    let mut backend = match timeout(BACKEND_TIMEOUT, TcpStream::connect(("127.0.0.1", port))).await
    {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => {
            debug!(%cname, port, %error, "连接发布方回环后端失败");
            write_error(&mut stream, 502, "Bad Gateway", "发布方后端不可用").await?;
            return Ok(());
        }
        Err(_) => {
            debug!(%cname, port, "连接发布方回环后端超时");
            write_error(&mut stream, 504, "Gateway Timeout", "发布方后端超时").await?;
            return Ok(());
        }
    };

    // 覆盖客户端自带的转发头，防止伪造来源 IP。
    if let Some(ip) = client_ip {
        rewrite_forwarded_ip_header(&mut request, header_len, ip);
    }
    backend.write_all(&request).await?;
    let (from_client, from_backend) =
        tokio::io::copy_bidirectional(&mut stream, &mut backend).await?;
    debug!(%cname, port, from_client, from_backend, "HTTP 代理会话结束");
    Ok(())
}

/// 去掉客户端自带的 X-Forwarded-For / X-Real-IP，写入代理实际观察到的 IP。
fn rewrite_forwarded_ip_header(request: &mut Vec<u8>, header_len: usize, ip: IpAddr) {
    if header_len < 4 || header_len > request.len() {
        return;
    }
    let Ok(text) = std::str::from_utf8(&request[..header_len]) else {
        return;
    };
    let Some(text) = text.strip_suffix("\r\n\r\n") else {
        return;
    };
    let mut lines = text.split("\r\n");
    let Some(request_line) = lines.next() else {
        return;
    };
    let mut rebuilt = String::with_capacity(text.len() + 96);
    rebuilt.push_str(request_line);
    rebuilt.push_str("\r\n");
    for line in lines {
        let name = line.split_once(':').map(|(name, _)| name.trim());
        if name.is_some_and(|name| {
            name.eq_ignore_ascii_case("x-forwarded-for")
                || name.eq_ignore_ascii_case("x-real-ip")
                || name.eq_ignore_ascii_case("forwarded")
        }) {
            continue;
        }
        rebuilt.push_str(line);
        rebuilt.push_str("\r\n");
    }
    rebuilt.push_str(&format!("X-Forwarded-For: {ip}\r\nX-Real-IP: {ip}\r\n\r\n"));
    let mut replaced = rebuilt.into_bytes();
    replaced.extend_from_slice(&request[header_len..]);
    *request = replaced;
}

/// 读到 HTTP 请求头结束（`\r\n\r\n`），返回头部字节数（含空行）。
async fn read_header<R>(reader: &mut R, buffer: &mut Vec<u8>) -> Result<usize>
where
    R: AsyncRead + Unpin,
{
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(end) = find_header_end(buffer) {
            return Ok(end);
        }
        if buffer.len() >= MAX_HEADER_BYTES {
            return Err(anyhow!("HTTP 请求头超过 {MAX_HEADER_BYTES} 字节"));
        }
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            return Err(anyhow!("连接在 HTTP 请求头结束前关闭"));
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}

/// 从请求头中取 Host（大小写不敏感；缺失返回 `None`）。
pub fn header_host(request: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(request).ok()?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next()?;
    // 只接受标准 "METHOD TARGET VERSION" 请求行，避免把任意二进制
    if request_line.split_whitespace().count() != 3 {
        return None;
    }
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("host") {
                let value = value.trim();
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        }
    }
    None
}

/// 去掉 Host 里的端口与 IPv6 方括号，返回小写主机名（自定义域名精确匹配用）。
pub fn host_without_port(host: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let host = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        host.split(':').next().unwrap_or(&host)
    };
    host.trim_end_matches('.').to_owned()
}

/// 从 Host 中提取 `<cname>.<base_domain>` 的 CNAME 前缀。
pub fn cname_from_host(host: &str, base_domain: &str) -> Option<String> {
    let host = host.trim().trim_end_matches('.');
    if host.is_empty() {
        return None;
    }
    // 去端口；IPv6 字面量本来就匹配不上泛域名，直接返回 None。
    let host = if let Some(rest) = host.strip_prefix('[') {
        let end = rest.find(']')?;
        &rest[..end]
    } else {
        host.split(':').next().unwrap_or(host)
    };
    let host = host.to_ascii_lowercase();
    let base = base_domain.trim().trim_matches('.').to_ascii_lowercase();
    if base.is_empty() {
        return None;
    }
    let prefix = host.strip_suffix(&base)?;
    let prefix = prefix.strip_suffix('.')?;
    if prefix.is_empty() || prefix.contains('.') {
        return None;
    }
    if !prefix
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return None;
    }
    Some(prefix.to_owned())
}

async fn write_error<S>(stream: &mut S, status: u16, reason: &str, message: &str) -> Result<()>
where
    S: AsyncWrite + Unpin,
{
    let body = format!("{status} {reason}\n{message}\n");
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        cname_from_host, find_header_end, header_host, host_without_port,
        rewrite_forwarded_ip_header,
    };

    #[test]
    fn host_without_port_normalizes_hosts() {
        assert_eq!(host_without_port("WWW.Example.COM:8080"), "www.example.com");
        assert_eq!(host_without_port("www.example.com."), "www.example.com");
        assert_eq!(host_without_port("[::1]:80"), "::1");
    }

    #[test]
    fn extracts_single_label_cname() {
        assert_eq!(
            cname_from_host("abc12.example.com", "example.com").as_deref(),
            Some("abc12")
        );
        assert_eq!(
            cname_from_host("ABC12.Example.COM:8443", "example.com").as_deref(),
            Some("abc12")
        );
        assert_eq!(
            cname_from_host("abc12.example.com.", "example.com").as_deref(),
            Some("abc12")
        );
    }

    #[test]
    fn rejects_wrong_hosts() {
        assert!(cname_from_host("example.com", "example.com").is_none());
        assert!(cname_from_host("a.abc12.example.com", "example.com").is_none());
        assert!(cname_from_host("evil-example.com", "example.com").is_none());
        assert!(cname_from_host("abc12.example.com.evil", "example.com").is_none());
        assert!(cname_from_host("abc12.example.com", "").is_none());
        assert!(cname_from_host("[::1]:80", "example.com").is_none());
    }

    #[test]
    fn parses_host_header_case_insensitively() {
        let request = b"GET / HTTP/1.1\r\nhOsT: abc12.example.com:8080\r\nX-Test: 1\r\n\r\n";
        assert_eq!(
            header_host(request).as_deref(),
            Some("abc12.example.com:8080")
        );
    }

    #[test]
    fn missing_host_is_rejected() {
        let request = b"GET / HTTP/1.1\r\nX-Test: 1\r\n\r\n";
        assert!(header_host(request).is_none());
        assert!(header_host(b"not-http").is_none());
    }

    #[test]
    fn finds_header_terminator() {
        assert_eq!(find_header_end(b"GET / HTTP/1.1\r\n\r\nbody"), Some(18));
        assert_eq!(find_header_end(b"GET / HTTP/1.1\r\n"), None);
    }

    #[test]
    fn overwrites_spoofed_forwarded_headers_but_keeps_body() {
        let mut request = b"GET /ws HTTP/1.1\r\nHost: ws.example.com\r\nX-Forwarded-For: 1.2.3.4\r\nX-Real-IP: 5.6.7.8\r\nContent-Length: 4\r\n\r\nbody".to_vec();
        let header_len = find_header_end(&request).expect("header end");
        rewrite_forwarded_ip_header(
            &mut request,
            header_len,
            "198.51.100.9".parse().expect("ip"),
        );
        let text = String::from_utf8(request).expect("utf8");
        assert!(!text.contains("1.2.3.4"));
        assert!(!text.contains("5.6.7.8"));
        assert!(text.contains("X-Forwarded-For: 198.51.100.9\r\n"));
        assert!(text.ends_with("\r\n\r\nbody"));
    }

    #[tokio::test]
    async fn proxies_by_cname_to_loopback_backend() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        use crate::{service_manager::ServiceManager, storage::Database};

        let database = Database::init(":memory:").await.expect("内存库");
        let manager = ServiceManager::new(database).await.expect("服务管理器");
        manager.set_http_domain("example.com");

        let backend = TcpListener::bind(("127.0.0.1", 0)).await.expect("后端监听");
        let backend_port = backend.local_addr().expect("后端地址").port();
        let backend_task = tokio::spawn(async move {
            let (mut socket, _) = backend.accept().await.expect("后端 accept");
            let mut request = [0u8; 2048];
            let read = socket.read(&mut request).await.expect("读取请求");
            let text = String::from_utf8_lossy(&request[..read]);
            assert!(text.contains("GET /hello"), "后端应收到原始请求: {text}");
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello")
                .await
                .expect("写响应");
        });

        let cname = manager
            .record_served_publish("peer-a", "svc-1", "web", "http", backend_port, "", &[])
            .await
            .expect("HTTP 发布应分配 CNAME");

        let (mut client, server) = tokio::io::duplex(4096);
        let manager_for_proxy = manager.clone();
        let proxy = tokio::spawn(async move {
            super::proxy_http(server, &manager_for_proxy, "example.com")
                .await
                .expect("代理应成功");
        });

        let request = format!(
            "GET /hello HTTP/1.1\r\nHost: {cname}.example.com\r\nConnection: close\r\n\r\n"
        );
        client.write_all(request.as_bytes()).await.expect("写请求");
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.expect("读响应");

        let response = String::from_utf8_lossy(&response);
        assert!(response.contains("200 OK"), "响应: {response}");
        assert!(response.ends_with("hello"), "响应: {response}");
        // keep-alive 语义下代理要等客户端关闭写端才结束：测试里主动 drop，
        drop(client);
        proxy.await.expect("代理任务");
        backend_task.await.expect("后端任务");
    }

    #[tokio::test]
    async fn unknown_cname_returns_404() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        use crate::{service_manager::ServiceManager, storage::Database};

        let database = Database::init(":memory:").await.expect("内存库");
        let manager = ServiceManager::new(database).await.expect("服务管理器");
        let (mut client, server) = tokio::io::duplex(4096);
        let manager_for_proxy = manager.clone();
        let proxy = tokio::spawn(async move {
            super::proxy_http(server, &manager_for_proxy, "example.com")
                .await
                .expect("代理应成功");
        });
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: nope.example.com\r\n\r\n")
            .await
            .expect("写请求");
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.expect("读响应");
        assert!(String::from_utf8_lossy(&response).contains("404 Not Found"));
        proxy.await.expect("代理任务");
    }

    /// 用户绑定的自定义域名按完整 Host 精确路由，即使它不在 base_domain 下。
    #[tokio::test]
    async fn proxies_custom_domain_by_exact_host() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        use crate::{service_manager::ServiceManager, storage::Database};

        let database = Database::init(":memory:").await.expect("内存库");
        let manager = ServiceManager::new(database).await.expect("服务管理器");
        manager.set_http_domain("example.com");

        let backend = TcpListener::bind(("127.0.0.1", 0)).await.expect("后端监听");
        let backend_port = backend.local_addr().expect("后端地址").port();
        let backend_task = tokio::spawn(async move {
            let (mut socket, _) = backend.accept().await.expect("后端 accept");
            let mut request = [0u8; 2048];
            let _ = socket.read(&mut request).await.expect("读取请求");
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .await
                .expect("写响应");
        });
        manager
            .record_served_publish(
                "peer-a",
                "svc-1",
                "web",
                "http",
                backend_port,
                "",
                &["www.customer.example".to_owned()],
            )
            .await
            .expect("HTTP 发布应分配 CNAME");

        let (mut client, server) = tokio::io::duplex(4096);
        let manager_for_proxy = manager.clone();
        let proxy = tokio::spawn(async move {
            super::proxy_http(server, &manager_for_proxy, "example.com")
                .await
                .expect("代理应成功");
        });
        client
            .write_all(
                b"GET / HTTP/1.1\r\nHost: www.customer.example:8080\r\nConnection: close\r\n\r\n",
            )
            .await
            .expect("写请求");
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.expect("读响应");
        let response = String::from_utf8_lossy(&response);
        assert!(response.contains("200 OK"), "响应: {response}");
        drop(client);
        proxy.await.expect("代理任务");
        backend_task.await.expect("后端任务");
    }
}
