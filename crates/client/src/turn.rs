//! Coturn TURN Allocate / Refresh 客户端封装。

use portable_atomic::AtomicU64;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    env, fs, io,
    net::{IpAddr, SocketAddr},
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use bytes::BytesMut;
use common::RelayServer;
use rtc_shared::{TransportContext, TransportMessage, TransportProtocol};
use rtc_turn::client::{Client, ClientConfig, Event};
use rustls_pki_types::ServerName;
use sansio::Protocol;
use str0m::Candidate;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{sleep, timeout},
};
use tokio_rustls::{
    rustls::{ClientConfig as TlsClientConfig, RootCertStore},
    TlsConnector,
};
use tracing::{debug, info, warn};

/// 出站排队上限，防止对端无权限时无界增长。
const MAX_PENDING_SENDS: usize = 256;
/// 同一对端补发 CreatePermission 的最大次数。
const MAX_SEND_ATTEMPTS: u8 = 5;
/// CreatePermission 连续失败多少次后放弃中终权限申请（成功一次即清零）。
const MAX_PERMISSION_FAILURES: u32 = 3;
/// 权限申请失败后的首次退避时长，之后逐次翻倍。
const PERMISSION_BACKOFF_BASE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnWireMode {
    Udp,
    Tcp,
    Tls,
}

#[derive(Debug, Clone)]
pub struct TurnPacket {
    pub peer_addr: SocketAddr,
    /// TURN Send/Data 指示里解包出的原始 UDP 载荷，可直接喂给 str0m。
    pub data: Vec<u8>,
}

pub struct TurnClient {
    pub local_addr: SocketAddr,
    pub turn_server_addr: SocketAddr,
    pub wire_mode: TurnWireMode,
    pub relayed_addr: SocketAddr,
    pub relayed_candidate: Candidate,
    out_tx: mpsc::Sender<TurnPacket>,
    in_rx: mpsc::Receiver<TurnPacket>,
    close_tx: oneshot::Sender<()>,
    driver_task: Option<JoinHandle<Result<()>>>,
    refresh_count: Arc<AtomicU64>,
}

impl TurnClient {
    /// 已成功发出的 Refresh 心跳次数，供上层/测试确认保活在跑。
    pub fn refresh_count(&self) -> u64 {
        self.refresh_count.load(Ordering::Relaxed)
    }

    /// 控制连接是否已经失效（发送队列关闭或驱动任务已结束）。
    pub fn is_finished(&self) -> bool {
        self.out_tx.is_closed()
            || self
                .driver_task
                .as_ref()
                .is_some_and(|task| task.is_finished())
    }

    /// 连接 Coturn，完成 Digest Auth/Allocate，启动后台 Refresh 60 秒循环。
    pub async fn connect(relay: &RelayServer, local_addr: SocketAddr) -> Result<Self> {
        // 心跳周期默认 60 秒；测试可用 TAROMESH_TURN_REFRESH_SECS 调小以便观察。
        let refresh_interval = env::var("TAROMESH_TURN_REFRESH_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|secs| *secs > 0)
            .map(Duration::from_secs)
            .unwrap_or(Duration::from_secs(60));
        Self::connect_with_refresh(relay, local_addr, refresh_interval).await
    }

    /// 与 [`connect`](Self::connect) 相同，但可指定 Refresh 心跳周期。
    pub async fn connect_with_refresh(
        relay: &RelayServer,
        local_addr: SocketAddr,
        refresh_interval: Duration,
    ) -> Result<Self> {
        let parsed = ParsedTurnUrl::new(relay)?;
        // 双栈域名（如 gz.nodedock.net 同时有 AAAA/A）解析顺序不定；公网 TURN 通常
        let turn_server_addr = prefer_ipv4(
            tokio::net::lookup_host((parsed.host.as_str(), parsed.port))
                .await
                .with_context(|| format!("解析 TURN 地址失败: {}:{}", parsed.host, parsed.port))?,
        )
        .context("无法解析 TURN 服务器地址")?;
        let (control, control_local_addr) =
            connect_control(&parsed, local_addr, turn_server_addr).await?;

        let client_config = ClientConfig {
            stun_serv_addr: turn_server_addr.to_string(),
            turn_serv_addr: turn_server_addr.to_string(),
            local_addr: control_local_addr,
            // TURN 分配是 UDP 中继；Client over TCP/TLS 时仍请求 UDP relay。
            transport_protocol: TransportProtocol::UDP,
            username: parsed.username,
            password: parsed.password,
            realm: parsed.realm.unwrap_or_default(),
            software: "taromesh/0.1".to_owned(),
            rto_in_ms: 0,
        };
        let mut client = Client::new(client_config)?;
        let _allocation_tid = client.allocate()?;
        let (allocated_tx, allocated_rx) = oneshot::channel();
        // QUIC-over-TURN 也复用这个队列：QUIC 在 30MB/s 下每 ~1200 字节一个
        let (out_tx, out_rx) = mpsc::channel::<TurnPacket>(4096);
        let (in_tx, in_rx) = mpsc::channel::<TurnPacket>(128);
        let (close_tx, close_rx) = oneshot::channel::<()>();
        let refresh_count = Arc::new(AtomicU64::new(0));

        let driver = TurnActor {
            client,
            control,
            out_rx,
            in_tx,
            allocated_tx: Some(allocated_tx),
            close_rx,
            relayed_addr: None,
            awaiting_permission: HashSet::new(),
            pending_sends: VecDeque::new(),
            deferred: VecDeque::new(),
            send_attempts: HashMap::new(),
            backoff: PermissionBackoff::new(),
            rejected_peers: HashSet::new(),
            denied_by_server: HashSet::new(),
            refresh_interval,
            refresh_count: refresh_count.clone(),
            // TLS 在 TURN 层按 TCP 语义处理（TransportProtocol 无 TLS 变体）。
            transport_protocol: match parsed.wire_mode {
                TurnWireMode::Udp => TransportProtocol::UDP,
                TurnWireMode::Tcp | TurnWireMode::Tls => TransportProtocol::TCP,
            },
        };
        let driver_task = tokio::spawn(async move { driver.run().await });
        let relayed_addr = match allocated_rx.await {
            Ok(result) => result.context("TURN Allocate 响应处理失败")?,
            Err(_) => {
                // driver task 先退出了：把它的真实错误带出来，而不是笼统的
                let driver_result = driver_task.await.context("TURN driver task panic")?;
                return Err(match driver_result {
                    Err(error) => error.context("TURN Allocate task 提前退出"),
                    Ok(()) => anyhow::anyhow!("TURN Allocate task 在收到分配结果前结束"),
                });
            }
        };

        // Candidate::relayed(addr, local, proto):
        let relayed_candidate = Candidate::relayed(relayed_addr, control_local_addr, "udp")
            .map_err(|error| anyhow::anyhow!("无法构造 Relay ICE 候选: {error}"))?;
        Ok(Self {
            local_addr: control_local_addr,
            turn_server_addr,
            wire_mode: parsed.wire_mode,
            relayed_addr,
            relayed_candidate,
            out_tx,
            in_rx,
            close_tx,
            driver_task: Some(driver_task),
            refresh_count,
        })
    }

    pub fn send_to(&self, peer_addr: SocketAddr, data: impl Into<Vec<u8>>) -> Result<()> {
        self.out_tx
            .try_send(TurnPacket {
                peer_addr,
                data: data.into(),
            })
            .context("TURN 发送队列已满或关闭")
    }

    /// 复制一份发送队列句柄：QUIC-over-TURN 的抽象 socket 用它在**同一分配**
    pub fn packet_sender(&self) -> mpsc::Sender<TurnPacket> {
        self.out_tx.clone()
    }

    pub async fn recv(&mut self) -> Option<TurnPacket> {
        self.in_rx.recv().await
    }

    /// 移出入站接收端，供主循环把它接进按 Peer 打标的转发任务。
    pub fn take_inbound(&mut self) -> mpsc::Receiver<TurnPacket> {
        let (_dead_tx, dead_rx) = mpsc::channel(1);
        std::mem::replace(&mut self.in_rx, dead_rx)
    }

    pub async fn close(mut self) -> Result<()> {
        let _ = self.close_tx.send(());
        if let Some(task) = self.driver_task.take() {
            match task.await {
                Ok(result) => result,
                Err(error) => Err(error.into()),
            }
        } else {
            Ok(())
        }
    }
}

/// 解析中继 URL，返回可用于选路探测的服务器地址（仅 IPv4）。
pub fn resolve_relay_host(relay: &RelayServer) -> Option<SocketAddr> {
    let parsed = ParsedTurnUrl::new(relay).ok()?;
    std::net::ToSocketAddrs::to_socket_addrs(&(parsed.host.as_str(), parsed.port))
        .ok()?
        .find(|addr| addr.is_ipv4())
}

/// 在 DNS 解析结果中**优先选 IPv4**（没有 IPv4 时才用 IPv6）。
fn prefer_ipv4(iter: impl Iterator<Item = SocketAddr>) -> Option<SocketAddr> {
    let mut fallback_v6 = None;
    for addr in iter {
        if addr.is_ipv4() {
            return Some(addr);
        }
        if fallback_v6.is_none() {
            fallback_v6 = Some(addr);
        }
    }
    fallback_v6
}

#[cfg(test)]
mod prefer_ipv4_tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr as Sa};

    fn v4() -> Sa {
        Sa::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 3478)
    }
    fn v6() -> Sa {
        Sa::new(std::net::IpAddr::V6(Ipv6Addr::LOCALHOST), 3478)
    }

    #[test]
    fn prefers_ipv4_regardless_of_dns_order() {
        assert_eq!(prefer_ipv4(vec![v6(), v4()].into_iter()), Some(v4()));
        assert_eq!(prefer_ipv4(vec![v4(), v6()].into_iter()), Some(v4()));
    }

    /// 只有 IPv6 / 空时：退而取 IPv6 / 返回 None。
    #[test]
    fn falls_back_to_ipv6_or_none() {
        assert_eq!(prefer_ipv4(vec![v6()].into_iter()), Some(v6()));
        assert_eq!(prefer_ipv4(Vec::<Sa>::new().into_iter()), None);
    }
}

/// 单个中继 Allocate 的时间预算。
pub const TURN_ALLOCATE_TIMEOUT: Duration = Duration::from_secs(2);

/// 覆盖策略下发的 TURN 列表所用的环境变量名。
pub const RELAY_OVERRIDE_ENV: &str = "TAROMESH_TURN_LIST";

/// 按 `TAROMESH_TURN_LIST` 覆盖服务器下发的中继列表（测试用）。
pub fn relay_override_from_env() -> Option<Vec<RelayServer>> {
    let raw = match env::var(RELAY_OVERRIDE_ENV) {
        Ok(value) => value,
        Err(_) => return None,
    };
    let parsed = parse_relay_override(&raw);
    if parsed.is_empty() {
        warn!(
            env = RELAY_OVERRIDE_ENV,
            raw = %raw,
            "未解析出任何可用条目，忽略该覆盖并沿用服务器下发的中继列表"
        );
        return None;
    }
    info!(
        env = RELAY_OVERRIDE_ENV,
        count = parsed.len(),
        "已用环境变量覆盖服务器下发的中继列表"
    );
    Some(parsed)
}

/// [`relay_override_from_env`] 的纯函数部分，让单测不必改动全局环境变量
fn parse_relay_override(raw: &str) -> Vec<RelayServer> {
    let password_from_env = env::var("TAROMESH_TURN_PASSWORD").ok();
    raw.split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| {
            let mut parts = entry.split('|');
            let url = parts.next()?.trim().to_owned();
            let username = parts.next().unwrap_or_default().trim().to_owned();
            // 凭据优先级：条目第三段 > TAROMESH_TURN_PASSWORD > URL userinfo。
            let credential = parts
                .next()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    // `turn:user:pass@host:port` 形式由解析器在 TurnClient 内部
                    password_from_env.clone()
                })
                .unwrap_or_default();
            if !url.starts_with("turn:") && !url.starts_with("turns:") {
                warn!(entry, "中继覆盖条目必须以 turn:/turns: 开头，已跳过");
                return None;
            }
            if username.is_empty() {
                warn!(entry, "中继覆盖条目缺少用户名，已跳过");
                return None;
            }
            Some(RelayServer {
                url,
                username,
                credential,
            })
        })
        .collect()
}

/// 依次尝试策略里的中继，返回第一个 Allocate 成功的客户端。
pub async fn connect_first_working(
    relays: &[RelayServer],
    local_addr: SocketAddr,
    per_relay_timeout: Duration,
) -> Option<TurnClient> {
    for (index, relay) in relays.iter().enumerate() {
        match timeout(per_relay_timeout, TurnClient::connect(relay, local_addr)).await {
            Ok(Ok(client)) => {
                info!(
                    index,
                    server = %client.turn_server_addr,
                    mode = ?client.wire_mode,
                    relayed = %client.relayed_addr,
                    "TURN Allocate 成功"
                );
                return Some(client);
            }
            // 用 `{:#}` 展开 anyhow 整条链：`%error` 只打最外层 context，
            Ok(Err(error)) => warn!(
                index,
                relay = %relay.url,
                error = %format!("{error:#}"),
                "该 TURN 中继不可用，尝试下一个"
            ),
            Err(_) => warn!(
                index,
                relay = %relay.url,
                timeout = ?per_relay_timeout,
                "该 TURN 中继 Allocate 超时，尝试下一个"
            ),
        }
    }

    if relays.is_empty() {
        debug!("策略未配置 TURN 中继，仅依赖直连候选者");
    } else {
        warn!(
            tried = relays.len(),
            "所有 TURN 中继均不可用，将仅依赖直连候选者"
        );
    }
    None
}

#[derive(Debug)]
struct ParsedTurnUrl {
    username: String,
    password: String,
    host: String,
    port: u16,
    wire_mode: TurnWireMode,
    realm: Option<String>,
}

impl ParsedTurnUrl {
    fn new(relay: &RelayServer) -> Result<Self> {
        let rest = relay.url.trim();
        let (secure, rest) = if let Some(r) = rest.strip_prefix("turns://") {
            (true, r)
        } else if let Some(r) = rest.strip_prefix("turn://") {
            (false, r)
        } else if let Some(r) = rest.strip_prefix("turns:") {
            (true, r)
        } else if let Some(r) = rest.strip_prefix("turn:") {
            (false, r)
        } else {
            bail!("TURN URL 必须以 turn:/turn:// 或 turns:/turns:// 开头");
        };

        let (authority, query) = match rest.split_once('?') {
            Some((authority, query)) => (authority, Some(query)),
            None => (rest, None),
        };
        let (url_credentials, authority) = authority
            .split_once('@')
            .map(|(credentials, authority)| (Some(credentials), authority))
            .unwrap_or((None, authority));
        let (url_username, url_password) = match url_credentials {
            Some(credentials) => match credentials.split_once(':') {
                Some((username, password)) => {
                    (Some(username.to_owned()), Some(password.to_owned()))
                }
                None => bail!("TURN URL 中的凭据必须是 username:password@host"),
            },
            None => (None, None),
        };

        let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
            let (host, rest) = rest.split_once(']').context("IPv6 TURN 地址缺少 ]")?;
            let port = rest
                .strip_prefix(':')
                .map(str::parse)
                .transpose()
                .context("TURN URL 端口无效")?;
            (format!("[{host}]"), port)
        } else {
            match authority.rsplit_once(':') {
                Some((host, port)) => (
                    host.to_owned(),
                    Some(port.parse().context("TURN URL 端口无效")?),
                ),
                None => (authority.to_owned(), None),
            }
        };
        let port = port.unwrap_or(if secure { 443 } else { 3478 });

        // 解析 query 中的 transport / realm 参数。
        let mut wants_tcp = secure;
        let mut wants_dtls = false;
        let mut transport = None;
        let mut realm = None;
        if let Some(query) = query {
            for pair in query.split('&') {
                match pair.split_once('=') {
                    Some(("transport", value)) => transport = Some(value.to_owned()),
                    Some(("realm", value)) => realm = Some(value.to_owned()),
                    _ => {}
                }
            }
        }

        if let Some(transport) = transport {
            match transport.as_str() {
                "tcp" => wants_tcp = true,
                "udp" => {
                    // turns: 但显式声明 udp：这是 DTLS/UDP，当前不支持。
                    wants_dtls = secure;
                    wants_tcp = false;
                }
                _ => bail!("TURN URL 不支持的 transport: {transport}"),
            }
        }

        let wire_mode = match (secure, wants_dtls, wants_tcp) {
            (false, false, false) => TurnWireMode::Udp,
            (false, false, true) => TurnWireMode::Tcp,
            (true, false, _) => TurnWireMode::Tls,
            (_, true, _) => bail!("暂不支持 DTLS over UDP"),
        };

        Ok(Self {
            username: url_username.unwrap_or_else(|| relay.username.clone()),
            password: url_password.unwrap_or_else(|| relay.credential.clone()),
            host,
            port,
            wire_mode,
            realm,
        })
    }
}

async fn connect_control(
    parsed: &ParsedTurnUrl,
    local_addr: SocketAddr,
    turn_server_addr: SocketAddr,
) -> Result<(ControlChannel, SocketAddr)> {
    match parsed.wire_mode {
        TurnWireMode::Udp => {
            let socket = UdpSocket::bind(local_addr).await?;
            let mut local = socket.local_addr()?;
            // 绑定到 `0.0.0.0:0` 时 `local_addr()` 仍是未指定地址，不能作为
            if local.ip().is_unspecified() {
                if let Ok(probe) = UdpSocket::bind("0.0.0.0:0").await {
                    if probe.connect(turn_server_addr).await.is_ok() {
                        if let Ok(src) = probe.local_addr() {
                            if !src.ip().is_unspecified() {
                                local = src;
                            }
                        }
                    }
                }
            }
            let (rx_tx, rx_rx) = mpsc::channel(64);
            let socket = Arc::new(socket);
            let reader_socket = socket.clone();
            tokio::spawn(async move {
                let mut buffer = vec![0_u8; 65536];
                loop {
                    match reader_socket.recv_from(&mut buffer).await {
                        Ok((length, peer_addr)) => {
                            if rx_tx
                                .send(ControlPacket {
                                    peer_addr,
                                    data: buffer[..length].to_vec(),
                                })
                                .await
                                .is_err()
                            {
                                return; // 上层已停止消费
                            }
                        }
                        // Windows 上发往不可达对端会由 ICMP 反灌出
                        Err(error) if crate::is_transient_io_error(&error) => {
                            warn!(%error, "TURN UDP 读取遇到瞬时错误，跳过");
                            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        }
                        Err(error) => {
                            warn!(%error, "TURN UDP 控制连接读取终止");
                            return;
                        }
                    }
                }
            });
            Ok((
                ControlChannel {
                    writer: ControlWriter::Udp { socket },
                    reader: None,
                    packet_rx: rx_rx,
                    local_addr: local,
                },
                local,
            ))
        }
        TurnWireMode::Tcp => {
            let stream = connect_tcp_from(local_addr, turn_server_addr).await?;
            let local_addr = stream.local_addr()?;
            let (packet_tx, packet_rx) = mpsc::channel(64);
            let (read, write) = tokio::io::split(stream);
            tokio::spawn(async move {
                read_tcp_frames(read, packet_tx).await;
            });
            Ok((
                ControlChannel {
                    writer: ControlWriter::Tcp(write),
                    reader: None,
                    packet_rx,
                    local_addr,
                },
                local_addr,
            ))
        }
        TurnWireMode::Tls => {
            let (stream, local_addr) =
                connect_tls_from(&parsed.host, local_addr, turn_server_addr).await?;
            let (packet_tx, packet_rx) = mpsc::channel(64);
            let (read, write) = tokio::io::split(stream);
            tokio::spawn(async move {
                read_tls_frames(read, packet_tx).await;
            });
            Ok((
                ControlChannel {
                    writer: ControlWriter::Tls(write),
                    reader: None,
                    packet_rx,
                    local_addr,
                },
                local_addr,
            ))
        }
    }
}

#[derive(Debug)]
struct ControlPacket {
    peer_addr: SocketAddr,
    data: Vec<u8>,
}

struct ControlChannel {
    writer: ControlWriter,
    #[allow(dead_code)]
    reader: Option<()>,
    packet_rx: mpsc::Receiver<ControlPacket>,
    local_addr: SocketAddr,
}

impl ControlChannel {
    async fn send(&mut self, packet: &[u8], destination: SocketAddr) -> Result<()> {
        self.writer.send(packet, destination).await
    }

    async fn recv(&mut self) -> Option<ControlPacket> {
        self.packet_rx.recv().await
    }
}

enum ControlWriter {
    Udp { socket: Arc<UdpSocket> },
    Tcp(tokio::io::WriteHalf<TcpStream>),
    Tls(tokio::io::WriteHalf<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl ControlWriter {
    async fn send(&mut self, packet: &[u8], destination: SocketAddr) -> Result<()> {
        match self {
            Self::Udp { socket } => {
                match socket.send_to(packet, destination).await {
                    Ok(_) => {}
                    // ICMP 回灌会让下一发 send_to 报 WSAECONNRESET：跳过即可，
                    Err(error) if crate::is_transient_io_error(&error) => {
                        warn!(%error, %destination, "TURN UDP 发送遇到瞬时错误，跳过本包");
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            // TURN over TCP/TLS（RFC 8656 §传输层）：STUN 报文直接发送，
            Self::Tcp(writer) => {
                writer.write_all(packet).await?;
                writer.flush().await?;
            }
            Self::Tls(writer) => {
                writer.write_all(packet).await?;
                writer.flush().await?;
            }
        }
        Ok(())
    }
}

struct TurnActor {
    client: Client,
    control: ControlChannel,
    out_rx: mpsc::Receiver<TurnPacket>,
    in_tx: mpsc::Sender<TurnPacket>,
    allocated_tx: Option<oneshot::Sender<Result<SocketAddr>>>,
    close_rx: oneshot::Receiver<()>,
    relayed_addr: Option<SocketAddr>,
    /// CreatePermission 尚未确认的对端；这些对端的数据先排队，不能直接 send_to。
    awaiting_permission: HashSet<SocketAddr>,
    /// 等待权限确认后补发的数据（保持顺序）。
    pending_sends: VecDeque<TurnPacket>,
    /// Allocate 尚未建立时暂存的首批数据，Allocate 成功后按原序补发。
    deferred: VecDeque<TurnPacket>,
    /// 控制连接的实际传输类型。读回的报文必须按真实类型交给 rtc-turn：
    transport_protocol: TransportProtocol,
    /// 每个对端的补发次数，避免权限一直不成功时无限重试。
    send_attempts: HashMap<SocketAddr, u8>,
    /// CreatePermission 失败后的退避/放弃策略。
    backoff: PermissionBackoff,
    /// 已经因为"回环/保留地址"告警过的对端，保证每个地址只 warn 一次。
    rejected_peers: HashSet<SocketAddr>,
    /// 服务器明确以 443（Peer Address Family Mismatch）拒绝过的对端。
    denied_by_server: HashSet<SocketAddr>,
    /// Refresh 心跳周期，默认 60 秒。
    refresh_interval: Duration,
    /// 已发出的 Refresh 次数。
    refresh_count: Arc<AtomicU64>,
}

/// CreatePermission 连续失败后的指数退避与"彻底放弃"策略。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PermissionBackoff {
    /// 连续失败次数；收到一次成功即清零。
    failures: u32,
    /// 下一次允许发起 CreatePermission 的时刻。
    retry_at: Option<Instant>,
    /// 已放弃：中继路径不可用，只依赖直连候选者。
    given_up: bool,
}

impl PermissionBackoff {
    fn new() -> Self {
        Self::default()
    }

    /// 连续失败次数，供日志输出。
    fn failures(&self) -> u32 {
        self.failures
    }

    /// 是否已彻底放弃申请中终权限。
    fn given_up(&self) -> bool {
        self.given_up
    }

    /// 下一次允许重试的时刻；`None` 表示没有待到期的退避。
    fn retry_at(&self) -> Option<Instant> {
        self.retry_at
    }

    /// `now` 时刻是否可以发起新的 CreatePermission。
    fn ready_at(&self, now: Instant) -> bool {
        if self.given_up {
            return false;
        }
        self.retry_at.is_none_or(|at| now >= at)
    }

    /// 记录一次失败：指数退避；达到上限后放弃。
    fn register_failure(&mut self, now: Instant) -> Option<Duration> {
        if self.given_up {
            return None;
        }
        self.failures = self.failures.saturating_add(1);
        if self.failures >= MAX_PERMISSION_FAILURES {
            self.given_up = true;
            self.retry_at = None;
            return None;
        }
        let delay = PERMISSION_BACKOFF_BASE * 2_u32.pow(self.failures.saturating_sub(1));
        self.retry_at = Some(now + delay);
        Some(delay)
    }

    /// 收到一次成功后解除退避，后续失败重新计数。
    fn reset(&mut self) {
        self.failures = 0;
        self.retry_at = None;
    }
}

/// 该对端地址是否可以作为 CreatePermission 的目标上报给 Coturn。
fn is_permission_peer(addr: SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(ip) => {
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_link_local()
                && !ip.is_multicast()
                && !ip.is_broadcast()
        }
        IpAddr::V6(ip) => {
            let segments = ip.segments();
            // 手算而非用 `is_unicast_link_local()`：避免绑死工具链版本。
            let link_local = segments[0] & 0xffc0 == 0xfe80;
            !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast() && !link_local
        }
    }
}

/// 结合本端中继部署形态，判断该对端此刻能否进入 CreatePermission 流程。
fn permission_peer_allowed(relay: Option<SocketAddr>, peer: SocketAddr) -> bool {
    if peer.ip().is_loopback() {
        return relay.is_some_and(|relay| relay.ip().is_loopback());
    }
    is_permission_peer(peer)
}

impl TurnActor {
    /// 把出站数据交给 Relay；若该对端还没有权限，先发 CreatePermission 并排队。
    fn enqueue_relay(&mut self, packet: TurnPacket) -> Result<()> {
        // 先拒掉才能保证 CreatePermission 只对着真实对端的 Srflx/Relay/Host 发。
        if !permission_peer_allowed(self.relayed_addr, packet.peer_addr) {
            if self.rejected_peers.insert(packet.peer_addr) {
                // 每个非法地址只告警一次，避免按发包速率刷屏。
                warn!(peer = %packet.peer_addr, "拒绝为回环/保留地址申请 TURN 权限，丢弃出站数据");
            } else {
                debug!(peer = %packet.peer_addr, "丢弃发往回环/保留地址的 TURN 出站数据");
            }
            return Ok(());
        }
        // 服务器已明确拒绝该对端（443）：不要再为它排队/申请权限。
        if self.denied_by_server.contains(&packet.peer_addr) {
            debug!(peer = %packet.peer_addr, "该对端被 TURN 服务器拒绝，丢弃出站数据");
            return Ok(());
        }
        // 权限已放弃时不再入队，否则每个包都会触发一次申请/丢弃日志。
        if self.backoff.given_up() {
            debug!(peer = %packet.peer_addr, "TURN 中终权限已放弃，丢弃出站数据");
            return Ok(());
        }
        if self.pending_sends.len() >= MAX_PENDING_SENDS {
            warn!(peer = %packet.peer_addr, "TURN 待发队列已满，丢弃一包");
        } else {
            debug!(
                peer = %packet.peer_addr,
                bytes = packet.data.len(),
                queued = self.pending_sends.len() + 1,
                "TURN 数据进入待发队列"
            );
            self.pending_sends.push_back(packet);
        }
        self.kick_pending()
    }

    /// 尝试发送所有权限就绪的排队数据；对缺权限的对端发起 CreatePermission。
    fn kick_pending(&mut self) -> Result<()> {
        let Some(relayed) = self.relayed_addr else {
            return Ok(());
        };

        // 退避状态与具体对端无关，提到循环外算一次：循环里持有
        let now = Instant::now();
        let permission_ready = self.backoff.ready_at(now);
        let permissions_given_up = self.backoff.given_up();

        let mut index = 0;
        while index < self.pending_sends.len() {
            let peer = self.pending_sends[index].peer_addr;
            if self.awaiting_permission.contains(&peer) {
                index += 1;
                continue;
            }
            let data = self.pending_sends[index].data.clone();
            let mut relay = self.client.relay(relayed)?;
            match relay.send_to(&data, peer) {
                Ok(()) => {
                    debug!(%peer, bytes = data.len(), "TURN 已发送数据");
                    self.pending_sends.remove(index);
                    self.send_attempts.remove(&peer);
                }
                Err(_) => {
                    // 已放弃权限申请：已建立的权限仍能 send_to 成功，走到这里
                    if permissions_given_up {
                        debug!(%peer, "TURN 中终权限已放弃，丢弃经中继的数据");
                        self.pending_sends.remove(index);
                        self.send_attempts.remove(&peer);
                        continue;
                    }
                    // 退避期内不重复申请，数据留在队列里等退避到期。
                    if !permission_ready {
                        index += 1;
                        continue;
                    }
                    // 权限尚未建立：登记 CreatePermission，等响应后由 drain_events 补发。
                    match relay.create_permission(peer) {
                        Ok(Some(_tid)) => {
                            // 刚发出了新的 CreatePermission，等待响应即可，不计失败次数。
                            self.awaiting_permission.insert(peer);
                            index += 1;
                        }
                        // 权限条目存在却仍不可发（如 Failed 状态），计一次重试。
                        Ok(None) => {
                            let attempts = self
                                .send_attempts
                                .entry(peer)
                                .and_modify(|attempts| *attempts = attempts.saturating_add(1))
                                .or_insert(1);
                            if *attempts >= MAX_SEND_ATTEMPTS {
                                warn!(%peer, "TURN 对端权限始终未建立，停止重试");
                                self.pending_sends.remove(index);
                                self.send_attempts.remove(&peer);
                            } else {
                                index += 1;
                            }
                        }
                        Err(error) => {
                            warn!(%error, %peer, "无法为对端申请 TURN 权限，丢弃该包");
                            self.pending_sends.remove(index);
                            self.send_attempts.remove(&peer);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// 消费全部待处理事件。Allocate 结果必须在两处轮询之后都走同一套逻辑，
    fn drain_events(&mut self) -> Result<()> {
        while let Some(event) = self.client.poll_event() {
            match event {
                Event::AllocateResponse(_tid, addr) => {
                    info!(%addr, "Coturn Allocate 成功");
                    self.relayed_addr = Some(addr);
                    if let Some(tx) = self.allocated_tx.take() {
                        let _ = tx.send(Ok(addr));
                    }
                    for packet in std::mem::take(&mut self.deferred) {
                        self.enqueue_relay(packet)?;
                    }
                }
                Event::AllocateError(_, error) => {
                    if let Some(tx) = self.allocated_tx.take() {
                        let _ = tx.send(Err(anyhow::anyhow!("TURN Allocate 失败: {error}")));
                    }
                    return Err(anyhow::anyhow!(error.to_string()));
                }
                // 对端不可达/服务器无响应时事务重试 7 次后超时；此时必须把
                Event::TransactionTimeout(_tid) => {
                    // Allocate 尚未完成时唯一在途事务就是 Allocate 本身。
                    if let Some(tx) = self.allocated_tx.take() {
                        let _ = tx.send(Err(anyhow::anyhow!(
                            "TURN Allocate 事务超时（服务器不可达或拒绝响应）"
                        )));
                        return Err(anyhow::anyhow!(
                            "TURN Allocate 事务超时（服务器不可达或拒绝响应）"
                        ));
                    }
                }
                Event::CreatePermissionError(_, error) => {
                    let outstanding: Vec<SocketAddr> =
                        self.awaiting_permission.iter().copied().collect();
                    // 443 = Peer Address Family Mismatch。本仓库内嵌 TURN 用它
                    let message = error.to_string();
                    // 443：非服务器 external IP 的对端（内嵌 TURN 的 SSRF 限制）；
                    let is_443 = message.contains("error 443");
                    let is_403 = message.contains("error 403");
                    let permanent = is_443 || is_403;
                    if permanent {
                        let relay_ip = self.relayed_addr.map(|addr| addr.ip());
                        let rejected: Vec<SocketAddr> = outstanding
                            .iter()
                            .copied()
                            // 443 只拒绝"非 Relay 地址"的候选；403 表示服务器连
                            .filter(|peer| is_403 || Some(peer.ip()) != relay_ip)
                            .collect();
                        if !rejected.is_empty() {
                            for peer in &rejected {
                                self.awaiting_permission.remove(peer);
                                self.send_attempts.remove(peer);
                                self.denied_by_server.insert(*peer);
                            }
                            self.pending_sends
                                .retain(|packet| !rejected.contains(&packet.peer_addr));
                            // 不计入全局失败；合法对端的权限申请不受影响。
                            warn!(
                                %error,
                                rejected = ?rejected,
                                "TURN 服务器拒绝该对端候选（403/443），仅丢弃这些对端的数据"
                            );
                            continue;
                        }
                        // 迟到的 443（对应已经处理并丢弃的非 Relay 对端）：
                        if outstanding.is_empty() {
                            debug!(%error, "忽略迟到的 TURN 443（无可归因对端）");
                            continue;
                        }
                    }
                    self.awaiting_permission.clear();
                    match self.backoff.register_failure(Instant::now()) {
                        Some(delay) => warn!(
                            %error,
                            failures = self.backoff.failures(),
                            ?delay,
                            ?outstanding,
                            "TURN CreatePermission 失败，退避后重试"
                        ),
                        None => {
                            // 放弃后不再有新申请，把已排队的中继数据一并清掉。
                            self.pending_sends.clear();
                            self.awaiting_permission.clear();
                            warn!(
                                %error,
                                failures = self.backoff.failures(),
                                ?outstanding,
                                "TURN CreatePermission 连续失败，已放弃中终权限申请，仅依赖直连候选者"
                            );
                        }
                    }
                }
                Event::CreatePermissionResponse(_tid, peer) => {
                    debug!(%peer, "TURN CreatePermission 成功");
                    self.awaiting_permission.remove(&peer);
                    // 权限恢复即解除退避，后续失败重新计数。
                    self.backoff.reset();
                }
                Event::DataIndicationOrChannelData(_, peer_addr, data) => {
                    let _ = self.in_tx.try_send(TurnPacket {
                        peer_addr,
                        data: data.to_vec(),
                    });
                }
                _ => {}
            }
        }
        Ok(())
    }

    async fn run(mut self) -> Result<()> {
        // 首次 Refresh 应在一个心跳周期后发送；tokio::interval 的第一次 tick
        let refresh_interval = self.refresh_interval;
        let mut refresh_tick = tokio::time::interval_at(
            tokio::time::Instant::now() + refresh_interval,
            refresh_interval,
        );
        refresh_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            // 刷新客户端传出的事务、Relay 发送、Refresh 等写指令。
            while let Some(write) = self.client.poll_write() {
                self.control
                    .send(&write.message[..], write.transport.peer_addr)
                    .await
                    .context("写出 TURN 控制报文失败")?;
            }

            // 依次处理已得到的 ICE/TURN 事件。
            self.drain_events().context("处理 TURN 事件失败")?;

            self.client
                .handle_timeout(Instant::now())
                .context("TURN 定时事务处理失败")?;

            let mut wait_for = self
                .client
                .poll_timeout()
                .map(|deadline| deadline.saturating_duration_since(Instant::now()))
                .unwrap_or(Duration::from_secs(3600));
            // 权限申请退避到期要能自己醒过来，否则只能等下一次收到包或
            if let Some(at) = self.backoff.retry_at() {
                wait_for = wait_for.min(at.saturating_duration_since(Instant::now()));
            }

            tokio::select! {
                packet = self.control.recv() => {
                    match packet {
                        Some(packet) => {
                            self.client.handle_read(TransportMessage {
                                now: Instant::now(),
                                transport: TransportContext {
                                    local_addr: self.control.local_addr,
                                    peer_addr: packet.peer_addr,
                                    transport_protocol: self.transport_protocol,
                                    ecn: None,
                                },
                                message: BytesMut::from(&packet.data[..]),
                            })
                            .context("解析 TURN 控制报文失败")?;
                        }
                        None => bail!("TURN 控制连接已关闭（UDP 读循环终止）"),
                    }

                    // 刚注入的响应会触发 poll_write / poll_event，下一轮循环刷新。
                }
                outgoing = self.out_rx.recv() => {
                    match outgoing {
                        Some(packet) => {
                            // Allocate 还没回来时不能直接退出 actor——那会让整条
                            if self.relayed_addr.is_none() {
                                self.deferred.push_front(packet);
                            } else {
                                self.enqueue_relay(packet)?;
                            }
                        }
                        None => break,
                    }
                }
                _ = refresh_tick.tick() => {
                    debug!(interval = ?refresh_interval, "TURN 定时发送 Refresh，续期 Allocate");
                    self.client
                        .refresh_allocations()
                        .context("发送 TURN Refresh 失败")?;
                    self.refresh_count.fetch_add(1, Ordering::Relaxed);
                }
                _ = sleep(wait_for) => {}
                _ = &mut self.close_rx => {
                    self.client.close()?;
                    return Ok(());
                }
            }

            // 选择分支刚修改 RTC 状态后，立即刷出新事务。
            while let Some(write) = self.client.poll_write() {
                self.control
                    .send(&write.message[..], write.transport.peer_addr)
                    .await
                    .context("写出 TURN 控制报文失败")?;
            }
            self.drain_events().context("处理 TURN 事件失败")?;
            // CreatePermission 响应可能刚到达，补发排队中的数据。
            self.kick_pending().context("补发排队的 TURN 数据失败")?;
            if let Err(error) = self.client.handle_timeout(Instant::now()) {
                warn!(%error, "TURN 后置定时事务处理失败");
            }
        }

        Ok(())
    }
}

async fn connect_tcp_from(
    local_addr: SocketAddr,
    turn_server_addr: SocketAddr,
) -> Result<TcpStream> {
    let socket = match local_addr {
        SocketAddr::V4(_) => tokio::net::TcpSocket::new_v4()?,
        SocketAddr::V6(_) => tokio::net::TcpSocket::new_v6()?,
    };
    socket.bind(local_addr)?;
    Ok(socket.connect(turn_server_addr).await?)
}

/// 把额外信任根（自建 TURN 的自签证书）读进 rustls 的根存储，返回追加张数。
fn extend_root_store_with_custom_ca(root_store: &mut RootCertStore) -> usize {
    let Ok(list) = env::var("TAROMESH_TURN_CA_FILE") else {
        return 0;
    };
    let separator = if cfg!(windows) { ';' } else { ':' };
    let mut added = 0;
    for path in list
        .split(separator)
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        let mut count = 0;
        for cert in rustls_pemfile::certs(&mut io::BufReader::new(io::Cursor::new(match fs::read(
            path,
        ) {
            Ok(bytes) => bytes,
            Err(error) => {
                warn!(%path, %error, "读取 TURN 自定义 CA 文件失败，忽略");
                continue;
            }
        }))) {
            match cert {
                Ok(der) => match root_store.add(der) {
                    Ok(()) => count += 1,
                    Err(error) => {
                        warn!(%path, %error, "添加 TURN 自定义信任根失败");
                        break;
                    }
                },
                Err(error) => {
                    warn!(%path, %error, "解析 TURN 自定义 CA 文件失败");
                    break;
                }
            }
        }
        if count > 0 {
            added += count;
            info!(%path, count, "已加载 TURN 自定义信任根");
        } else {
            warn!(%path, "TURN 自定义 CA 文件里没有可用的证书");
        }
    }
    added
}

async fn connect_tls_from(
    host: &str,
    local_addr: SocketAddr,
    turn_server_addr: SocketAddr,
) -> Result<(tokio_rustls::client::TlsStream<TcpStream>, SocketAddr)> {
    let stream = connect_tcp_from(local_addr, turn_server_addr).await?;
    let local_addr = stream.local_addr()?;
    let socket_addr = ServerName::try_from(host.to_owned())
        .with_context(|| format!("无效的 TURN 服务器 SNI: {host}"))?;

    let mut root_store = RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    extend_root_store_with_custom_ca(&mut root_store);
    let config = TlsClientConfig::builder()
        .with_root_certificates(root_store)
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let stream = connector.connect(socket_addr, stream).await?;
    Ok((stream, local_addr))
}

/// TURN over TCP/TLS 的解帧器：按报文头自描述的长度逐个切出完整报文。
struct TurnStreamDecoder {
    buffer: Vec<u8>,
}

impl TurnStreamDecoder {
    /// STUN 固定头长度（类型 2 + 长度 2 + magic 4 + 事务 ID 12）。
    const STUN_HEADER_LEN: usize = 20;
    /// ChannelData 固定头长度（channel 2 + length 2）。
    const CHANNEL_HEADER_LEN: usize = 4;
    /// STUN magic cookie，用来确认确实是 STUN 报文。
    const MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];

    fn new() -> Self {
        Self { buffer: Vec::new() }
    }

    /// 追加新到达的字节。
    fn extend(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// 当前缓冲开头能识别出的报文总长；识别不出则返回 `None`。
    fn peek_frame_len(&self) -> Option<usize> {
        if self.buffer.len() < Self::CHANNEL_HEADER_LEN {
            return None;
        }
        let head = u16::from_be_bytes([self.buffer[0], self.buffer[1]]);
        // ChannelData：channel number 在 0x4000..=0x7FFF。
        if (0x4000..=0x7FFF).contains(&head) {
            let payload = u16::from_be_bytes([self.buffer[2], self.buffer[3]]) as usize;
            let raw = Self::CHANNEL_HEADER_LEN + payload;
            return Some(raw.next_multiple_of(4));
        }
        // STUN：够长且 magic cookie 匹配。
        if self.buffer.len() >= Self::STUN_HEADER_LEN && self.buffer[4..8] == Self::MAGIC_COOKIE {
            let payload = u16::from_be_bytes([self.buffer[2], self.buffer[3]]) as usize;
            return Some(Self::STUN_HEADER_LEN + payload);
        }
        None
    }

    /// 取出下一个完整报文；数据不足时返回 `None` 等待更多。
    fn next_packet(&mut self) -> Option<Vec<u8>> {
        // 数据不足时先别急着判非法——TCP 分片可能正好切在报文中间。
        if self.buffer.len() < Self::CHANNEL_HEADER_LEN {
            return None;
        }
        if let Some(total) = self.peek_frame_len() {
            if self.buffer.len() >= total {
                return Some(self.buffer.drain(..total).collect());
            }
            return None;
        }

        // 两种报文都识别不出：向后重新同步报文边界。
        warn!(
            head = ?&self.buffer[..8.min(self.buffer.len())],
            "TURN over TCP 收到无法识别的数据，向后重新对齐报文边界"
        );
        for skipped in 1..self.buffer.len() {
            let rest = &self.buffer[skipped..];
            if rest.len() >= Self::CHANNEL_HEADER_LEN {
                let head = u16::from_be_bytes([rest[0], rest[1]]);
                let payload = u16::from_be_bytes([rest[2], rest[3]]) as usize;
                // 与 peek_frame_len 保持一致：总长向上取整到 4 字节。
                let channel_len = (Self::CHANNEL_HEADER_LEN + payload).next_multiple_of(4);
                // ChannelData：channel 落在 0x4000..=0x7FFF 且整条已到齐。
                if (0x4000..=0x7FFF).contains(&head) && rest.len() >= channel_len {
                    self.buffer.drain(..skipped);
                    return self.next_packet();
                }
                // STUN：magic cookie 匹配，且整条已到齐。
                if rest.len() >= Self::STUN_HEADER_LEN
                    && rest[4..8] == Self::MAGIC_COOKIE
                    && rest.len() >= Self::STUN_HEADER_LEN + payload
                {
                    self.buffer.drain(..skipped);
                    return self.next_packet();
                }
            }
        }
        // 还没找到任何完整报文头：保留尾部等后续数据，只丢掉已确认不是头的字节。
        let keep_from = self.buffer.len().saturating_sub(Self::STUN_HEADER_LEN);
        if keep_from > 0 {
            self.buffer.drain(..keep_from);
        }
        None
    }
}

async fn read_tcp_frames(
    mut read: tokio::io::ReadHalf<TcpStream>,
    tx: mpsc::Sender<ControlPacket>,
) {
    let mut decoder = TurnStreamDecoder::new();
    let mut buffer = vec![0_u8; 8192];
    let peer_addr = "0.0.0.0:0".parse().unwrap();
    loop {
        while let Some(packet) = decoder.next_packet() {
            let _ = tx
                .send(ControlPacket {
                    peer_addr,
                    data: packet,
                })
                .await;
        }
        match read.read(&mut buffer).await {
            Ok(0) => return,
            Ok(length) => decoder.extend(&buffer[..length]),
            Err(_) => return,
        }
    }
}

async fn read_tls_frames(
    mut read: tokio::io::ReadHalf<tokio_rustls::client::TlsStream<TcpStream>>,
    tx: mpsc::Sender<ControlPacket>,
) {
    let mut decoder = TurnStreamDecoder::new();
    let mut buffer = vec![0_u8; 8192];
    let peer_addr = "0.0.0.0:0".parse().unwrap();
    loop {
        while let Some(packet) = decoder.next_packet() {
            let _ = tx
                .send(ControlPacket {
                    peer_addr,
                    data: packet,
                })
                .await;
        }
        match read.read(&mut buffer).await {
            Ok(0) => return,
            Ok(length) => decoder.extend(&buffer[..length]),
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::env;

    use super::*;

    #[test]
    fn parse_udp_and_turn_tcp() {
        let relay = RelayServer {
            url: "turn:example.com:3478?transport=udp".into(),
            username: "u".into(),
            credential: "p".into(),
        };
        let parsed = ParsedTurnUrl::new(&relay).unwrap();
        assert_eq!(parsed.wire_mode, TurnWireMode::Udp);

        let relay = RelayServer {
            url: "turns://u:p@example.com:443?transport=tcp".into(),
            username: "ignored".into(),
            credential: "ignored".into(),
        };
        let parsed = ParsedTurnUrl::new(&relay).unwrap();
        assert_eq!(parsed.wire_mode, TurnWireMode::Tls);
        assert_eq!(parsed.username, "u");
        assert_eq!(parsed.password, "p");
        assert_eq!(parsed.host, "example.com");
        assert_eq!(parsed.port, 443);
    }

    /// 在测试内启动真实 TURN 服务器（webrtc-rs `turn`）。
    async fn start_local_turn_server() -> Result<(RelayServer, turn::server::Server)> {
        use std::{collections::HashMap, str::FromStr};

        use turn::{
            auth::{generate_auth_key, AuthHandler},
            relay::relay_static::RelayAddressGeneratorStatic,
            server::{
                config::{ConnConfig, ServerConfig},
                Server,
            },
        };
        use util::vnet::net::Net;

        struct TestAuth {
            keys: HashMap<String, Vec<u8>>,
        }

        impl AuthHandler for TestAuth {
            fn auth_handle(
                &self,
                username: &str,
                _realm: &str,
                _src: SocketAddr,
            ) -> std::result::Result<Vec<u8>, turn::Error> {
                self.keys
                    .get(username)
                    .cloned()
                    .ok_or(turn::Error::ErrFakeErr)
            }
        }

        let realm = "taromesh.test";
        let username = "taromesh_user";
        let password = "taromesh_password";
        let mut keys = HashMap::new();
        keys.insert(
            username.to_owned(),
            generate_auth_key(username, realm, password),
        );

        let conn = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
        let server_port = conn.local_addr()?.port();
        let server = Server::new(ServerConfig {
            conn_configs: vec![ConnConfig {
                conn,
                relay_addr_generator: Box::new(RelayAddressGeneratorStatic {
                    relay_address: std::net::IpAddr::from_str("127.0.0.1")?,
                    address: "127.0.0.1".to_owned(),
                    net: Arc::new(Net::new(None)),
                }),
            }],
            realm: realm.to_owned(),
            auth_handler: Arc::new(TestAuth { keys }),
            channel_bind_timeout: std::time::Duration::from_secs(0),
            alloc_close_notify: None,
        })
        .await?;

        let relay = RelayServer {
            url: format!("turn:127.0.0.1:{server_port}?transport=udp"),
            username: username.to_owned(),
            credential: password.to_owned(),
        };
        Ok((relay, server))
    }

    /// 一个解析阶段就会失败的中继（scheme 不是 turn:/turns:）。
    fn unparsable_relay() -> RelayServer {
        RelayServer {
            url: "http://not-a-turn-url".into(),
            username: "u".into(),
            credential: "p".into(),
        }
    }

    /// 第一个中继不可用时必须自动降级到第二个，而不是直接放弃。
    #[tokio::test]
    async fn connect_falls_back_to_next_relay() -> Result<()> {
        let (relay, server) = start_local_turn_server().await?;

        let picked = connect_first_working(
            &[unparsable_relay(), relay],
            "0.0.0.0:0".parse().unwrap(),
            Duration::from_secs(5),
        )
        .await
        .context("第一个中继失败后应降级到第二个")?;

        assert_eq!(picked.wire_mode, TurnWireMode::Udp);
        assert_ne!(picked.relayed_addr.port(), 0, "降级后仍应拿到 Relay 地址");
        assert_eq!(
            picked.relayed_candidate.addr(),
            picked.relayed_addr,
            "Relay 候选者应携带服务器返回的 Relay 地址"
        );
        assert!(
            picked.relayed_addr.ip().is_loopback(),
            "Relay 地址必须来自本地测试服务器，而不是第一个中继"
        );

        picked.close().await?;
        server.close().await?;
        Ok(())
    }

    /// 所有中继都失败时返回 `None`，由上层退化为仅依赖直连候选者。
    #[tokio::test]
    async fn connect_returns_none_when_every_relay_fails() -> Result<()> {
        let unreachable = RelayServer {
            url: "turn:127.0.0.1:9?transport=udp".into(),
            username: "u".into(),
            credential: "p".into(),
        };

        let picked = connect_first_working(
            &[unparsable_relay(), unreachable],
            "0.0.0.0:0".parse().unwrap(),
            Duration::from_millis(400),
        )
        .await;

        assert!(picked.is_none(), "全部失败时不能凭空造出中继客户端");
        Ok(())
    }

    /// 空策略不会 panic，直接走仅直连。
    #[tokio::test]
    async fn connect_with_no_relays_is_none() -> Result<()> {
        let picked = connect_first_working(
            &[],
            "0.0.0.0:0".parse().unwrap(),
            Duration::from_millis(400),
        )
        .await;
        assert!(picked.is_none());
        Ok(())
    }

    /// `TAROMESH_TURN_LIST` 的解析：多条目、缺省凭据、非法条目跳过。
    #[test]
    fn relay_override_parses_entries_and_skips_invalid() {
        let parsed = parse_relay_override(
            "turn:127.0.0.1:3478?transport=udp|alice|secret;\
             turns:127.0.0.1:443?transport=tcp|bob|secret2;\
             ;\
             http://not-turn|carol|secret3;\
             turn:127.0.0.1:3479?transport=udp||secret4",
        );
        assert_eq!(parsed.len(), 2, "非法 scheme 与缺用户名的条目都应被跳过");
        assert_eq!(parsed[0].url, "turn:127.0.0.1:3478?transport=udp");
        assert_eq!(parsed[0].username, "alice");
        assert_eq!(parsed[0].credential, "secret");
        assert_eq!(parsed[1].url, "turns:127.0.0.1:443?transport=tcp");
        assert_eq!(parsed[1].credential, "secret2");

        // 全是空白/非法时返回空 vec，调用方据此沿用服务器下发的列表。
        assert!(parse_relay_override("   ;  ;nonsense").is_empty());
        assert!(parse_relay_override("").is_empty());
    }

    /// TURN over TCP/TLS 的报文边界必须只由报文头决定，**不能**带
    #[test]
    fn turn_stream_decoder_splits_stun_and_channel_data() {
        /// 造一条 STUN 报文：头 20 字节（含 magic cookie）+ body_len 字节消息体。
        fn stun_packet(body_len: u16) -> Vec<u8> {
            let mut packet = vec![0_u8; 20 + body_len as usize];
            packet[0..2].copy_from_slice(&0x0103_u16.to_be_bytes()); // Allocate success
            packet[2..4].copy_from_slice(&body_len.to_be_bytes());
            packet[4..8].copy_from_slice(&[0x21, 0x12, 0xA4, 0x42]);
            packet
        }

        /// 造一条 ChannelData：4 字节头 + payload_len 字节数据。
        fn channel_data(channel: u16, payload_len: u16) -> Vec<u8> {
            let padded = (4 + payload_len as usize).next_multiple_of(4);
            let mut packet = vec![0_u8; padded];
            packet[0..2].copy_from_slice(&channel.to_be_bytes());
            packet[2..4].copy_from_slice(&payload_len.to_be_bytes());
            packet
        }

        // ---- STUN：半条包不应产出，补齐后可切出 ----
        let mut decoder = TurnStreamDecoder::new();
        let first = stun_packet(4);
        decoder.extend(&first[..10]);
        assert!(decoder.next_packet().is_none(), "半条 STUN 不应产出");

        // ---- 粘包：STUN + STUN ----
        let second = stun_packet(8);
        decoder.extend(&first[10..]);
        decoder.extend(&second);
        assert_eq!(decoder.next_packet().expect("第一条 STUN"), first);
        assert_eq!(decoder.next_packet().expect("第二条 STUN"), second);
        assert!(decoder.next_packet().is_none(), "取完后应为空");

        // ---- ChannelData 必须被认出（曾被误当垃圾丢弃）----
        let chan = channel_data(0x4000, 88);
        decoder.extend(&chan[..6]); // 故意只给 6 字节
        assert!(decoder.next_packet().is_none(), "半条 ChannelData 不应产出");
        decoder.extend(&chan[6..]);
        assert_eq!(decoder.next_packet().expect("完整 ChannelData"), chan);

        // ---- STUN 与 ChannelData 混在同一段缓冲里 ----
        let stun = stun_packet(4);
        let chan2 = channel_data(0x4001, 120);
        decoder.extend(&stun);
        decoder.extend(&chan2);
        assert_eq!(decoder.next_packet().expect("STUN"), stun);
        assert_eq!(decoder.next_packet().expect("ChannelData"), chan2);

        // ---- 非法数据应被跳过并重新对齐，不能卡死或误交付 ----
        decoder.extend(&[0x00, 0x2C, 0x01, 0x00, 0xFF, 0xFF, 0xFF, 0xFF]);
        decoder.extend(&stun);
        assert_eq!(
            decoder.next_packet().expect("跳过垃圾后应重新对齐"),
            stun,
            "垃圾字节不应影响后续合法报文"
        );

        // ---- 从 ChannelData 中段开始重同步：损坏部分丢弃，但不得错切 ----
        let mut decoder = TurnStreamDecoder::new();
        let chan = channel_data(0x4000, 64);
        decoder.extend(&chan[4..]);
        decoder.extend(&stun);
        assert_eq!(
            decoder.next_packet().expect("应跳过损坏部分找到 STUN"),
            stun,
            "重同步必须落到结构完整的报文上，不能错切"
        );

        // 反向验证：完整 ChannelData 后面接垃圾再接 STUN，两条都要取到。
        let mut decoder = TurnStreamDecoder::new();
        let whole = channel_data(0x4000, 16);
        decoder.extend(&whole);
        decoder.extend(&[0xFF, 0xFF, 0xFF, 0xFF]);
        decoder.extend(&stun);
        assert_eq!(
            decoder.next_packet().expect("完整 ChannelData 应直接切出"),
            whole,
            "完整 ChannelData 应原样切出"
        );
        assert_eq!(
            decoder.next_packet().expect("垃圾之后的 STUN 应可解析"),
            stun,
            "垃圾不应影响后续报文"
        );

        // ---- padding 边界：总长必须向上取整到 4 的倍数 ----
        let mut decoder = TurnStreamDecoder::new();
        // length 已含 padding 时，三种长度（需补齐 / 恰好对齐 / 多 1 字节）。
        let a = channel_data(0x4000, 20); // 总长 24
        let b = channel_data(0x4000, 22); // 总长 28（length 已含 2 字节 padding）
        let c = channel_data(0x4000, 19); // 总长 24（需补 1 字节）
        assert_eq!(a.len() % 4, 0, "构造的报文总长应是 4 的倍数");
        decoder.extend(&a);
        decoder.extend(&b);
        decoder.extend(&c);
        assert_eq!(decoder.next_packet().expect("第一条"), a);
        assert_eq!(decoder.next_packet().expect("第二条"), b);
        assert_eq!(decoder.next_packet().expect("第三条"), c);
        assert!(decoder.next_packet().is_none(), "连续切分不得残留字节");

        // length 字段非 4 对齐也要能切（coturn 实发 191 这类值）：
        let mut decoder = TurnStreamDecoder::new();
        let odd = channel_data(0x4000, 191);
        decoder.extend(&odd);
        decoder.extend(&stun);
        let got = decoder.next_packet().expect("非对齐 length 也应切出");
        assert_eq!(
            got.len(),
            (4usize + 191).next_multiple_of(4),
            "边界应向上取整到 4 的倍数"
        );
        assert_eq!(
            decoder.next_packet().expect("随后的 STUN 不应被吞"),
            stun,
            "取整不能多吃掉下一条报文"
        );
    }

    /// 权限申请失败必须指数退避，而不是与服务器的拒绝响应形成零间隔风暴。
    #[test]
    fn permission_backoff_is_exponential_then_gives_up() {
        let mut backoff = PermissionBackoff::new();
        let start = Instant::now();
        assert!(backoff.ready_at(start), "首次应可直接申请");
        assert_eq!(backoff.failures(), 0);

        // 第 1~2 次失败：退避 1s、2s，且退避期内不允许重试。
        for (index, expected) in [(1_u32, 1_u64), (2, 2)] {
            let now = start + Duration::from_secs(u64::from(index));
            let delay = backoff
                .register_failure(now)
                .unwrap_or_else(|| panic!("第 {index} 次失败应退避而不是直接放弃"));
            assert_eq!(
                delay,
                Duration::from_secs(expected),
                "第 {index} 次失败的退避时长应翻倍"
            );
            assert!(!backoff.ready_at(now), "退避期内不能重试（第 {index} 次）");
            assert!(
                backoff.ready_at(now + delay),
                "退避到期后应恢复重试（第 {index} 次）"
            );
        }

        // 第 3 次失败：达到 MAX_PERMISSION_FAILURES 上限，彻底放弃。
        assert_eq!(
            MAX_PERMISSION_FAILURES, 3,
            "CreatePermission 最多重试 3 次，之后只依赖直连候选者"
        );
        assert!(backoff
            .register_failure(start + Duration::from_secs(5))
            .is_none());
        assert_eq!(backoff.failures(), MAX_PERMISSION_FAILURES);
        assert!(!backoff.ready_at(start + Duration::from_secs(86_400)));
        // 放弃是终态，继续上报失败也不会"复活"。
        assert!(backoff
            .register_failure(start + Duration::from_secs(6))
            .is_none());
        assert!(!backoff.ready_at(start + Duration::from_secs(86_400)));
    }

    /// 只有真实对端才配得上一次 CreatePermission：回环/未指定/链路本地/
    #[test]
    fn permission_peer_rejects_loopback_and_reserved_but_allows_private() {
        let rejected = [
            "127.0.0.1:3478",
            "127.1.2.3:9",
            "0.0.0.0:0",
            "169.254.10.10:3478",
            "255.255.255.255:3478",
            "224.0.0.1:3478",
            "[::1]:3478",
            "[::]:3478",
            "[fe80::1]:3478",
            "[ff02::1]:3478",
        ];
        for addr in rejected {
            assert!(
                !is_permission_peer(addr.parse().unwrap()),
                "{addr} 不应申请 TURN 权限"
            );
        }

        let accepted = [
            "198.18.1.7:40000",
            "10.8.244.2:3478",
            "172.234.84.200:57738",
            "8.8.8.8:3478",
            "[2408:8210:602a:57c0:83c1:fdf2:dee1:7e95]:3478",
        ];
        for addr in accepted {
            assert!(
                is_permission_peer(addr.parse().unwrap()),
                "{addr} 是真实对端，应正常申请权限"
            );
        }
    }

    /// 收到一次成功就解除退避并重新计数，避免偶发失败累积到误判放弃。
    #[test]
    fn permission_backoff_success_resets_failures() {
        let mut backoff = PermissionBackoff::new();
        let start = Instant::now();
        backoff.register_failure(start);
        backoff.register_failure(start + Duration::from_secs(5));
        assert_eq!(backoff.failures(), 2);
        assert!(backoff.retry_at().is_some());

        backoff.reset();
        assert_eq!(backoff.failures(), 0);
        assert!(backoff.retry_at().is_none());
        assert!(backoff.ready_at(start + Duration::from_secs(5)));

        assert_eq!(
            backoff.register_failure(start + Duration::from_secs(6)),
            Some(Duration::from_secs(1))
        );
    }

    /// 回环对端是否放行，取决于本端中继部署在哪：公网中继必须拒绝，
    #[test]
    fn loopback_permission_peer_depends_on_relay_location() {
        let production_relay: SocketAddr = "172.234.84.200:57738".parse().unwrap();
        let loopback_relay: SocketAddr = "127.0.0.1:3478".parse().unwrap();
        let loopback_peer: SocketAddr = "127.0.0.1:40000".parse().unwrap();

        assert!(
            !permission_peer_allowed(Some(production_relay), loopback_peer),
            "公网中继不许为回环对端申请权限（Coturn 会回 403）"
        );
        assert!(
            !permission_peer_allowed(None, loopback_peer),
            "Allocate 尚未完成时一律按严格规则处理"
        );
        assert!(
            permission_peer_allowed(Some(loopback_relay), loopback_peer),
            "中继本身在回环 = 单机部署，回环对端是真实可达对端"
        );

        // 该例外只对回环生效，其余地址仍走 is_permission_peer。
        assert!(permission_peer_allowed(
            Some(production_relay),
            "198.18.1.7:40000".parse().unwrap()
        ));
        assert!(!permission_peer_allowed(
            Some(loopback_relay),
            "169.254.1.1:40000".parse().unwrap()
        ));
    }

    /// 在测试内启动真实 TURN 服务器（webrtc-rs `turn`），验证
    #[tokio::test]
    async fn allocate_against_local_turn_server() -> Result<()> {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .try_init()
            .ok();

        let (relay, server) = start_local_turn_server().await?;
        let bind: SocketAddr = "0.0.0.0:0".parse().unwrap();
        let mut turn = TurnClient::connect(&relay, bind)
            .await
            .context("对本地 TURN 服务器的 Allocate 失败")?;

        assert_ne!(
            turn.relayed_addr.port(),
            0,
            "XOR-RELAYED-ADDRESS 端口不能为 0"
        );
        assert_eq!(
            turn.relayed_candidate.addr(),
            turn.relayed_addr,
            "Relay 候选者应携带服务器返回的 Relay 地址"
        );
        assert_eq!(turn.wire_mode, TurnWireMode::Udp);

        // 走一遍真实中继数据路径：本端 → Relay → 对端 socket，再由对端回包。
        let peer = UdpSocket::bind("127.0.0.1:0").await?;
        let peer_addr = peer.local_addr()?;
        turn.send_to(peer_addr, &b"hello-through-turn"[..])?;

        let mut buf = [0_u8; 2048];
        let (length, from) = tokio::time::timeout(Duration::from_secs(5), peer.recv_from(&mut buf))
            .await
            .context("对端 5 秒内没有收到经 Relay 转发的包")??;
        assert_eq!(&buf[..length], b"hello-through-turn");
        assert_eq!(
            from, turn.relayed_addr,
            "对端看到的来源地址必须是 Coturn 返回的 Relay 地址"
        );

        peer.send_to(b"reply-through-turn", turn.relayed_addr)
            .await?;
        let packet = tokio::time::timeout(Duration::from_secs(5), turn.recv())
            .await
            .context("5 秒内没有收到对端经 Relay 回来的包")?
            .context("TURN 入站通道已关闭")?;
        assert_eq!(packet.peer_addr, peer_addr, "回包应携带对端的来源地址");
        assert_eq!(packet.data, b"reply-through-turn");

        turn.close().await?;
        server.close().await?;
        Ok(())
    }

    /// 心跳保活：一个短周期后必须真的发出 Refresh 来续期 Allocate。
    #[tokio::test]
    async fn refresh_heartbeat_keeps_allocation_alive() -> Result<()> {
        use std::{collections::HashMap, str::FromStr};

        use turn::{
            auth::{generate_auth_key, AuthHandler},
            relay::relay_static::RelayAddressGeneratorStatic,
            server::{
                config::{ConnConfig, ServerConfig},
                Server,
            },
        };
        use util::vnet::net::Net;

        struct TestAuth {
            keys: HashMap<String, Vec<u8>>,
        }

        impl AuthHandler for TestAuth {
            fn auth_handle(
                &self,
                username: &str,
                _realm: &str,
                _src: SocketAddr,
            ) -> std::result::Result<Vec<u8>, turn::Error> {
                self.keys
                    .get(username)
                    .cloned()
                    .ok_or(turn::Error::ErrFakeErr)
            }
        }

        let realm = "taromesh.test";
        let mut keys = HashMap::new();
        keys.insert(
            "taromesh_user".to_owned(),
            generate_auth_key("taromesh_user", realm, "taromesh_password"),
        );

        let conn = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
        let server_port = conn.local_addr()?.port();
        let server = Server::new(ServerConfig {
            conn_configs: vec![ConnConfig {
                conn,
                relay_addr_generator: Box::new(RelayAddressGeneratorStatic {
                    relay_address: std::net::IpAddr::from_str("127.0.0.1")?,
                    address: "127.0.0.1".to_owned(),
                    net: Arc::new(Net::new(None)),
                }),
            }],
            realm: realm.to_owned(),
            auth_handler: Arc::new(TestAuth { keys }),
            channel_bind_timeout: std::time::Duration::from_secs(0),
            alloc_close_notify: None,
        })
        .await?;

        let relay = RelayServer {
            url: format!("turn:127.0.0.1:{server_port}?transport=udp"),
            username: "taromesh_user".to_owned(),
            credential: "taromesh_password".to_owned(),
        };
        let bind: SocketAddr = "0.0.0.0:0".parse().unwrap();
        // 1 秒心跳，连跑 3 次后校验计数并确认分配仍然可用。
        let turn = TurnClient::connect_with_refresh(&relay, bind, Duration::from_secs(1)).await?;

        tokio::time::sleep(Duration::from_millis(3500)).await;
        let refreshes = turn.refresh_count();
        assert!(
            refreshes >= 3,
            "预期至少发出 3 次 Refresh 心跳，实际 {refreshes} 次"
        );

        // Refresh 之后分配仍在，继续收发一次数据作为存活证明。
        let peer = UdpSocket::bind("127.0.0.1:0").await?;
        let peer_addr = peer.local_addr()?;
        turn.send_to(peer_addr, &b"still-alive"[..])?;
        let mut buf = [0_u8; 2048];
        let (length, _) = tokio::time::timeout(Duration::from_secs(5), peer.recv_from(&mut buf))
            .await
            .context("Refresh 后 Relay 不再转发数据")??;
        assert_eq!(&buf[..length], b"still-alive");

        turn.close().await?;
        server.close().await?;
        Ok(())
    }

    /// 对真实 Coturn 做一次完整 Allocate（Digest Auth + XOR-RELAYED-ADDRESS 解析）。
    #[tokio::test]
    #[ignore = "需要可达的 Coturn 服务器"]
    async fn turn_allocate_against_coturn() -> Result<()> {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .try_init()
            .ok();

        let relay = RelayServer {
            url: env::var("TAROMESH_TURN_URL")
                .unwrap_or_else(|_| "turn:192.0.2.149:3478?transport=udp".into()),
            username: env::var("TAROMESH_TURN_USER").unwrap_or_else(|_| "taromesh_user".into()),
            credential: env::var("TAROMESH_TURN_PASS")
                .unwrap_or_else(|_| "taromesh_password".into()),
        };

        let bind: SocketAddr = "0.0.0.0:0".parse().unwrap();
        let turn = TurnClient::connect(&relay, bind)
            .await
            .context("TURN Allocate 失败")?;
        assert_ne!(
            turn.relayed_addr.port(),
            0,
            "XOR-RELAYED-ADDRESS 端口不能为 0"
        );
        assert!(
            turn.relayed_candidate.addr() == turn.relayed_addr,
            "Relay 候选者应携带 Coturn 返回的 Relay 地址"
        );
        info!(
            server = %turn.turn_server_addr,
            mode = ?turn.wire_mode,
            relayed = %turn.relayed_addr,
            "Allocate 校验通过"
        );
        turn.close().await?;
        Ok(())
    }
}
