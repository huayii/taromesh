//! QUIC 连接建立的编排：每条会话一条 QUIC，挂在**该会话已打通的 ICE 路径**上。

use std::{net::SocketAddr, sync::Arc, time::Duration};

use tokio::sync::mpsc;
use tracing::{debug, info, warn};

#[cfg(test)]
use super::netem_socket::NetemUdpSocket;
use super::{
    config::QuicConfig,
    ice_socket::IceUdpSocket,
    session::QuicSession,
    transport::{QuicAcceptError, QuicBuildError, QuicEndpoint},
};
use crate::{
    engine::{ActivePath, EndpointKind},
    session::SessionManager,
    transport::LocalSocket,
    turn::TurnClient,
};

/// 一条刚建好的 QUIC 会话，等待事件循环把它挂到对应的 Peer 上。
pub struct ReadySession {
    pub peer_id: String,
    pub session: QuicSession,
}

/// 一个 Peer 的入站帧：`(peer_id, 帧原始字节)`。
pub type InboundFrame = (String, Vec<u8>);

/// 对端在 `QuicHello` 里通告的 QUIC 能力。
#[derive(Debug, Clone, Copy, Default)]
pub struct QuicCaps {
    /// 支持 QUIC 独立控制流。
    pub control: bool,
    /// 支持 UDP over QUIC DATAGRAM。
    pub datagram: bool,
}

/// QUIC 的全局编排者：证书、帧通道、就绪通道。
pub struct QuicHub {
    config: Arc<QuicConfig>,
    /// 本端证书指纹（`QuicHello` 通告，主动方用它校验对端）。
    fingerprint: String,
    /// 全进程共用一份证书（`Arc` 共享，端点可重复创建）。
    server_config: Arc<quinn::crypto::rustls::QuicServerConfig>,
    /// 所有 Peer 共用的入站帧通道。
    inbound_tx: mpsc::Sender<InboundFrame>,
    /// 建好的会话交给事件循环。
    ready_tx: mpsc::Sender<ReadySession>,
    /// 入站 DATAGRAM（UDP 代理）交给事件循环。
    datagram_tx: mpsc::Sender<(std::sync::Arc<str>, bytes::Bytes)>,
}

impl QuicHub {
    /// 生成证书与指纹。**不绑定任何端口**——QUIC 用会话的 ICE 路径收发。
    pub fn new(
        config: Arc<QuicConfig>,
        inbound_tx: mpsc::Sender<InboundFrame>,
        ready_tx: mpsc::Sender<ReadySession>,
        datagram_tx: mpsc::Sender<(std::sync::Arc<str>, bytes::Bytes)>,
    ) -> Result<Self, QuicBuildError> {
        let tls = config
            .tls()
            .map_err(|e| QuicBuildError::Tls(e.to_string()))?;
        Ok(Self {
            config,
            fingerprint: tls.fingerprint,
            server_config: Arc::new(tls.server),
            inbound_tx,
            ready_tx,
            datagram_tx,
        })
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// 为一条会话的 ICE 路径创建 QUIC 端点与收发 socket。
    pub fn build_endpoint(
        &self,
        path: &ActivePath,
        local_sockets: &[LocalSocket],
        turn: Option<&TurnClient>,
    ) -> Result<(QuicEndpoint, Arc<IceUdpSocket>), QuicBuildError> {
        let relayed = path.local_kind == EndpointKind::Relay;
        let direct = if relayed {
            None
        } else {
            // **源地址必须能到达目的地。** 多网卡机器上 ICE 提名的本地候选
            let by_subnet = local_sockets
                .iter()
                .find(|entry| same_subnet(entry.local.ip(), path.remote.ip()));
            by_subnet
                .or_else(|| local_sockets.iter().find(|entry| entry.local == path.local))
                .map(|entry| Arc::clone(&entry.socket))
        };
        let turn_tx = if relayed {
            turn.map(TurnClient::packet_sender)
        } else {
            None
        };
        if direct.is_none() && turn_tx.is_none() {
            return Err(QuicBuildError::Bind(std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                "ICE 路径上没有可用的发送 socket（本地地址不匹配且无 TURN 分配）",
            )));
        }
        let socket = IceUdpSocket::new(direct, turn_tx, path.local);
        let endpoint = QuicEndpoint::server_with_socket(
            self.config.clone(),
            self.config.server_shared(Arc::clone(&self.server_config)),
            socket.clone(),
        )?;
        Ok((endpoint, socket))
    }

    /// 主动拨号（SDP Offerer）。成功后经 `ready_tx` 交给事件循环挂载。
    pub fn start_dial(
        &self,
        peer: String,
        endpoint: QuicEndpoint,
        remote: SocketAddr,
        fingerprint: String,
        caps: QuicCaps,
    ) {
        let config = Arc::clone(&self.config);
        let inbound = self.inbound_tx.clone();
        let ready = self.ready_tx.clone();
        let datagram = self.datagram_tx.clone();
        tokio::spawn(async move {
            let client_config = match config.client_crypto_for(&fingerprint) {
                Ok(crypto) => config.client(crypto),
                Err(error) => {
                    warn!(%error, %peer, "QUIC 客户端 TLS 配置失败");
                    return;
                }
            };
            match tokio::time::timeout(
                config.connect_timeout(),
                endpoint.connect_with_config(client_config, peer.clone(), remote),
            )
            .await
            {
                Ok(Ok(link)) => {
                    let session = QuicSession::new(
                        peer.clone(),
                        link,
                        Arc::clone(&config),
                        inbound,
                        caps,
                        Some(datagram),
                    );
                    session.start_extras();
                    session.start_accept_loop();
                    if ready
                        .send(ReadySession {
                            peer_id: peer,
                            session,
                        })
                        .await
                        .is_err()
                    {
                        debug!("QUIC 就绪通道已关闭，已建立的连接被丢弃");
                    }
                }
                Ok(Err(error)) => {
                    let fallbacks = super::note_sctp_fallback();
                    if super::strict_mode() {
                        tracing::error!(
                            ?error,
                            %peer,
                            %remote,
                            fallbacks,
                            "严格 QUIC 模式：主动连接失败（该会话继续走 SCTP）"
                        );
                    } else {
                        warn!(?error, %peer, %remote, "QUIC 主动连接失败（该会话继续走 SCTP）");
                    }
                }
                Err(_) => {
                    let fallbacks = super::note_sctp_fallback();
                    if super::strict_mode() {
                        tracing::error!(
                            %peer,
                            %remote,
                            timeout_ms = config.connect_timeout().as_millis() as u64,
                            fallbacks,
                            "严格 QUIC 模式：主动连接超时（该会话继续走 SCTP）"
                        );
                    } else {
                        warn!(
                            %peer,
                            %remote,
                            timeout_ms = config.connect_timeout().as_millis() as u64,
                            "QUIC 主动连接超时（该会话继续走 SCTP）"
                        );
                    }
                }
            }
        });
    }

    /// 被动接受（SDP Answerer）。端点与会话一一对应，接到的连接天然属于该 Peer。
    pub fn start_accept(
        &self,
        peer: String,
        endpoint: QuicEndpoint,
        caps: QuicCaps,
    ) -> tokio::task::JoinHandle<()> {
        let config = Arc::clone(&self.config);
        let inbound = self.inbound_tx.clone();
        let ready = self.ready_tx.clone();
        let datagram = self.datagram_tx.clone();
        tokio::spawn(async move {
            // 对端可能晚一点拨、或首个握手被丢：accept 失败就继续等（端点还活着）。
            for _ in 0..8 {
                match endpoint.accept(peer.clone()).await {
                    Ok(link) => {
                        let session = QuicSession::new(
                            peer.clone(),
                            link,
                            Arc::clone(&config),
                            inbound,
                            caps,
                            Some(datagram),
                        );
                        session.start_extras();
                        session.start_accept_loop();
                        if ready
                            .send(ReadySession {
                                peer_id: peer,
                                session,
                            })
                            .await
                            .is_err()
                        {
                            debug!("QUIC 就绪通道已关闭，已接受的连接被丢弃");
                        }
                        return;
                    }
                    Err(QuicAcceptError::Closed) => return,
                    Err(error) => {
                        debug!(%error, %peer, "QUIC 入站握手失败，继续等待下一条");
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                }
            }
        })
    }

    /// 事件循环把建好的 QUIC 会话挂到对应的 Peer 上。
    pub fn attach(&self, sessions: &mut SessionManager, ready: ReadySession) {
        match sessions.get_mut(&ready.peer_id) {
            Some(session) => {
                session.quic = Some(ready.session);
                info!(peer = %ready.peer_id, "该 Peer 已切换到 QUIC 数据面");
            }
            None => {
                debug!(peer = %ready.peer_id, "QUIC 会话就绪时 Peer 会话已不存在，丢弃");
            }
        }
    }
}

/// 两个 IPv4 地址是否在同一 /24（IPv6 比较前 4 段）。
fn same_subnet(a: std::net::IpAddr, b: std::net::IpAddr) -> bool {
    match (a, b) {
        (std::net::IpAddr::V4(a), std::net::IpAddr::V4(b)) => a.octets()[..3] == b.octets()[..3],
        (std::net::IpAddr::V6(a), std::net::IpAddr::V6(b)) => {
            a.segments()[..4] == b.segments()[..4]
        }
        _ => false,
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::netem::{Netem, NetemConfig};

    /// **`TAROMESH_NETEM` 必须真的挂到 QUIC 上。**
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn damage_actually_reaches_quic_packets() -> anyhow::Result<()> {
        // 全丢：QUIC 握手必然失败。这正是要证明的——损伤生效了。
        let netem = Netem::new(NetemConfig {
            loss_ppm: 1_000_000,
            ..Default::default()
        });
        let any: std::net::SocketAddr = ([127, 0, 0, 1], 0).into();
        let server_socket = NetemUdpSocket::bind(any, netem.clone())?;
        let server_addr = server_socket.local_addr()?;
        let client_socket = NetemUdpSocket::bind(any, netem.clone())?;

        let cfg = QuicConfig::default();
        let shared = Arc::new(cfg.clone());
        let tls = cfg.tls()?;
        let server = QuicEndpoint::server_with_socket(
            shared.clone(),
            shared.server(tls.server),
            server_socket.clone(),
        )?;
        let client_crypto = shared
            .client_crypto_for(&tls.fingerprint)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let client = QuicEndpoint::client_with_socket(
            shared.clone(),
            shared.client(client_crypto),
            client_socket.clone(),
        )?;

        // 服务端必须被驱动，否则连「包被丢光」都观察不到。
        let accept = tokio::spawn({
            let server = server.clone();
            async move { server.accept("server").await }
        });

        let connect = tokio::time::timeout(
            Duration::from_secs(5),
            client.connect("client", server_addr),
        )
        .await;
        let connect_failed = match connect {
            // 超时或握手失败都算「损伤生效了」。
            Err(_elapsed) => true,
            Ok(Err(_)) => true,
            Ok(Ok(_)) => false,
        };
        assert!(
            connect_failed,
            "100% 丢包下握手居然成功了 —— 损伤没有落到 QUIC 报文上，netem 对比全部作废"
        );

        let stats = netem.stats();
        assert!(
            stats.offered > 0 && stats.dropped_loss > 0,
            "netem 一条都没丢（offered={} dropped={}）：损伤没生效",
            stats.offered,
            stats.dropped_loss
        );

        accept.abort();
        client.close(0, "test");
        server.close(0, "test");
        client_socket.close();
        server_socket.close();
        Ok(())
    }
}
