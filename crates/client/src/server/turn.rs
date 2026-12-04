//! 内嵌 turn-server（turn-rs 的纯 Rust TURN 实现）。

use std::{collections::HashMap, net::SocketAddr};

use anyhow::{bail, Context, Result};
use appconfig::TurnConfig;
use common::ServerNodeInfo;
use tracing::{info, warn};
use turn_server::{
    config::{Auth, Config, Interface, Server},
    service::session::ports::PortRange,
};

/// 派生内嵌 TURN 任务；返回后 TURN 在后台长期运行。
pub fn spawn(
    config: &TurnConfig,
    server_info: &ServerNodeInfo,
    https_port: Option<u16>,
) -> Result<()> {
    let config = build(config, server_info, https_port)?;
    let realm = config.server.realm.clone();
    let interfaces = config.server.interfaces.len();
    info!(%realm, interfaces, "启动内嵌 TURN 中继");
    tokio::spawn(async move {
        if let Err(error) = turn_server::start_server(config).await {
            warn!(%error, "内嵌 TURN 中继退出；组网与 HTTP 发布继续运行");
        }
    });
    Ok(())
}

/// TURN 控制连接的读空闲上限（秒）。
const TURN_IDLE_TIMEOUT_SECS: u32 = 600;

fn build(
    config: &TurnConfig,
    server_info: &ServerNodeInfo,
    https_port: Option<u16>,
) -> Result<Config> {
    let external = super::external_ip(&config.external_ip, server_info)?;

    let mut interfaces = Vec::new();
    let udp = parse_listen(&config.udp_listen, 3478, "[Turn] udp_listen")?;
    interfaces.push(Interface::Udp {
        listen: udp,
        external: SocketAddr::new(external, udp.port()),
        idle_timeout: TURN_IDLE_TIMEOUT_SECS,
        mtu: 1500,
    });
    let tcp = parse_listen(&config.tcp_listen, 3478, "[Turn] tcp_listen")?;
    interfaces.push(Interface::Tcp {
        listen: tcp,
        external: SocketAddr::new(external, tcp.port()),
        idle_timeout: TURN_IDLE_TIMEOUT_SECS,
        ssl: None,
    });

    // 443 复用器转发进来的明文 TURN/TCP。对外地址写 443，让
    if let Some(port) = https_port {
        let internal = parse_listen(
            &config.internal_tcp_listen,
            53490,
            "[Turn] internal_tcp_listen",
        )?;
        interfaces.push(Interface::Tcp {
            listen: internal,
            external: SocketAddr::new(external, port),
            idle_timeout: TURN_IDLE_TIMEOUT_SECS,
            ssl: None,
        });
    }

    let mut static_credentials = HashMap::new();
    let username = config.username.trim();
    let password = config.password.trim();
    if !username.is_empty() && !password.is_empty() {
        static_credentials.insert(username.to_owned(), password.to_owned());
    }
    let static_auth_secret = config.static_auth_secret.trim();
    if static_credentials.is_empty() && static_auth_secret.is_empty() {
        bail!("[Turn] enabled=1 时必须配置 username/password，或配置 static_auth_secret");
    }

    let begin = config.relay_port_begin;
    let end = config.relay_port_end;
    if begin == 0 || end < begin {
        bail!("[Turn] 中继端口范围非法: {begin}-{end}");
    }

    let mut server = Server::default();
    server.realm = if config.realm.trim().is_empty() {
        "taromesh".to_owned()
    } else {
        config.realm.trim().to_owned()
    };
    // turn-server 的 PortRange 语义是「闭区间」，与它文档里的
    server.port_range = PortRange::from(begin..end);
    server.interfaces = interfaces;

    let auth = Auth {
        static_credentials,
        static_auth_secret: (!static_auth_secret.is_empty()).then(|| static_auth_secret.to_owned()),
        ..Auth::default()
    };

    Ok(Config {
        server,
        api: None,
        prometheus: None,
        hooks: None,
        log: Default::default(),
        auth,
    })
}

fn parse_listen(value: &str, default_port: u16, field: &str) -> Result<SocketAddr> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(SocketAddr::from(([0, 0, 0, 0], default_port)));
    }
    value
        .parse()
        .with_context(|| format!("{field} 不是合法监听地址: {value}"))
}

#[cfg(test)]
mod tests {
    use super::{build, parse_listen};
    use appconfig::TurnConfig;
    use common::ServerNodeInfo;
    use std::net::SocketAddr;
    use std::time::Duration;
    use turn_server::config::{Auth, Config, Interface, Server};
    use turn_server::service::session::ports::PortRange;

    fn info() -> ServerNodeInfo {
        ServerNodeInfo {
            addr4: "203.0.113.10".to_owned(),
            addr6: String::new(),
            domain: String::new(),
            port_range_begin: None,
            port_range_end: None,
        }
    }

    #[test]
    fn builds_interfaces_with_443_reuse() {
        let mut config = TurnConfig {
            enabled: true,
            udp_listen: "0.0.0.0:3478".to_owned(),
            tcp_listen: "0.0.0.0:3478".to_owned(),
            internal_tcp_listen: "127.0.0.1:53490".to_owned(),
            username: "u".to_owned(),
            password: "p".to_owned(),
            relay_port_begin: 50000,
            relay_port_end: 50100,
            ..TurnConfig::default()
        };
        let built = build(&config, &info(), Some(443)).expect("合法配置应能构建");
        assert_eq!(built.server.interfaces.len(), 3);
        assert_eq!(built.server.port_range.start(), 50000);
        assert_eq!(built.server.port_range.end(), 50100);
        // idle_timeout 必须**显著大于**客户端 Refresh 周期（60 秒）：否则
        for interface in &built.server.interfaces {
            let idle = match interface {
                Interface::Udp { idle_timeout, .. } | Interface::Tcp { idle_timeout, .. } => {
                    *idle_timeout
                }
            };
            assert!(
                idle > 60,
                "idle_timeout={idle} 必须大于客户端 60 秒的 Refresh 周期"
            );
        }
        assert_eq!(
            built.auth.static_credentials.get("u").map(String::as_str),
            Some("p")
        );

        config.username.clear();
        config.password.clear();
        assert!(build(&config, &info(), None).is_err(), "无凭据必须拒绝启动");
    }

    #[test]
    fn parses_listen_defaults_and_rejects_garbage() {
        assert_eq!(
            parse_listen("", 3478, "x").unwrap(),
            "0.0.0.0:3478".parse().unwrap()
        );
        assert!(parse_listen("not-an-addr", 3478, "x").is_err());
    }

    /// 两个真实 TURN 客户端经过内嵌 turn-server 互发数据：
    #[tokio::test]
    async fn embedded_turn_relays_between_two_clients() -> anyhow::Result<()> {
        let listener = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let listen = listener.local_addr()?;
        drop(listener);

        let mut credentials = std::collections::HashMap::new();
        credentials.insert("u".to_owned(), "p".to_owned());
        let config = Config {
            server: Server {
                realm: "taromesh.test".to_owned(),
                interfaces: vec![Interface::Udp {
                    listen,
                    external: listen,
                    idle_timeout: 30,
                    mtu: 1500,
                }],
                port_range: PortRange::from(40000..40100),
                ..Server::default()
            },
            auth: Auth {
                static_credentials: credentials,
                ..Auth::default()
            },
            ..Config::default()
        };
        tokio::spawn(async move {
            if let Err(error) = turn_server::start_server(config).await {
                eprintln!("内置 TURN 服务器退出: {error}");
            }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;

        let relay = common::RelayServer {
            url: format!("turn:127.0.0.1:{}?transport=udp", listen.port()),
            username: "u".to_owned(),
            credential: "p".to_owned(),
        };
        let bind: SocketAddr = "0.0.0.0:0".parse().unwrap();
        let mut a = crate::turn::TurnClient::connect(&relay, bind).await?;
        let mut b = crate::turn::TurnClient::connect(&relay, bind).await?;
        eprintln!("relayed a={} b={}", a.relayed_addr, b.relayed_addr);

        // 两个方向都要能送达。真实 ICE 会双向发检查，先让双方都建立权限。
        b.send_to(a.relayed_addr, b"b->a".to_vec())?;
        a.send_to(b.relayed_addr, b"a->b".to_vec())?;

        let mut got_a = None;
        let mut got_b = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        while got_a.is_none() || got_b.is_none() {
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::select! {
                packet = a.recv() => {
                    if let Some(packet) = packet {
                        eprintln!("a 收到 {:?} from {}", packet.data, packet.peer_addr);
                        got_a = Some(packet.data);
                    }
                }
                packet = b.recv() => {
                    if let Some(packet) = packet {
                        eprintln!("b 收到 {:?} from {}", packet.data, packet.peer_addr);
                        got_b = Some(packet.data);
                    }
                }
            }
        }
        assert_eq!(got_a.as_deref(), Some(&b"b->a"[..]), "b → a 未送达");
        assert_eq!(got_b.as_deref(), Some(&b"a->b"[..]), "a → b 未送达");
        a.close().await?;
        b.close().await?;
        Ok(())
    }

    /// 用真实 RtcEngine 走一遍「仅 Relay 候选者」的 ICE → DTLS → SCTP，
    async fn run_relay_only_webrtc(transport: &str) -> anyhow::Result<()> {
        use crate::engine::RtcEngine;
        use std::time::Instant;

        let udp_socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let udp_listen = udp_socket.local_addr()?;
        drop(udp_socket);
        let tcp_socket = std::net::TcpListener::bind("127.0.0.1:0")?;
        let tcp_listen = tcp_socket.local_addr()?;
        drop(tcp_socket);

        let mut credentials = std::collections::HashMap::new();
        credentials.insert("u".to_owned(), "p".to_owned());
        let config = Config {
            server: Server {
                realm: "taromesh.test".to_owned(),
                interfaces: vec![
                    Interface::Udp {
                        listen: udp_listen,
                        external: udp_listen,
                        idle_timeout: 30,
                        mtu: 1500,
                    },
                    Interface::Tcp {
                        listen: tcp_listen,
                        external: tcp_listen,
                        idle_timeout: 30,
                        ssl: None,
                    },
                ],
                port_range: PortRange::from(41000..41200),
                ..Server::default()
            },
            auth: Auth {
                static_credentials: credentials,
                ..Auth::default()
            },
            ..Config::default()
        };
        tokio::spawn(async move {
            if let Err(error) = turn_server::start_server(config).await {
                eprintln!("内置 TURN 服务器退出: {error}");
            }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;

        let port = if transport == "tcp" {
            tcp_listen.port()
        } else {
            udp_listen.port()
        };
        let relay = common::RelayServer {
            url: format!("turn:127.0.0.1:{port}?transport={transport}"),
            username: "u".to_owned(),
            credential: "p".to_owned(),
        };
        let bind: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let mut turn_a = crate::turn::TurnClient::connect(&relay, bind).await?;
        let mut turn_b = crate::turn::TurnClient::connect(&relay, bind).await?;
        let (base_a, relayed_a) = (turn_a.local_addr, turn_a.relayed_addr);
        let (base_b, relayed_b) = (turn_b.local_addr, turn_b.relayed_addr);
        let mut in_a = turn_a.take_inbound();
        let mut in_b = turn_b.take_inbound();

        let mut engine_a = RtcEngine::new(Vec::<String>::new());
        engine_a.add_relayed_candidate(base_a, relayed_a)?;
        let mut engine_b = RtcEngine::new(Vec::<String>::new());
        engine_b.add_relayed_candidate(base_b, relayed_b)?;
        let (channel_tx, mut channel_rx) = tokio::sync::mpsc::channel(8);
        engine_b.set_channel_data_sender(channel_tx);
        let probe_channel = engine_a
            .create_data_channel("probe")
            .map_err(anyhow::Error::msg)?;

        let offer = engine_a.create_offer()?;
        let answer = engine_b.accept_offer(&offer)?;
        engine_a.accept_answer(&answer)?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while !(engine_a.session_connected() && engine_b.session_connected()) {
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "15 秒内未完成 DTLS/SCTP（{transport}）：a_connected={} b_connected={}",
                    engine_a.session_connected(),
                    engine_b.session_connected()
                );
            }
            let now = Instant::now();
            while let Some(packet) = engine_a.poll_transmit(now)? {
                assert_eq!(packet.source, relayed_a, "A 出站源地址应是 Relay 地址");
                turn_a.send_to(packet.destination, &packet.contents[..])?;
            }
            while let Some(packet) = engine_b.poll_transmit(now)? {
                assert_eq!(packet.source, relayed_b, "B 出站源地址应是 Relay 地址");
                turn_b.send_to(packet.destination, &packet.contents[..])?;
            }
            while let Ok(packet) = in_a.try_recv() {
                engine_a.handle_input_at(&packet.data, packet.peer_addr, relayed_a, now)?;
            }
            while let Ok(packet) = in_b.try_recv() {
                engine_b.handle_input_at(&packet.data, packet.peer_addr, relayed_b, now)?;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // DTLS/SCTP 建链完成后，真实数据面还要验证 ChannelData 的
        let payload = b"padding-check-118"; // 17 字节，必然需要补齐
        let mut sent = false;
        let mut received: Option<Vec<u8>> = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        while received.is_none() {
            if tokio::time::Instant::now() >= deadline {
                panic!("DataChannel 载荷未在 8 秒内送达（{transport}）");
            }
            let now = Instant::now();
            while let Some(packet) = engine_a.poll_transmit(now)? {
                turn_a.send_to(packet.destination, &packet.contents[..])?;
            }
            while let Some(packet) = engine_b.poll_transmit(now)? {
                turn_b.send_to(packet.destination, &packet.contents[..])?;
            }
            while let Ok(packet) = in_a.try_recv() {
                engine_a.handle_input_at(&packet.data, packet.peer_addr, relayed_a, now)?;
            }
            while let Ok(packet) = in_b.try_recv() {
                engine_b.handle_input_at(&packet.data, packet.peer_addr, relayed_b, now)?;
            }
            let _ = engine_a.poll_events().await;
            let _ = engine_b.poll_events().await;
            // 通道打开是异步的：DCEP 未完成前 write 返回"未打开"，继续驱动。
            if !sent
                && matches!(
                    engine_a.send_data(probe_channel, payload, 0, usize::MAX),
                    Ok(crate::engine::SendOutcome::Sent)
                )
            {
                sent = true;
            }
            while let Ok((_id, data)) = channel_rx.try_recv() {
                received = Some(data);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            received.as_deref(),
            Some(&payload[..]),
            "中继数据被 padding 污染"
        );

        turn_a.close().await?;
        turn_b.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn embedded_turn_relay_only_udp_connects_webrtc() -> anyhow::Result<()> {
        run_relay_only_webrtc("udp").await
    }

    #[tokio::test]
    async fn embedded_turn_relay_only_tcp_connects_webrtc() -> anyhow::Result<()> {
        run_relay_only_webrtc("tcp").await
    }

    /// 生产形态的 **TURN/TLS** 全链路：真实的 443 复用器（`server::mux`）
    #[tokio::test]
    async fn tls_mux_embedded_turn_relay_only_connects_webrtc() -> anyhow::Result<()> {
        use std::{net::SocketAddr, sync::Arc, time::Instant};

        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        use turn_server::config::{Auth, Config, Interface, Server};
        use turn_server::service::session::ports::PortRange;

        use crate::{
            engine::RtcEngine, service_manager::ServiceManager, storage::Database, turn::TurnClient,
        };

        // 预留端口（探测后立刻释放，由 TURN/mux 重新绑定）。
        let probe_udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let udp_listen = probe_udp.local_addr()?;
        drop(probe_udp);
        let free_port = || -> anyhow::Result<SocketAddr> {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
            Ok(listener.local_addr()?)
        };
        let mux_addr = free_port()?;
        let internal_addr = free_port()?;

        let mut credentials = std::collections::HashMap::new();
        credentials.insert("u".to_owned(), "p".to_owned());
        let server_config = Config {
            server: Server {
                realm: "taromesh.test".to_owned(),
                interfaces: vec![
                    Interface::Udp {
                        listen: udp_listen,
                        external: udp_listen,
                        idle_timeout: 30,
                        mtu: 1500,
                    },
                    // 对外端口写 mux 的端口：客户端实际访问的是这个端口。
                    Interface::Tcp {
                        listen: internal_addr,
                        external: SocketAddr::new(internal_addr.ip(), mux_addr.port()),
                        idle_timeout: 60,
                        ssl: None,
                    },
                ],
                port_range: PortRange::from(43000..43300),
                ..Server::default()
            },
            auth: Auth {
                static_credentials: credentials,
                ..Auth::default()
            },
            ..Config::default()
        };
        tokio::spawn(async move {
            if let Err(error) = turn_server::start_server(server_config).await {
                eprintln!("内置 TURN 服务器退出: {error}");
            }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;

        // 自签证书：TURN 客户端用 IP 连接时 rustls 不发 SNI，mux 走
        let key_pair = rcgen::KeyPair::generate()?;
        let mut params = rcgen::CertificateParams::new(vec!["turn.example.com".to_owned()])?;
        params
            .subject_alt_names
            .push(rcgen::SanType::IpAddress(std::net::IpAddr::V4(
                std::net::Ipv4Addr::LOCALHOST,
            )));
        let cert = params.self_signed(&key_pair)?;
        let cert_der = CertificateDer::from(cert.der().to_vec());
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key_pair.serialize_der()));
        let server_tls = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der], key)?;

        // 自签证书同时作为客户端的信任锚（生产用 `TAROMESH_TURN_CA_FILE`）。
        let ca_path =
            std::env::temp_dir().join(format!("taromesh-tls-turn-{}.pem", std::process::id()));
        std::fs::write(&ca_path, cert.pem())?;
        std::env::set_var("TAROMESH_TURN_CA_FILE", &ca_path);

        let database = Database::init(":memory:").await?;
        let manager = ServiceManager::new(database).await?;
        manager.set_http_domain("example.com");

        let listener = tokio::net::TcpListener::bind(mux_addr).await?;
        tokio::spawn(super::super::mux::serve(
            listener,
            Arc::new(server_tls),
            manager,
            "example.com".to_owned(),
            Some(internal_addr),
            "turn".to_owned(),
        ));

        let relay = common::RelayServer {
            url: format!("turns:127.0.0.1:{}?transport=tcp", mux_addr.port()),
            username: "u".to_owned(),
            credential: "p".to_owned(),
        };
        let bind: SocketAddr = "0.0.0.0:0".parse().unwrap();
        let mut turn_a = TurnClient::connect(&relay, bind).await?;
        let mut turn_b = TurnClient::connect(&relay, bind).await?;
        eprintln!(
            "TLS relayed a={} b={}（a base={} b base={}）",
            turn_a.relayed_addr, turn_b.relayed_addr, turn_a.local_addr, turn_b.local_addr
        );
        let (base_a, relayed_a) = (turn_a.local_addr, turn_a.relayed_addr);
        let (base_b, relayed_b) = (turn_b.local_addr, turn_b.relayed_addr);
        let mut in_a = turn_a.take_inbound();
        let mut in_b = turn_b.take_inbound();

        let mut engine_a = RtcEngine::new(Vec::<String>::new());
        engine_a.add_relayed_candidate(base_a, relayed_a)?;
        let mut engine_b = RtcEngine::new(Vec::<String>::new());
        engine_b.add_relayed_candidate(base_b, relayed_b)?;
        let (channel_tx, mut channel_rx) = tokio::sync::mpsc::channel(8);
        engine_b.set_channel_data_sender(channel_tx);
        let probe_channel = engine_a
            .create_data_channel("probe")
            .map_err(anyhow::Error::msg)?;

        let offer = engine_a.create_offer()?;
        let answer = engine_b.accept_offer(&offer)?;
        engine_a.accept_answer(&answer)?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !(engine_a.session_connected() && engine_b.session_connected()) {
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "20 秒内未完成 DTLS/SCTP（tls mux）：a_connected={} b_connected={}",
                    engine_a.session_connected(),
                    engine_b.session_connected()
                );
            }
            let now = Instant::now();
            while let Some(packet) = engine_a.poll_transmit(now)? {
                assert_eq!(packet.source, relayed_a, "A 出站源地址应是 Relay 地址");
                turn_a.send_to(packet.destination, &packet.contents[..])?;
            }
            while let Some(packet) = engine_b.poll_transmit(now)? {
                assert_eq!(packet.source, relayed_b, "B 出站源地址应是 Relay 地址");
                turn_b.send_to(packet.destination, &packet.contents[..])?;
            }
            while let Ok(packet) = in_a.try_recv() {
                engine_a.handle_input_at(&packet.data, packet.peer_addr, relayed_a, now)?;
            }
            while let Ok(packet) = in_b.try_recv() {
                engine_b.handle_input_at(&packet.data, packet.peer_addr, relayed_b, now)?;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let payload = b"tls-padding-check-3"; // 19 字节，需要补齐
        let mut sent = false;
        let mut received: Option<Vec<u8>> = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        while received.is_none() {
            if tokio::time::Instant::now() >= deadline {
                panic!("DataChannel 载荷未在 8 秒内送达（tls mux）");
            }
            let now = Instant::now();
            while let Some(packet) = engine_a.poll_transmit(now)? {
                turn_a.send_to(packet.destination, &packet.contents[..])?;
            }
            while let Some(packet) = engine_b.poll_transmit(now)? {
                turn_b.send_to(packet.destination, &packet.contents[..])?;
            }
            while let Ok(packet) = in_a.try_recv() {
                engine_a.handle_input_at(&packet.data, packet.peer_addr, relayed_a, now)?;
            }
            while let Ok(packet) = in_b.try_recv() {
                engine_b.handle_input_at(&packet.data, packet.peer_addr, relayed_b, now)?;
            }
            let _ = engine_a.poll_events().await;
            let _ = engine_b.poll_events().await;
            if !sent
                && matches!(
                    engine_a.send_data(probe_channel, payload, 0, usize::MAX),
                    Ok(crate::engine::SendOutcome::Sent)
                )
            {
                sent = true;
            }
            while let Ok((_id, data)) = channel_rx.try_recv() {
                received = Some(data);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            received.as_deref(),
            Some(&payload[..]),
            "TLS 中继数据被 padding 污染"
        );

        turn_a.close().await?;
        turn_b.close().await?;
        let _ = std::fs::remove_file(&ca_path);
        Ok(())
    }
}
