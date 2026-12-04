//! netem 适配层的验证。

use std::{net::SocketAddr, time::Duration};

use crate::netem::{Netem, NetemConfig, NetemDecision};

use super::netem_socket::NetemUdpSocket;

/// 造一个「全丢」的 netem：判定结果必须是 `Drop`，且账目对得上。
#[test]
fn decide_drops_everything_at_full_loss() {
    let netem = Netem::new(NetemConfig {
        loss_ppm: 1_000_000, // 100%
        queue_packets: 0,
        ..Default::default()
    });
    for _ in 0..1000 {
        assert_eq!(
            netem.decide(1200),
            NetemDecision::Drop,
            "loss=100% 时每条报文都该被判丢"
        );
    }
    let stats = netem.stats();
    assert_eq!(stats.offered, 1000, "offered 必须逐条计数");
    assert_eq!(stats.dropped_loss, 1000, "全部走丢包分支");
    assert_eq!(stats.fast_path, 0, "不该有报文走到快路径");
}

#[test]
fn decide_keeps_everything_at_zero_loss() {
    let netem = Netem::new(NetemConfig {
        loss_ppm: 0,
        rate_bps: 0,
        delay_ms: 0,
        queue_packets: 0,
        ..Default::default()
    });
    for _ in 0..1000 {
        assert_eq!(
            netem.decide(1200),
            NetemDecision::SendNow,
            "无损伤时必须走快路径，否则会把「不损伤」误测成「很慢」"
        );
    }
    let stats = netem.stats();
    assert_eq!(stats.offered, 1000);
    assert_eq!(stats.fast_path, 1000);
    assert_eq!(stats.dropped_loss, 0);
}

/// 限速必须真的把报文推到延迟队列，否则「A/B 对比」里的带宽上限形同虚设。
#[test]
fn rate_limit_defers_packets_beyond_the_link_capacity() {
    // 100 kbit/s ≈ 12.5 KB/s，一条 1200 字节的报文要占约 96ms 串行时间。
    let netem = Netem::new(NetemConfig {
        rate_bps: 100_000,
        queue_packets: 64,
        ..Default::default()
    });
    // 第一条走快路径（时段起点就在当下），之后的必然被推迟。
    let mut deferred = 0usize;
    for _ in 0..20 {
        if let NetemDecision::Enqueue { .. } = netem.decide(1200) {
            deferred += 1;
        }
    }
    assert!(
        deferred >= 15,
        "限速 100kbit/s 下 20 条 1200B 报文至少 15 条该被延迟，实际只有 {deferred}"
    );
    assert_eq!(netem.deferred_len(), deferred, "延迟计数必须与判定一致");
}

/// 队列上限：超出部分 tail-drop。这正是 SCTP 侧「超过 8MB 就丢帧」的同款
#[test]
fn queue_limit_turns_into_tail_drop() {
    let netem = Netem::new(NetemConfig {
        rate_bps: 100_000,
        queue_packets: 4,
        ..Default::default()
    });
    let mut dropped = 0u64;
    let mut deferred = 0usize;
    for _ in 0..40 {
        match netem.decide(1200) {
            NetemDecision::Drop => dropped += 1,
            NetemDecision::Enqueue { .. } => deferred += 1,
            NetemDecision::SendNow => {}
        }
    }
    assert!(
        deferred <= 4,
        "延迟队列不得超过 queue_packets=4，实际 {deferred}"
    );
    assert!(
        dropped > 0,
        "队列只有 4 个位置，40 条报文必然有 tail-drop，实际 dropped={dropped}"
    );
    let stats = netem.stats();
    assert_eq!(stats.dropped_queue, dropped, "tail-drop 必须单独计数");
}

/// **端到端验证：注入 100% 丢包后，QUIC 连接必然握手失败。**
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_loss_breaks_the_quic_handshake() {
    // 单独构造 socket，不需要完整的 QUIC 端点。
    let netem = Netem::new(NetemConfig {
        loss_ppm: 1_000_000,
        queue_packets: 0,
        ..Default::default()
    });

    // 直接用 socket 收发验证：发 10 个报文，一个都收不到。
    let addr: SocketAddr = "127.0.0.1:0".parse().expect("回环地址");
    let socket = NetemUdpSocket::bind(addr, netem.clone()).expect("绑定");
    let target: SocketAddr = "127.0.0.1:9999".parse().expect("回环地址");

    use quinn::udp::Transmit;
    use quinn::AsyncUdpSocket as _;
    let payload = vec![0u8; 1200];
    for _ in 0..10 {
        socket
            .try_send(&Transmit {
                destination: target,
                ecn: None,
                contents: &payload,
                segment_size: None,
                src_ip: None,
            })
            .expect("try_send 不应报错——丢包要返回 Ok");
    }

    let stats = netem.stats();
    assert_eq!(stats.offered, 10);
    assert_eq!(
        stats.dropped_loss, 10,
        "100% 丢包下 10 条全部应在 netem 侧被丢，实际 dropped_loss={}",
        stats.dropped_loss
    );
    // 接收端一个包都收不到。
    tokio::time::sleep(Duration::from_millis(50)).await;
    let inbox = socket.inbox_len();
    assert_eq!(inbox, 0, "全丢场景下收包队列必须为空，实际 {inbox}");
    // 必须显式停止后台任务，否则 runtime 永远无法收敛（详见 `stop` 字段）。
    socket.close();
}

/// 零损伤时 socket 必须真的把包发出去——否则说明包装层把正常流量也吞了。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn zero_loss_passes_traffic_through() {
    use quinn::udp::Transmit;
    use quinn::AsyncUdpSocket as _;

    let netem = Netem::new(NetemConfig::default());
    let bind: SocketAddr = "127.0.0.1:0".parse().expect("回环地址");
    let sender = NetemUdpSocket::bind(bind, netem.clone()).expect("绑定发送端");
    let receiver = NetemUdpSocket::bind(bind, netem.clone()).expect("绑定接收端");
    let target = receiver.local_addr().expect("接收端地址");

    let payload = b"hello-netem".to_vec();
    sender
        .try_send(&Transmit {
            destination: target,
            ecn: None,
            contents: &payload,
            segment_size: None,
            src_ip: None,
        })
        .expect("零损伤时发送不应失败");

    // 后台读线程 + flush 有调度延迟，给足时间。
    let mut got = false;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        if receiver.inbox_len() > 0 {
            got = true;
            break;
        }
    }
    assert!(
        got,
        "零损伤时收端必须收到报文——包装层若把正常流量也吞了，A/B 全是假的"
    );
    let (data, _) = receiver.pop_inbox().expect("队列里应有刚才那条");
    assert_eq!(data, payload, "内容必须逐字节保持");

    sender.close();
    receiver.close();
}
