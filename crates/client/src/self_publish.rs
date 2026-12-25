//! 发布到本机：`remotepeerid` 等于本端 Peer ID 时的**本地端口转发**。
//!
//! 正常发布链路是「发布方 ↔ P2P 通道 ↔ Server 节点入口」。发布目标就是本机时，
//! 入口和本地服务在同一个进程里，直接在本进程内桥接即可，**不需要**信令、
//! Offer、QUIC/SCTP 或 WebRTC DataChannel：
//!
//! - TCP / UDP：绑定对外入口端口，直接转发到 `localaddr:localport`；
//! - HTTP / HTTPS：绑定回环入口并登记泛域名短码（复用 Server 侧
//!   `served_publishes` / `http_routes`），由本机泛域名入口直接回源。
//!
//! 数据面只在进程内搬字节（复用 `TcpProxyListener` / `TcpProxyTarget` /
//! `UdpProxyListener` / `UdpProxyTarget` 与成对的通道），不会因为“发布”多走
//! 一跳网络；带宽统计仍归到该发布服务名下。

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use anyhow::Context;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::bandwidth::{BandwidthTracker, ServiceKind};
use crate::policy::PolicyManager;
use crate::proxy::{ProxyBridge, ProxyFrame, RoutedFrame, TcpProxyListener, TcpProxyTarget};
use crate::service_manager::{PublishAction, ServiceManager};
use crate::storage::{service_state, PublishService};
use crate::udp_proxy::{RoutedUdp, UdpProxyListener, UdpProxyTarget};

/// 进程内桥接通道容量。与 `proxy` 模块的帧通道一致（有界、背压）。
const LOCAL_BRIDGE_CAPACITY: usize = 64;
/// UDP 进程内桥接容量。
const LOCAL_UDP_CAPACITY: usize = 128;

/// 发布到本机的监听集合：`service_id` → 已建立的本地入口。
#[derive(Default)]
pub struct SelfPublisher {
    handles: HashMap<String, SelfPublishHandle>,
}

struct SelfPublishHandle {
    id: String,
    proto: String,
    localaddr: String,
    localport: i64,
    entry_port: u16,
    /// 绑定的自定义域名（逗号分隔）；变化时重建入口以刷新路由。
    domains: String,
    /// 关闭信号（TCP/HTTP/UDP 监听任务退出后释放端口）。
    shutdown: Arc<tokio::sync::Notify>,
}

impl SelfPublishHandle {
    /// 本地服务配置是否与句柄一致。入口端口不参与比较：它可能由本机入口
    /// 分配后回写到 `remoteport`；配置变更会让状态回落 `Disconnected`，
    /// 由 [`SelfPublisher::reconcile`] 重建入口。
    fn matches_config(&self, service: &PublishService) -> bool {
        self.proto == service.proto
            && self.localaddr == service.localaddr
            && self.localport == service.localport
            && self.domains == service.custom_domains
            // 服务端改了入口端口：重建监听。已连接后 remoteport 等于
            // entry_port，未连接时由上面的 state 判断负责。
            && (service.remoteport <= 0
                || u16::try_from(service.remoteport).ok() == Some(self.entry_port))
    }

    /// 停止监听并清理入口（防火墙规则 / 泛域名记录）。
    async fn stop(&self, service_manager: &ServiceManager, own_peer_id: &str) {
        self.shutdown.notify_waiters();
        if common::is_web_publish_proto(&self.proto) {
            // 泛域名短码 → 回环端口的记录随进程内的入口一起失效。
            service_manager
                .remove_served_publish(own_peer_id, &self.id)
                .await;
        } else {
            crate::wireguard::firewall::remove_publish_port(&self.proto, self.entry_port);
        }
        info!(
            service_id = %self.id,
            proto = %self.proto,
            port = self.entry_port,
            "发布到本机：本地入口已关闭"
        );
    }
}

impl SelfPublisher {
    pub fn new() -> Self {
        Self::default()
    }

    /// 与发布服务表对账：新增/恢复的发布建本地入口，停止/删除/改配置的关闭。
    ///
    /// 每轮刷新调用一次，稳态下只做内存比较，不产生磁盘 I/O。
    pub async fn reconcile(
        &mut self,
        services: &[PublishService],
        own_peer_id: &str,
        service_manager: &ServiceManager,
        policy: &Arc<PolicyManager>,
        bandwidth: &Arc<BandwidthTracker>,
    ) {
        if own_peer_id.is_empty() {
            return;
        }
        // 本机发布：启用中且目标就是自己。
        let live: HashMap<&str, &PublishService> = services
            .iter()
            .filter(|service| service.disabled == 0 && service.remotepeerid == own_peer_id)
            .map(|service| (service.id.as_str(), service))
            .collect();

        // 停止/删除/改成远端目标：关闭本地入口。
        let stale: Vec<String> = self
            .handles
            .keys()
            .filter(|id| !live.contains_key(id.as_str()))
            .cloned()
            .collect();
        for id in stale {
            if let Some(handle) = self.handles.remove(&id) {
                handle.stop(service_manager, own_peer_id).await;
            }
        }

        for (id, service) in live {
            // 已连接且配置未变 = 稳态，什么都不做。
            let needs_start = match self.handles.get(id) {
                Some(handle) => {
                    service.state != service_state::CONNECTED || !handle.matches_config(service)
                }
                None => true,
            };
            if !needs_start {
                continue;
            }
            if let Some(handle) = self.handles.remove(id) {
                handle.stop(service_manager, own_peer_id).await;
            }
            match start_local_entry(service, own_peer_id, service_manager, policy, bandwidth).await
            {
                Ok(handle) => {
                    self.handles.insert(id.to_owned(), handle);
                }
                Err(error) => {
                    warn!(service_id = %id, %error, "发布到本机失败");
                    service_manager
                        .set_publish_error(id, &format!("发布到本机失败: {error:#}"))
                        .await;
                }
            }
        }
    }
}

/// 为新（或改建）的发布服务建立本地入口并置为 `Connected`。
async fn start_local_entry(
    service: &PublishService,
    own_peer_id: &str,
    service_manager: &ServiceManager,
    policy: &Arc<PolicyManager>,
    bandwidth: &Arc<BandwidthTracker>,
) -> anyhow::Result<SelfPublishHandle> {
    let proto = service.proto.as_str();
    let web = common::is_web_publish_proto(proto);
    let local_ip: IpAddr = service
        .localaddr
        .trim()
        .parse()
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let local_port = u16::try_from(service.localport)
        .ok()
        .filter(|port| *port != 0)
        .context("本地服务端口非法")?;
    let local_addr = SocketAddr::new(local_ip, local_port);
    let requested_port = u16::try_from(service.remoteport).unwrap_or(0);
    // 自定义域名在服务端必须唯一：先查冲突，再建入口（与远端发布一致）。
    let domains: Vec<String> = service
        .custom_domains
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect();
    let conflicts = service_manager
        .custom_domain_conflicts(own_peer_id, &service.id, &domains)
        .await;
    if !conflicts.is_empty() {
        anyhow::bail!("自定义域名已被其它发布占用: {}", conflicts.join(", "));
    }

    // 与真正 Server 节点完全一致的裁决：协议、HTTP/HTTPS 入口、黑名单。
    match service_manager
        .handle_publish_request(
            own_peer_id,
            &service.id,
            &service.name,
            proto,
            requested_port,
        )
        .await
    {
        PublishAction::Accept { .. } => {}
        PublishAction::Reject { reason, .. } => anyhow::bail!("{reason}"),
    }

    // 入口端口候选：HTTP/HTTPS 的泛域名入口只回环到本机，绑定 127.0.0.1
    // 随机端口；TCP/UDP 优先复用上次分配的端口，其次按 Server 端口段轮询。
    let candidates = if web {
        vec![0]
    } else {
        service_manager
            .publish_port_candidates(requested_port)
            .await
    };
    let (entry_port, shutdown, cname) = if proto == "udp" {
        let (port, shutdown) = start_udp_entry(service, &candidates, local_addr, bandwidth).await?;
        (port, shutdown, None)
    } else {
        start_tcp_entry(
            service,
            web,
            &candidates,
            local_addr,
            policy,
            bandwidth,
            service_manager,
            own_peer_id,
        )
        .await?
    };

    if web {
        let Some(cname) = cname else {
            shutdown.notify_waiters();
            anyhow::bail!("分配泛域名短码失败");
        };
        let domain = service_manager.http_domain();
        let web_port = service_manager.public_port_for(proto);
        service_manager
            .set_publish_web_route(&service.id, &cname, &domain, web_port)
            .await;
    }

    service_manager
        .mark_publish_connected(&service.id, entry_port)
        .await;
    info!(
        service_id = %service.id,
        proto,
        local = %local_addr,
        entry = entry_port,
        web,
        "发布到本机：本地端口转发入口已就绪（不经过 P2P 通道）"
    );
    Ok(SelfPublishHandle {
        id: service.id.clone(),
        proto: service.proto.clone(),
        localaddr: service.localaddr.clone(),
        localport: service.localport,
        entry_port,
        domains: service.custom_domains.clone(),
        shutdown,
    })
}

/// TCP / HTTP(S) 本地入口：监听入口端口，通过进程内桥接转发到本地服务。
/// 返回 (实际入口端口, 关闭句柄, Web 发布短码)。
#[allow(clippy::too_many_arguments)]
async fn start_tcp_entry(
    service: &PublishService,
    web: bool,
    candidates: &[u16],
    local_addr: SocketAddr,
    policy: &Arc<PolicyManager>,
    bandwidth: &Arc<BandwidthTracker>,
    service_manager: &ServiceManager,
    own_peer_id: &str,
) -> anyhow::Result<(u16, Arc<tokio::sync::Notify>, Option<String>)> {
    // 监听侧桥接产出 → 目标侧消费；目标侧桥接产出 → 监听侧回写。
    let (from_listener_tx, mut from_listener_rx) =
        mpsc::channel::<RoutedFrame>(LOCAL_BRIDGE_CAPACITY);
    let (from_target_tx, mut from_target_rx) = mpsc::channel::<RoutedFrame>(LOCAL_BRIDGE_CAPACITY);
    let listener_bridge = ProxyBridge::new(from_listener_tx);
    let target = Arc::new(
        TcpProxyTarget::new(0, ProxyBridge::new(from_target_tx)).with_policy(Arc::clone(policy)),
    );

    let mut last_error: Option<io::Error> = None;
    for candidate in candidates {
        let bind_ip = if web { "127.0.0.1" } else { "0.0.0.0" };
        let mut listener =
            match TcpProxyListener::bind((bind_ip, *candidate), 0, listener_bridge.clone()).await {
                Ok(listener) => listener,
                Err(error) => {
                    last_error = Some(error);
                    continue;
                }
            };
        let entry_port = listener
            .local_addr()
            .context("读取本地入口地址失败")?
            .port();
        listener.set_target_port(entry_port);
        let cname = if web {
            target.add_web_target(entry_port, local_addr).await;
            // 泛域名短码由本机（Server 侧）分配；失败就不能建入口，
            // 此时还没 spawn 任何任务，listener 随函数返回直接释放。
            let cname = service_manager
                .record_served_publish(
                    own_peer_id,
                    &service.id,
                    &service.name,
                    &service.proto,
                    entry_port,
                    &service.cname,
                    &service
                        .custom_domains
                        .split(',')
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                        .collect::<Vec<_>>(),
                )
                .await;
            let Some(cname) = cname else {
                anyhow::bail!("分配泛域名短码失败");
            };
            let warm = Arc::clone(&target);
            tokio::spawn(async move { warm.warm_web_target(entry_port, local_addr).await });
            Some(cname)
        } else {
            target.add_target(entry_port, local_addr).await;
            crate::wireguard::firewall::allow_publish_port(&service.proto, entry_port);
            None
        };

        let service_id = service.id.clone();
        let tracker = Arc::clone(bandwidth);
        let target_for_loop = Arc::clone(&target);
        tokio::spawn(async move {
            while let Some(routed) = from_listener_rx.recv().await {
                // 会话归属：本地服务的上行/下行字节记到发布服务名下。
                if let ProxyFrame::OpenSession { session_id, .. } = &routed.frame {
                    target_for_loop.bind_publish_session(
                        session_id,
                        ServiceKind::Publish,
                        service_id.clone(),
                        Some(Arc::clone(&tracker)),
                    );
                }
                if let Err(error) = target_for_loop.handle_frame(routed.frame).await {
                    warn!(%error, service_id = %service_id, "发布到本机：目标侧桥接结束");
                    break;
                }
                // 本地服务可能以远高于客户端的速度写入：每帧后把暂存全部交到
                // 有界的下游通道再读下一帧，形成端到端背压，避免 16MB 硬上限
                // 触发 ProxyOverflow 截断大文件下载。
                while target_for_loop.pending_overflow_bytes() > 0 {
                    target_for_loop.drain_overflow().await;
                    if target_for_loop.pending_overflow_bytes() > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                    }
                }
            }
        });
        let local_bridge = listener_bridge.clone();
        tokio::spawn(async move {
            while let Some(routed) = from_target_rx.recv().await {
                if let Err(error) = local_bridge.handle_frame(routed.frame).await {
                    warn!(%error, "发布到本机：本地侧桥接结束");
                    break;
                }
                while local_bridge.overflow_bytes() > 0 {
                    local_bridge.drain_overflow().await;
                    if local_bridge.overflow_bytes() > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                    }
                }
            }
        });
        let shutdown = listener.shutdown_handle();
        let log_id = service.id.clone();
        tokio::spawn(async move {
            if let Err(error) = listener.run().await {
                warn!(%error, service_id = %log_id, "发布到本机：本地入口监听结束");
            }
        });
        return Ok((entry_port, shutdown, cname));
    }
    Err(last_error
        .map(anyhow::Error::from)
        .unwrap_or_else(|| anyhow::anyhow!("没有可绑定的入口端口")))
}

/// UDP 本地入口：监听入口端口，通过进程内桥接转发到本地服务。
/// 返回 (实际入口端口, 关闭句柄)。
async fn start_udp_entry(
    service: &PublishService,
    candidates: &[u16],
    local_addr: SocketAddr,
    bandwidth: &Arc<BandwidthTracker>,
) -> anyhow::Result<(u16, Arc<tokio::sync::Notify>)> {
    let mut last_error: Option<io::Error> = None;
    for candidate in candidates {
        let (request_tx, mut request_rx) = mpsc::channel::<RoutedUdp>(LOCAL_UDP_CAPACITY);
        let (response_tx, mut response_rx) = mpsc::channel::<RoutedUdp>(LOCAL_UDP_CAPACITY);
        let mut listener =
            match UdpProxyListener::bind(("0.0.0.0", *candidate), 0, request_tx).await {
                Ok(listener) => listener,
                Err(error) => {
                    last_error = Some(error);
                    continue;
                }
            };
        let entry_port = listener
            .local_addr()
            .context("读取本地 UDP 入口地址失败")?
            .port();
        listener.set_remote_target_port(entry_port);
        // UDP 上行由监听器计、下行由目标计，两侧各记一次不会重复。
        listener.set_bandwidth(
            Some(Arc::clone(bandwidth)),
            Some((ServiceKind::Publish, service.id.clone())),
        );
        let listener = Arc::new(listener);
        let target = Arc::new(UdpProxyTarget::new(0, response_tx));
        target
            .add_publish_target(
                entry_port,
                local_addr,
                Some(Arc::clone(bandwidth)),
                Some((ServiceKind::Publish, service.id.clone())),
            )
            .await;
        crate::wireguard::firewall::allow_publish_port(&service.proto, entry_port);

        let request_target = Arc::clone(&target);
        tokio::spawn(async move {
            while let Some(routed) = request_rx.recv().await {
                if let Err(error) = request_target.handle_datagram(routed.packet).await {
                    warn!(%error, "发布到本机：UDP 请求转发结束");
                    break;
                }
            }
        });
        let response_listener = Arc::clone(&listener);
        tokio::spawn(async move {
            while let Some(routed) = response_rx.recv().await {
                if let Err(error) = response_listener.handle_datagram(routed.packet).await {
                    warn!(%error, "发布到本机：UDP 响应回写结束");
                    break;
                }
            }
        });
        let cleanup_target = Arc::clone(&target);
        tokio::spawn(async move { cleanup_target.run_cleanup_loop().await });

        let shutdown = listener.shutdown_handle();
        let log_id = service.id.clone();
        tokio::spawn(async move {
            if let Err(error) = listener.run().await {
                warn!(%error, service_id = %log_id, "发布到本机：UDP 本地入口监听结束");
            }
        });
        return Ok((entry_port, shutdown));
    }
    Err(last_error
        .map(anyhow::Error::from)
        .unwrap_or_else(|| anyhow::anyhow!("没有可绑定的 UDP 入口端口")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{service_state, Database, PublishService};
    use common::UserPolicy;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream, UdpSocket};

    const SELF_PEER: &str = "self-peer";

    async fn manager() -> ServiceManager {
        let manager = ServiceManager::new(Database::init(":memory:").await.expect("内存库"))
            .await
            .expect("管理器");
        manager.set_own_peer_id(SELF_PEER);
        manager.set_server_node_enabled(true);
        manager
    }

    fn policy() -> Arc<PolicyManager> {
        Arc::new(PolicyManager::new(UserPolicy {
            max_connections: 100,
            max_publish_ports: 0,
            rate_limit_kbps: None,
            relays: Vec::new(),
            stuns: Vec::new(),
        }))
    }

    fn service(proto: &str, localport: u16) -> PublishService {
        PublishService {
            id: format!("pub-{proto}"),
            name: format!("self-{proto}"),
            proto: proto.to_owned(),
            localaddr: "127.0.0.1".to_owned(),
            localport: i64::from(localport),
            remotepeerid: SELF_PEER.to_owned(),
            remoteport: 0,
            state: service_state::DISCONNECTED.to_owned(),
            disabled: 0,
            last_error: String::new(),
            updated_at: 0,
            cname: String::new(),
            domain: String::new(),
            web_port: 0,
            custom_domains: String::new(),
        }
    }

    async fn reconcile(
        publisher: &mut SelfPublisher,
        manager: &ServiceManager,
        tracker: &Arc<BandwidthTracker>,
    ) {
        let services = manager.publish_services().await;
        publisher
            .reconcile(&services, SELF_PEER, manager, &policy(), tracker)
            .await;
    }

    /// TCP：发布到本机 = 本地端口转发，入口端口直接回源本地服务。
    #[tokio::test]
    async fn tcp_self_publish_forwards_locally() -> io::Result<()> {
        let echo = TcpListener::bind("127.0.0.1:0").await?;
        let echo_port = echo.local_addr()?.port();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = echo.accept().await {
                let mut buf = [0_u8; 64];
                let read = socket.read(&mut buf).await.unwrap_or(0);
                let _ = socket.write_all(&buf[..read]).await;
            }
        });

        let manager = manager().await;
        let id = manager
            .add_publish_service(service("tcp", echo_port))
            .await
            .expect("发布到本机应放行");
        let mut publisher = SelfPublisher::new();
        let tracker = Arc::new(BandwidthTracker::new());
        reconcile(&mut publisher, &manager, &tracker).await;

        let record = manager.publish_service(&id).await.expect("记录仍在");
        assert_eq!(record.state, service_state::CONNECTED, "应已连接");
        let entry = u16::try_from(record.remoteport).expect("入口端口");

        let mut client = TcpStream::connect(("127.0.0.1", entry)).await?;
        client.write_all(b"hello-self").await?;
        let mut response = [0_u8; 32];
        let read = tokio::time::timeout(Duration::from_secs(3), client.read(&mut response))
            .await
            .expect("转发超时")?;
        assert_eq!(&response[..read], b"hello-self");

        // 停止发布：本地入口随之关闭。
        manager.set_publish_enabled(&id, false).await.expect("停止");
        reconcile(&mut publisher, &manager, &tracker).await;
        assert_eq!(
            manager.publish_service(&id).await.expect("记录仍在").state,
            service_state::DISCONNECTED
        );
        let addr = format!("127.0.0.1:{entry}");
        let mut released = false;
        for _ in 0..50 {
            if TcpStream::connect(&addr).await.is_err() {
                released = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(released, "停止后本地入口端口应已释放");
        Ok(())
    }

    /// UDP：发布到本机同样走进程内转发，请求/响应都不经 P2P。
    #[tokio::test]
    async fn udp_self_publish_forwards_locally() -> io::Result<()> {
        let echo = UdpSocket::bind("127.0.0.1:0").await?;
        let echo_port = echo.local_addr()?.port();
        tokio::spawn(async move {
            let mut buf = [0_u8; 64];
            if let Ok((read, source)) = echo.recv_from(&mut buf).await {
                let _ = echo.send_to(&buf[..read], source).await;
            }
        });

        let manager = manager().await;
        let id = manager
            .add_publish_service(service("udp", echo_port))
            .await
            .expect("发布到本机应放行");
        let mut publisher = SelfPublisher::new();
        let tracker = Arc::new(BandwidthTracker::new());
        reconcile(&mut publisher, &manager, &tracker).await;

        let record = manager.publish_service(&id).await.expect("记录仍在");
        assert_eq!(record.state, service_state::CONNECTED);
        let entry = u16::try_from(record.remoteport).expect("入口端口");

        let client = UdpSocket::bind("127.0.0.1:0").await?;
        client.send_to(b"udp-self", ("127.0.0.1", entry)).await?;
        let mut response = [0_u8; 64];
        let read = tokio::time::timeout(Duration::from_secs(3), client.recv(&mut response))
            .await
            .expect("UDP 转发超时")?;
        assert_eq!(&response[..read], b"udp-self");
        Ok(())
    }

    /// 服务器自己发布 HTTP 服务并选择自己作为服务器时，可以绑定服务器
    /// 域名下的自定义域名（拥有者可自行解析该域名的 DNS）。
    #[tokio::test]
    async fn http_self_publish_may_bind_custom_domain_under_server_domain() -> io::Result<()> {
        let backend = TcpListener::bind("127.0.0.1:0").await?;
        let backend_port = backend.local_addr()?.port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = backend.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0_u8; 1024];
                    let _ = socket.read(&mut buf).await;
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nselfok",
                        )
                        .await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        let manager = manager().await;
        manager.set_http_publish_enabled(true);
        manager.set_http_domain("signal-gm.example.com");
        manager.set_server_domain("signal-gm.example.com");
        let mut svc = service("http", backend_port);
        svc.custom_domains = "self.signal-gm.example.com".to_owned();
        svc.domain = "signal-gm.example.com".to_owned();
        let id = manager
            .add_publish_service(svc)
            .await
            .expect("服务器自己发布到本机应放行");
        let mut publisher = SelfPublisher::new();
        let tracker = Arc::new(BandwidthTracker::new());
        reconcile(&mut publisher, &manager, &tracker).await;

        let record = manager.publish_service(&id).await.expect("记录仍在");
        assert_eq!(record.state, service_state::CONNECTED, "应已连接");
        let entry = u16::try_from(record.remoteport).expect("回环入口端口");
        let backend_port = manager
            .custom_backend("self.signal-gm.example.com")
            .await
            .expect("自定义域名应登记到回环入口");
        assert_eq!(backend_port, entry);
        Ok(())
    }

    /// HTTP：发布到本机登记泛域名短码，本机泛域名入口回源到本地服务。
    #[tokio::test]
    async fn http_self_publish_registers_wildcard_route() -> io::Result<()> {
        let backend = TcpListener::bind("127.0.0.1:0").await?;
        let backend_port = backend.local_addr()?.port();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = backend.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buf = [0_u8; 1024];
                    // 第一次连接是 TLS 探测：读一点就回明文，握手自然失败；
                    // 第二次才是真正的 HTTP 请求。
                    let _ = tokio::time::timeout(Duration::from_millis(300), socket.read(&mut buf))
                        .await;
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nhello-web!",
                        )
                        .await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        let manager = manager().await;
        manager.set_http_publish_enabled(true);
        manager.set_http_domain("example.com");
        let id = manager
            .add_publish_service(service("http", backend_port))
            .await
            .expect("HTTP 发布到本机应放行");
        let mut publisher = SelfPublisher::new();
        let tracker = Arc::new(BandwidthTracker::new());
        reconcile(&mut publisher, &manager, &tracker).await;

        let record = manager.publish_service(&id).await.expect("记录仍在");
        assert_eq!(record.state, service_state::CONNECTED);
        assert!(!record.cname.is_empty(), "应分配泛域名短码");
        assert_eq!(record.domain, "example.com");
        let entry = u16::try_from(record.remoteport).expect("回环入口端口");
        assert_eq!(
            manager.http_backend(&record.cname).await,
            Some(entry),
            "泛域名短码应回源到本地入口"
        );

        let mut client = TcpStream::connect(("127.0.0.1", entry)).await?;
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: self.example.com\r\nConnection: close\r\n\r\n")
            .await?;
        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut response))
            .await
            .expect("HTTP 转发超时")?;
        let text = String::from_utf8_lossy(&response);
        assert!(text.contains("hello-web!"), "应拿到本地服务的响应: {text}");
        Ok(())
    }
}
