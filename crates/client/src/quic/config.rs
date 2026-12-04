//! QUIC 数据面：配置层。

use std::sync::Arc;
use std::time::Duration;

use quinn::crypto::rustls::QuicServerConfig;

/// 可选的拥塞控制算法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CongestionChoice {
    /// BBRv3。吞吐优先，不把丢包当拥塞信号。
    Bbr,
    /// 类立方增长。Linux TCP 默认算法，保守、对接收端友好。
    Cubic,
    /// 新 Reno。最保守，作为最后兜底。
    Reno,
}

impl CongestionChoice {
    /// 从配置字符串解析；未识别时回退到 Bbr（默认值即 BBR）。
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cubic" => Self::Cubic,
            "reno" | "newreno" => Self::Reno,
            // 含未知值在内一律走 BBR：调用方传的是「期望」，静默退回
            _ => Self::Bbr,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bbr => "bbr",
            Self::Cubic => "cubic",
            Self::Reno => "reno",
        }
    }
}

/// 生产环境的 TLS 身份：自签证书 + 它的指纹。
pub struct QuicTls {
    pub server: quinn::crypto::rustls::QuicServerConfig,
    /// 本端证书的 SHA-256 指纹，小写十六进制。
    pub fingerprint: String,
}

impl std::fmt::Debug for QuicTls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuicTls")
            .field("fingerprint", &self.fingerprint)
            .finish()
    }
}

/// 只接受**指定指纹**的对端证书。
#[derive(Debug)]
struct PinPeer {
    expected: String,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl rustls::client::danger::ServerCertVerifier for PinPeer {
    fn verify_server_cert(
        &self,
        end_entity: &rustls_pki_types::CertificateDer<'_>,
        _intermediates: &[rustls_pki_types::CertificateDer<'_>],
        _server_name: &rustls_pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls_pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let actual = fingerprint_of(end_entity.as_ref());
        if actual != self.expected {
            // 指纹不符就是有人在冒充：宁可这条 Peer 退回 SCTP，
            return Err(rustls::Error::General(format!(
                "对端证书指纹不符：期望 {}，实际 {actual}",
                self.expected
            )));
        }
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls_pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls_pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// 证书 DER 的 SHA-256，小写十六进制。
fn fingerprint_of(der: &[u8]) -> String {
    // 用 `ring` 而不是另加 `sha2`：ring 已经因为 rustls 在树里了，
    let digest = ring::digest::digest(&ring::digest::SHA256, der);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// QUIC 数据面配置。
#[derive(Debug, Clone)]
pub struct QuicConfig {
    pub congestion: CongestionChoice,
    /// 服务端握手超时。太长会让对端已死时长时间占着资源。
    pub handshake_timeout: Duration,
    /// 单个流/连接的空闲超时。太短会在 NAT rebinding 期间误杀连接。
    pub idle_timeout: Duration,
    /// DATAGRAM 发送缓冲（字节）。`None` 表示关闭 DATAGRAM 协商。
    pub datagram_send_buffer: Option<usize>,
    /// DATAGRAM 接收缓冲（字节）。`None` 表示关闭 DATAGRAM 协商。
    pub datagram_receive_buffer: Option<usize>,
    /// 最大并发双向流。TCP 业务按会话占一条流。
    pub max_concurrent_bidi_streams: u32,
    /// 主动连接对端的超时。QUIC 走 ICE 探明的地址，打不通是常态
    pub connect_timeout: Duration,
}

impl Default for QuicConfig {
    fn default() -> Self {
        Self {
            congestion: CongestionChoice::Bbr,
            // 握手要穿过 NAT 打洞，20s 给足余量；再长也只影响失败路径。
            handshake_timeout: Duration::from_secs(20),
            // 30s 与 SCTP keep-alive 同量级；QUIC 靠 ping 保活。
            idle_timeout: Duration::from_secs(30),
            // UDP 业务按 `udp_proxy.rs` 的 UDP_BUFFER_SIZE(64KB) 对齐。
            datagram_send_buffer: Some(256 * 1024),
            datagram_receive_buffer: Some(256 * 1024),
            // 与现有代理并发能力同量级，见 service_manager 的连接上限。
            max_concurrent_bidi_streams: 256,
            // 打不通就退回 SCTP，没必要让整个建连卡满握手超时。
            connect_timeout: Duration::from_secs(5),
        }
    }
}

impl QuicConfig {
    pub fn connect_timeout(&self) -> Duration {
        self.connect_timeout
    }

    /// 生成一套自签 TLS 身份（服务端 + 客户端配置 + 指纹）。
    pub fn tls(&self) -> anyhow::Result<QuicTls> {
        let cert = rcgen::generate_simple_self_signed(vec!["taromesh".to_owned()])
            .map_err(|e| anyhow::anyhow!("生成自签证书失败: {e}"))?;
        let der = cert.cert.der().to_vec();
        let fingerprint = fingerprint_of(&der);

        let mut server_tls = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![rustls_pki_types::CertificateDer::from(der.clone())],
                rustls_pki_types::PrivateKeyDer::from(rustls_pki_types::PrivatePkcs8KeyDer::from(
                    cert.key_pair.serialize_der(),
                )),
            )
            .map_err(|e| anyhow::anyhow!("服务端证书装配失败: {e}"))?;
        server_tls.alpn_protocols = vec![b"taromesh".to_vec()];
        let server = quinn::crypto::rustls::QuicServerConfig::try_from(server_tls)
            .map_err(|e| anyhow::anyhow!("QUIC 服务端 TLS 配置失败: {e}"))?;

        Ok(QuicTls {
            server,
            fingerprint,
        })
    }

    /// 客户端配置。`expected_fingerprint` 为 `None` 时不校验证书——
    fn client_builder(
        &self,
        expected_fingerprint: Option<&str>,
    ) -> anyhow::Result<quinn::crypto::rustls::QuicClientConfig> {
        let mut tls = rustls::ClientConfig::builder()
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"taromesh".to_vec()];
        if let Some(expected) = expected_fingerprint {
            tls.dangerous().set_certificate_verifier(Arc::new(PinPeer {
                expected: expected.to_owned(),
                provider: Arc::new(rustls::crypto::ring::default_provider()),
            }));
        }
        quinn::crypto::rustls::QuicClientConfig::try_from(tls)
            .map_err(|e| anyhow::anyhow!("QUIC 客户端 TLS 配置失败: {e}"))
    }

    /// 连到指定对端时的客户端配置：校验它的证书指纹。
    pub fn client_for(&self, expected_fingerprint: &str) -> anyhow::Result<quinn::ClientConfig> {
        Ok(self.client(self.client_crypto_for(expected_fingerprint)?))
    }

    /// 同 [`Self::client_for`]，但只返回 TLS 部分。
    pub fn client_crypto_for(
        &self,
        expected_fingerprint: &str,
    ) -> anyhow::Result<quinn::crypto::rustls::QuicClientConfig> {
        self.client_builder(Some(expected_fingerprint))
    }

    /// 构造 quinn 的 `TransportConfig`。
    pub fn transport_config(&self) -> Arc<quinn::TransportConfig> {
        let mut transport = quinn::TransportConfig::default();

        transport.max_concurrent_bidi_streams(self.max_concurrent_bidi_streams.into());
        // UDP 业务走 DATAGRAM 不占流，这里**不**开单向流。
        transport.max_concurrent_uni_streams(0u32.into());

        transport.max_idle_timeout(Some(idle_timeout_of(self.idle_timeout)));
        // 10s 一次 keep-alive：NAT 表项与中间盒的 UDP 超时通常在 30s 以上，
        transport.keep_alive_interval(Some(Duration::from_secs(10)));

        // 初始 RTT 猜大一点。默认 333ms 在 TURN 中继（典型 40~120ms）下
        transport.initial_rtt(Duration::from_millis(100));

        // QUIC 的 **初始 MTU**：默认 1200 会让「TUN 1280 + WG 32 + 代理 12」
        transport.initial_mtu(1452);

        // `None` = 不启用 DATAGRAM 协商，QUIC 会与对端自动协商降级。
        transport.datagram_receive_buffer_size(self.datagram_receive_buffer);
        transport.datagram_send_buffer_size(self.datagram_send_buffer.unwrap_or(0));

        // 窗口：BBR 自己算 cwnd，但连接级 send_window / 接收窗口仍是硬上限。
        let window = quinn::VarInt::from_u32(16 * 1024 * 1024);
        transport.send_window(16 * 1024 * 1024);
        transport.stream_receive_window(window);
        transport.receive_window(window);

        // 注意：QUIC 固定位 greasing 在 `EndpointConfig` 上关闭，
        transport.congestion_controller_factory(match self.congestion {
            CongestionChoice::Bbr => {
                congestion_factory(Arc::new(quinn::congestion::BbrConfig::default()))
            }
            CongestionChoice::Cubic => {
                congestion_factory(Arc::new(quinn::congestion::CubicConfig::default()))
            }
            CongestionChoice::Reno => {
                congestion_factory(Arc::new(quinn::congestion::NewRenoConfig::default()))
            }
        });

        Arc::new(transport)
    }

    /// 由服务端 TLS 配置构造 quinn 的服务端配置。
    pub fn server(&self, crypto: QuicServerConfig) -> quinn::ServerConfig {
        let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(crypto));
        cfg.transport_config(self.transport_config());
        cfg
    }

    /// 与 [`Self::server`] 相同，但复用**同一份**证书（`Arc` 共享）。
    pub fn server_shared(&self, crypto: Arc<QuicServerConfig>) -> quinn::ServerConfig {
        let mut cfg = quinn::ServerConfig::with_crypto(crypto);
        cfg.transport_config(self.transport_config());
        cfg
    }

    /// 构造 quinn 的客户端配置。
    pub fn client(&self, crypto: quinn::crypto::rustls::QuicClientConfig) -> quinn::ClientConfig {
        let mut cfg = quinn::ClientConfig::new(Arc::new(crypto));
        cfg.transport_config(self.transport_config());
        cfg
    }
}

/// 把 `Duration` 夹到 quinn 能表示的范围内，绝不 panic。
fn idle_timeout_of(d: Duration) -> quinn::IdleTimeout {
    quinn::IdleTimeout::try_from(d).unwrap_or(
        quinn::IdleTimeout::try_from(Duration::from_secs(86_400)).expect("24 小时必然可表示"),
    )
}

/// 抹掉具体的 `ControllerFactory` 类型，得到 trait object。
fn congestion_factory(
    factory: Arc<dyn quinn::congestion::ControllerFactory + Send + Sync>,
) -> Arc<dyn quinn::congestion::ControllerFactory + Send + Sync> {
    factory
}
