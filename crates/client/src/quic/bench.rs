//! QUIC 数据面 POC：验证基本可用性，并为「BBR vs Reno」提供测量装置。

use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::anyhow;

use super::config::{CongestionChoice, QuicConfig};
use super::transport::QuicEndpoint;

/// 与 E2E 用的大文件同尺寸（`db-derby-10.10.2.0-bin.zip`）。
const PAYLOAD_BYTES: usize = 19_738_899;

const FRAME: usize = 8 * 1024;

/// 测试统一超时护栏。
async fn with_deadline<F: std::future::Future>(what: &str, fut: F) -> anyhow::Result<F::Output> {
    tokio::time::timeout(Duration::from_secs(30), fut)
        .await
        .map_err(|_| anyhow!("{what} 超过 30s 未完成"))
}

/// POC 专用：接受任意证书。
#[derive(Debug)]
pub(super) struct AcceptAny;

impl rustls::client::danger::ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls_pki_types::CertificateDer<'_>,
        _intermediates: &[rustls_pki_types::CertificateDer<'_>],
        _server_name: &rustls_pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls_pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &rustls_pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &rustls_pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// 起一对回环端点，返回 `(server, client, server_addr)`。
fn loopback_pair(
    choice: CongestionChoice,
) -> anyhow::Result<(QuicEndpoint, QuicEndpoint, SocketAddr)> {
    let (server_crypto, client_crypto) = crypto_pair()?;

    let cfg = Arc::new(QuicConfig {
        congestion: choice,
        ..Default::default()
    });

    let loopback = SocketAddr::from(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
    let server = QuicEndpoint::server(loopback, cfg.clone(), cfg.server(server_crypto))?;
    let server_addr = server.local_addr()?;
    let client_cfg = cfg.client(client_crypto);
    let client = QuicEndpoint::client(loopback, cfg, client_cfg)?;
    Ok((server, client, server_addr))
}

/// 造一对自签的 QUIC TLS 配置（服务端 + 客户端）。
pub(super) fn crypto_pair() -> anyhow::Result<(
    quinn::crypto::rustls::QuicServerConfig,
    quinn::crypto::rustls::QuicClientConfig,
)> {
    let (cert, key) = self_signed();

    let mut server_tls = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .map_err(|e| anyhow!("服务端证书装配失败: {e}"))?;
    server_tls.alpn_protocols = vec![b"taromesh".to_vec()];
    let server_crypto = quinn::crypto::rustls::QuicServerConfig::try_from(server_tls)
        .map_err(|e| anyhow!("QUIC 服务端 TLS 配置失败: {e}"))?;

    let mut client_tls = rustls::ClientConfig::builder()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    client_tls.alpn_protocols = vec![b"taromesh".to_vec()];
    // POC 只验握手能否完成，不验身份：自签证书必然被真实校验拒绝。
    client_tls
        .dangerous()
        .set_certificate_verifier(Arc::new(AcceptAny));
    let client_crypto = quinn::crypto::rustls::QuicClientConfig::try_from(client_tls)
        .map_err(|e| anyhow!("QUIC 客户端 TLS 配置失败: {e}"))?;

    Ok((server_crypto, client_crypto))
}

/// 自签证书：让测试不依赖 `certs/` 目录存在。
pub(super) fn self_signed() -> (
    rustls_pki_types::CertificateDer<'static>,
    rustls_pki_types::PrivateKeyDer<'static>,
) {
    let cert =
        rcgen::generate_simple_self_signed(vec!["taromesh".to_owned()]).expect("生成自签证书");
    (
        rustls_pki_types::CertificateDer::from(cert.cert.der().to_vec()),
        rustls_pki_types::PrivateKeyDer::from(rustls_pki_types::PrivatePkcs8KeyDer::from(
            cert.key_pair.serialize_der(),
        )),
    )
}

/// 核心可用性冒烟：握手 → 双向流 → 收齐全部字节 → DATAGRAM 已协商。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quic_link_smoke() -> anyhow::Result<()> {
    let (server, client, server_addr) = loopback_pair(CongestionChoice::Bbr)?;

    let server_task = server.clone();
    let receiver = tokio::spawn(async move {
        let link = server_task.accept("server").await?;
        // 关键：服务端必须 **accept** 对端开出的流，不能自己也 open。
        let (_send, mut recv) = link.accept_stream().await?;
        let mut got = Vec::new();
        let mut sink = vec![0u8; 64 * 1024];
        // quinn 的 `read` 用 `None` 表示 FIN（不是 `Some(0)`），
        loop {
            match recv.read(&mut sink).await? {
                None => break,
                Some(n) => got.extend_from_slice(&sink[..n]),
            }
        }
        Ok::<Vec<u8>, anyhow::Error>(got)
    });

    let link = with_deadline("client.connect", client.connect("client", server_addr)).await??;
    let (mut send, recv) = link.open_stream().await?;
    let payload: Vec<u8> = (0..64 * 1024).map(|i| i as u8).collect();
    send.write_all(&payload).await?;
    send.finish()?;
    // 显式关掉读半部：让它活到作用域末尾的话，drop 时发的 STOP_SENDING
    drop(recv);

    let got = with_deadline("服务端读完整条流", receiver)
        .await
        .map_err(|e| anyhow!("{e}（客户端已 finish，对端仍等不到 FIN）"))?
        .map_err(|e| anyhow!("服务端 task 失败: {e}"))?
        .map_err(|e| anyhow!("服务端读流出错: {e}"))?;

    assert_eq!(got.len(), payload.len(), "流长度不符");
    assert_eq!(got, payload, "流内容不符");
    assert!(
        link.max_datagram_size().is_some(),
        "DATAGRAM 未协商，UDP 业务将无法承载"
    );

    // 必须显式关闭：连接还活着时 endpoint drop 不会让 tokio runtime 收敛，
    link.close(0, "smoke done");
    server.close(0, "smoke done");
    Ok(())
}

/// DATAGRAM 语义：超长必须**立即失败**而不是静默丢或阻塞。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_datagram_fails_fast() -> anyhow::Result<()> {
    let (server, client, server_addr) = loopback_pair(CongestionChoice::Bbr)?;
    let server_task = server.clone();
    let accept = tokio::spawn(async move { server_task.accept("server").await });

    let link = with_deadline("client.connect", client.connect("client", server_addr)).await??;
    let _ = with_deadline("server.accept", accept).await???;

    let max = link
        .max_datagram_size()
        .ok_or_else(|| anyhow!("DATAGRAM 未协商"))?;
    assert!(max > 0, "协商出的 DATAGRAM 上限不应为 0");
    tracing::debug!(max, "协商出的 DATAGRAM 上限（乐观值，非硬上限）");

    let started = Instant::now();
    let result = link.send_datagram(&vec![0u8; max + 1024]);
    assert!(
        result.is_err(),
        "超长 DATAGRAM（上限 {max} + 1024）应被拒绝"
    );
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "超长 DATAGRAM 必须快速失败，耗时 {:?}",
        started.elapsed()
    );

    // 「上限之内可以发」由 `datagram_roundtrip_preserves_bytes` 覆盖——

    link.close(0, "done");
    server.close(0, "done");
    Ok(())
}

/// DATAGRAM 端到端：内容逐字节保持。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn datagram_roundtrip_preserves_bytes() -> anyhow::Result<()> {
    let (server, client, server_addr) = loopback_pair(CongestionChoice::Bbr)?;
    let server_task = server.clone();
    let accept = tokio::spawn(async move {
        let link = server_task.accept("server").await?;
        // `read_datagram` 直接返回 `Bytes`，无需再解包。
        Ok::<_, anyhow::Error>(link.connection().read_datagram().await?)
    });

    let link = with_deadline("client.connect", client.connect("client", server_addr)).await??;
    let payload: Vec<u8> = (0..1024).map(|i| (i % 251) as u8).collect();
    link.send_datagram(&payload)?;

    let got = with_deadline("服务端收 DATAGRAM", accept)
        .await
        .map_err(|e| anyhow!("{e}"))?
        .map_err(|e| anyhow!("accept 失败: {e}"))?
        .map_err(|e| anyhow!("读 DATAGRAM 失败: {e}"))?;
    assert_eq!(got.to_vec(), payload, "DATAGRAM 内容不符");

    link.close(0, "done");
    server.close(0, "done");
    Ok(())
}

/// 性能实验：同一份负载，三种拥塞控制各跑一遍。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "性能实验，需显式 --ignored 运行"]
async fn bench_congestion_controllers() -> anyhow::Result<()> {
    let mut rows = Vec::new();
    for choice in [
        CongestionChoice::Bbr,
        CongestionChoice::Cubic,
        CongestionChoice::Reno,
    ] {
        let (elapsed, got) = transfer(choice, PAYLOAD_BYTES).await?;
        assert_eq!(
            got,
            PAYLOAD_BYTES,
            "{} 未传完：收到 {got}/{PAYLOAD_BYTES}",
            choice.as_str()
        );
        let mbps = (got as f64 * 8.0) / elapsed.as_secs_f64() / 1e6;
        rows.push((choice, elapsed, got, mbps));
    }

    println!(
        "\n{:<10} {:>10} {:>16} {:>14}",
        "拥塞控制", "耗时", "实收", "吞吐 Mbit/s"
    );
    for (choice, elapsed, got, mbps) in &rows {
        println!(
            "{:<10} {:>9.2}s {:>16} {:>14.1}",
            choice.as_str(),
            elapsed.as_secs_f64(),
            got,
            mbps
        );
    }
    Ok(())
}

/// 单次传输。返回 `(耗时, 服务端实收字节)`。
async fn transfer(choice: CongestionChoice, total: usize) -> anyhow::Result<(Duration, usize)> {
    let (server, client, server_addr) = loopback_pair(choice)?;

    let server_task = server.clone();
    let receiver = tokio::spawn(async move {
        let link = server_task.accept("server").await?;
        // 关键：服务端必须 **accept** 对端开出的流，不能自己也 open。
        let (_send, mut recv) = link.accept_stream().await?;
        let mut got = 0usize;
        let mut sink = vec![0u8; FRAME * 8];
        loop {
            match recv.read(&mut sink).await? {
                None => break,
                Some(n) => got += n,
            }
        }
        Ok::<usize, anyhow::Error>(got)
    });

    let link = with_deadline("client.connect", client.connect("client", server_addr)).await??;
    let (mut send, recv) = link.open_stream().await?;

    let started = Instant::now();
    let chunk = vec![0xA5_u8; FRAME];
    let mut written = 0usize;
    while written < total {
        let n = FRAME.min(total - written);
        send.write_all(&chunk[..n]).await?;
        written += n;
    }
    send.finish()?;
    drop(recv);

    // 等对端读完再收尾，否则 `elapsed` 会把「本地写完」当成「传输完成」。
    let got = with_deadline("服务端读完", receiver)
        .await
        .map_err(|e| anyhow!("{e}"))?
        .map_err(|e| anyhow!("服务端 task 失败: {e}"))?
        .map_err(|e| anyhow!("服务端读流出错: {e}"))?;
    let elapsed = started.elapsed();

    // 等最后一批 ACK 与流控更新发出去，统计才有意义。
    tokio::time::sleep(Duration::from_millis(200)).await;
    link.close(0, "bench done");
    server.close(0, "bench done");
    Ok((elapsed, got))
}
