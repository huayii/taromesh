//! **决定性实验**：在有 RTT、有丢包的链路上，对比 SCTP 与 QUIC 的三种拥塞控制。

use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::anyhow;

use crate::netem::{Netem, NetemConfig};

use super::config::{CongestionChoice, QuicConfig};
use super::netem_socket::NetemUdpSocket;
use super::transport::QuicEndpoint;

/// 与 `netem_sweep.ps1 -Tier loss` 完全一致的一组参数。
const LINK_BPS: u64 = 20_000_000;
const LINK_DELAY_MS: u64 = 20;
const LINK_QUEUE: usize = 100;
const LINK_SEED: u64 = 1;

/// 一行结果。
#[derive(Clone)]
struct Row {
    label: String,
    elapsed: Duration,
    got: usize,
    mbps: f64,
    /// netem 侧的丢包统计，用来验证损伤真的生效。
    dropped_loss: u64,
    offered: u64,
}

/// 造一组带 netem 的回环端点。
fn ab_pair(
    choice: CongestionChoice,
    netem: Arc<Netem>,
) -> anyhow::Result<(
    QuicEndpoint,
    QuicEndpoint,
    SocketAddr,
    Arc<NetemUdpSocket>,
    Arc<NetemUdpSocket>,
)> {
    let (server_crypto, client_crypto) = super::bench::crypto_pair()?;

    let cfg = Arc::new(QuicConfig {
        congestion: choice,
        ..Default::default()
    });

    let loopback = SocketAddr::from(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
    let server_socket = NetemUdpSocket::bind(loopback, netem.clone())?;
    let server = QuicEndpoint::server_with_socket(
        cfg.clone(),
        cfg.server(server_crypto),
        server_socket.clone(),
    )?;
    let server_addr = server.local_addr()?;

    let client_socket = NetemUdpSocket::bind(loopback, netem)?;
    let client_cfg = cfg.client(client_crypto);
    let client = QuicEndpoint::client_with_socket(cfg, client_cfg, client_socket.clone())?;

    Ok((server, client, server_addr, server_socket, client_socket))
}

/// 带 netem 的单次传输。
async fn transfer(
    choice: CongestionChoice,
    loss_ppm: u32,
    total: usize,
    timeout: Duration,
) -> anyhow::Result<Row> {
    let netem = Netem::new(NetemConfig {
        rate_bps: LINK_BPS,
        delay_ms: LINK_DELAY_MS,
        loss_ppm,
        queue_packets: LINK_QUEUE,
        seed: LINK_SEED,
        ..Default::default()
    });
    let (server, client, server_addr, server_socket, client_socket) =
        ab_pair(choice, netem.clone())?;

    // **必须先让服务端 endpoint 被驱动**，否则客户端的 Initial 无人应答，
    let server_task = server.clone();
    let receiver = tokio::spawn(async move {
        let link = server_task.accept("server").await?;
        let (_send, mut recv) = link.accept_stream().await?;
        let mut got = 0usize;
        let mut sink = vec![0u8; 64 * 1024];
        loop {
            match recv.read(&mut sink).await? {
                None => break,
                Some(n) => got += n,
            }
        }
        Ok::<usize, anyhow::Error>(got)
    });

    let link = tokio::time::timeout(timeout, client.connect("client", server_addr))
        .await
        .map_err(|_| anyhow!("连接超时（{}s）", timeout.as_secs()))?
        .map_err(|e| anyhow!("连接失败: {e}"))?;
    let (mut send, recv) = link.open_stream().await?;

    const FRAME: usize = 8 * 1024;
    let started = Instant::now();
    let chunk = vec![0xA5_u8; FRAME];
    let mut written = 0usize;
    while written < total {
        let n = FRAME.min(total - written);
        tokio::time::timeout(timeout, send.write_all(&chunk[..n]))
            .await
            .map_err(|_| anyhow!("写入超时（已写 {written}/{total}）"))??;
        written += n;
    }
    send.finish()?;
    drop(recv);

    let got = tokio::time::timeout(timeout, receiver)
        .await
        .map_err(|_| anyhow!("服务端读取超时（已写 {written}，收到部分数据）"))?
        .map_err(|e| anyhow!("服务端 task 失败: {e}"))??;
    let elapsed = started.elapsed();

    tokio::time::sleep(Duration::from_millis(300)).await;
    let stats = netem.stats();
    link.close(0, "ab done");
    server.close(0, "ab done");
    // **必须显式关闭 socket**：它的收包跑在 `spawn_blocking` 里，而
    server_socket.close();
    client_socket.close();

    let mbps = (got as f64 * 8.0) / elapsed.as_secs_f64() / 1e6;
    Ok(Row {
        label: format!(
            "{} loss={:.2}%",
            choice.as_str(),
            loss_ppm as f64 / 10_000.0
        ),
        elapsed,
        got,
        mbps,
        dropped_loss: stats.dropped_loss,
        offered: stats.offered,
    })
}

/// 用与 SCTP 侧同尺寸的负载跑一遍 loss 阶梯。
const TOTAL: usize = 4_000_000;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "性能实验：21 组传输，约 10 分钟，需显式 --ignored 运行"]
async fn congestion_under_loss() -> anyhow::Result<()> {
    let timeout = Duration::from_secs(300);

    let mut rows = Vec::new();
    for loss_ppm in [0u32, 5_000, 10_000, 15_000, 20_000, 30_000, 50_000] {
        for choice in [
            CongestionChoice::Bbr,
            CongestionChoice::Cubic,
            CongestionChoice::Reno,
        ] {
            let row = transfer(choice, loss_ppm, TOTAL, timeout).await?;
            rows.push(row.clone());
            println!(
                "  {:<22} {:>8.1}s {:>16} {:>9.1} Mbit/s  netem 丢/投 = {}/{}",
                row.label,
                row.elapsed.as_secs_f64(),
                row.got,
                row.mbps,
                row.dropped_loss,
                row.offered
            );
        }
    }

    println!(
        "\n{:<22} {:>10} {:>16} {:>16}",
        "配置", "耗时", "实收", "吞吐 Mbit/s"
    );
    for row in &rows {
        println!(
            "{:<22} {:>9.1}s {:>16} {:>16.1}",
            row.label,
            row.elapsed.as_secs_f64(),
            row.got,
            row.mbps
        );
    }

    // 损伤必须真的生效：netem 侧要有丢包记录，且占比与配置相符。
    for row in &rows {
        if row.label.contains("loss=1.00%") {
            assert!(
                row.dropped_loss > 0,
                "loss=1% 场景下 netem 一条都没丢：损伤没生效，整张表都不可信"
            );
            let ratio = row.dropped_loss as f64 / row.offered as f64;
            assert!(
                (0.005..0.02).contains(&ratio),
                "实际丢包率 {ratio:.4} 偏离配置的 1% 太多——损伤模型没按预期工作"
            );
        }
    }
    Ok(())
}
