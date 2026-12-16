//! QUIC 会话层的端到端验证：一条会话 ↔ 一条流，双向帧收发。

use std::{net::SocketAddr, sync::Arc, time::Duration};

use tokio::sync::mpsc;

use crate::proxy::ProxyFrame;

use super::config::QuicConfig;
use super::session::{QuicSession, WriteProgress, PREFIX_LEN};
use super::transport::{QuicEndpoint, QuicLink};

/// 建一对已连上的 `QuicSession`（一端开、一端接都用得上）。
async fn connected_pair() -> anyhow::Result<(
    QuicSession,
    QuicSession,
    mpsc::Receiver<(String, Vec<u8>)>,
    mpsc::Receiver<(String, Vec<u8>)>,
    SocketGuard,
)> {
    let netem = crate::netem::Netem::new(Default::default());
    let loopback = "127.0.0.1:0".parse::<SocketAddr>().expect("地址");
    let server_socket = super::netem_socket::NetemUdpSocket::bind(loopback, netem.clone())?;
    let client_socket = super::netem_socket::NetemUdpSocket::bind(loopback, netem)?;

    // 守卫必须**先于任何 `?` 建好**。否则失败路径上 socket 被直接丢弃、
    let guard = SocketGuard(vec![server_socket.clone(), client_socket.clone()]);

    let cfg = Arc::new(QuicConfig::default());
    let (server_crypto, client_crypto) = super::bench::crypto_pair()?;
    let server = QuicEndpoint::server_with_socket(
        cfg.clone(),
        cfg.server(server_crypto),
        server_socket.clone(),
    )?;
    let server_addr = server.local_addr()?;
    let client = QuicEndpoint::client_with_socket(
        cfg.clone(),
        cfg.client(client_crypto),
        client_socket.clone(),
    )?;

    // 必须先让服务端 endpoint 被驱动，否则客户端握手会超时。
    let server_task = server.clone();
    let accept = tokio::spawn(async move { server_task.accept("server").await });

    let client_task = client.clone();
    let connect = tokio::spawn(async move { client_task.connect("client", server_addr).await });

    // 握手必须双端同时驱动，且**必须设超时**：quinn 的失败模式极易退化成
    let client_link: QuicLink = match tokio::time::timeout(Duration::from_secs(30), connect).await {
        Ok(Ok(Ok(link))) => link,
        Ok(Ok(Err(e))) => anyhow::bail!("客户端 connect 失败: {e:?}"),
        Ok(Err(e)) => anyhow::bail!("客户端 connect 任务异常: {e}"),
        Err(_) => anyhow::bail!("客户端 connect 超过 30s 未完成"),
    };
    let server_link: QuicLink = match tokio::time::timeout(Duration::from_secs(30), accept).await {
        Ok(Ok(Ok(link))) => link,
        Ok(Ok(Err(e))) => anyhow::bail!("服务端 accept 失败: {e:?}"),
        Ok(Err(e)) => anyhow::bail!("服务端 accept 任务异常: {e}"),
        Err(_) => anyhow::bail!("服务端 accept 超过 30s 未完成"),
    };

    let (tx_a, rx_a) = mpsc::channel(64);
    let (tx_b, rx_b) = mpsc::channel(64);
    Ok((
        QuicSession::new(
            "peer_a".to_owned(),
            client_link,
            cfg.clone(),
            tx_a,
            super::hub::QuicCaps {
                control: true,
                datagram: true,
            },
            None,
        ),
        QuicSession::new(
            "peer_b".to_owned(),
            server_link,
            cfg,
            tx_b,
            super::hub::QuicCaps {
                control: true,
                datagram: true,
            },
            None,
        ),
        rx_a,
        rx_b,
        guard,
    ))
}

/// socket 的生命周期守卫。
struct SocketGuard(Vec<Arc<super::netem_socket::NetemUdpSocket>>);

impl Drop for SocketGuard {
    fn drop(&mut self) {
        for socket in &self.0 {
            socket.close();
        }
    }
}

/// 开一条会话的便捷写法。
async fn open(session: &QuicSession, id: &str) -> anyhow::Result<()> {
    session
        .open_session(
            id,
            &ProxyFrame::OpenSession {
                session_id: id.to_owned(),
                target_port: 9090,
                service_id: None,
            },
        )
        .await?;
    Ok(())
}

/// 同步写一帧（走与生产 flush 完全相同的路径，含长度前缀）。
async fn send(session: &QuicSession, id: &str, frame: &ProxyFrame) -> anyhow::Result<()> {
    let body = frame.encode()?;
    // 完整记录 = 4 字节前缀 + 帧体。`written` 记的是这条记录的偏移。
    let total = body.len() + PREFIX_LEN;
    let mut written = 0usize;
    for _ in 0..256 {
        if written >= total {
            return Ok(());
        }
        match session.try_write_frame(id, &body, written)? {
            WriteProgress::Blocked => tokio::time::sleep(Duration::from_millis(2)).await,
            WriteProgress::Wrote(0) => {
                anyhow::bail!("空连接上却连一字节都写不进，流控状态不对")
            }
            WriteProgress::Wrote(n) => written += n,
        }
    }
    anyhow::bail!("写满一帧超时：已写 {written}/{total} 字节")
}
/// 会话归属要看 `frame.session_id()`。两者分开断言是有意的——它们是两条
async fn next_frame(
    rx: &mut mpsc::Receiver<(String, Vec<u8>)>,
) -> anyhow::Result<(String, ProxyFrame)> {
    let (peer, bytes) = tokio::time::timeout(Duration::from_secs(30), rx.recv())
        .await
        .map_err(|_| anyhow::anyhow!("30s 内没等到帧"))?
        .ok_or_else(|| anyhow::anyhow!("帧通道已关闭"))?;
    let frame = ProxyFrame::decode(&bytes)
        .map_err(|e| anyhow::anyhow!("收到的字节解不成帧: {e}（长度 {len}）", len = bytes.len()))?;
    Ok((peer, frame))
}

/// 断言一个帧属于会话 `id`，并返回它的 payload 供后续逐字节比对。
fn expect_data(frame: &ProxyFrame, id: &str) -> anyhow::Result<Vec<u8>> {
    match frame {
        ProxyFrame::Data {
            session_id,
            payload,
        } => {
            anyhow::ensure!(
                session_id == id,
                "帧被挂到了错误的会话：期望 {id}，实际 {session_id}"
            );
            Ok(payload.clone())
        }
        other => anyhow::bail!("期望 Data 帧，实际 {other:?}"),
    }
}

/// 主路径：A 开流发 `OpenSession`，B 接流并在收侧看到首帧。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_then_accept_forwards_the_first_frame() -> anyhow::Result<()> {
    let (a, b, _rx_a, mut rx_b, _guard) = connected_pair().await?;
    b.start_accept_loop();

    open(&a, "s1").await?;

    let (peer, frame) = next_frame(&mut rx_b).await?;
    assert_eq!(peer, "peer_b", "入站帧必须带上接收方的 peer 身份");
    assert_eq!(
        frame.session_id(),
        Some("s1"),
        "首帧的 session_id 必须能归属会话"
    );
    assert!(
        matches!(frame, ProxyFrame::OpenSession { .. }),
        "首帧必须原样转发给上层（它是建连指令），实际 {frame:?}"
    );

    a.shutdown(0, "done");
    b.shutdown(0, "done");
    Ok(())
}

/// 双向数据帧：8KB `Data` 帧双向往返，内容逐字节保真。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_frames_roundtrip_both_ways() -> anyhow::Result<()> {
    let (a, b, mut rx_a, mut rx_b, _guard) = connected_pair().await?;
    b.start_accept_loop();

    open(&a, "s1").await?;
    let _ = next_frame(&mut rx_b).await?; // 吃掉 OpenSession

    // A → B：8KB，正是 proxy.rs 的 BUFFER_SIZE。
    let payload_a: Vec<u8> = (0..8192).map(|i| (i % 251) as u8).collect();
    send(
        &a,
        "s1",
        &ProxyFrame::Data {
            session_id: "s1".to_owned(),
            payload: payload_a.clone(),
        },
    )
    .await?;

    let (_peer, frame) = next_frame(&mut rx_b).await?;
    let got = expect_data(&frame, "s1")?;
    assert_eq!(got.len(), payload_a.len(), "8KB 帧长度必须保真");
    assert_eq!(got, payload_a, "8KB 帧内容必须逐字节保真");

    // B → A：同一条流的反方向。TCP 代理本来就是双向的。
    let payload_b: Vec<u8> = (0..4096).map(|i| (255 - i % 251) as u8).collect();
    send(
        &b,
        "s1",
        &ProxyFrame::Data {
            session_id: "s1".to_owned(),
            payload: payload_b.clone(),
        },
    )
    .await?;

    let (peer, frame) = next_frame(&mut rx_a).await?;
    assert_eq!(peer, "peer_a", "回程帧必须带上接收方的 peer 身份");
    assert_eq!(expect_data(&frame, "s1")?, payload_b);

    a.shutdown(0, "done");
    b.shutdown(0, "done");
    Ok(())
}

/// 多帧连续：流上必须保持帧边界，不能粘包。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multiple_variable_length_frames_keep_their_boundaries() -> anyhow::Result<()> {
    let (a, b, _rx_a, mut rx_b, _guard) = connected_pair().await?;
    b.start_accept_loop();
    open(&a, "s1").await?;
    let _ = next_frame(&mut rx_b).await?; // OpenSession

    // 变长 payload：长度差异必须在解码后原样保留，否则说明按固定块读切错了。
    let sizes = [1usize, 7, 100, 4096, 8192, 12_000, 3];
    let mut sent = Vec::new();
    for (i, size) in sizes.iter().enumerate() {
        let payload: Vec<u8> = (0..*size).map(|k| ((i * 7 + k) % 251) as u8).collect();
        send(
            &a,
            "s1",
            &ProxyFrame::Data {
                session_id: "s1".to_owned(),
                payload: payload.clone(),
            },
        )
        .await?;
        sent.push(payload);
    }

    for (i, expected) in sent.iter().enumerate() {
        let (_peer, frame) = next_frame(&mut rx_b).await?;
        let got = expect_data(&frame, "s1")?;
        assert_eq!(
            got.len(),
            expected.len(),
            "第 {i} 帧长度错位（期望 {}，实际 {}）—— 流上出现粘包/拆包",
            expected.len(),
            got.len()
        );
        assert_eq!(&got, expected, "第 {i} 帧内容不符");
    }

    a.shutdown(0, "done");
    b.shutdown(0, "done");
    Ok(())
}

/// 流式分帧的长度前缀：包住 `ProxyFrame::encode()` 的整个输出。
#[test]
fn quic_stream_framing_roundtrips_exactly() -> anyhow::Result<()> {
    let payload: Vec<u8> = (0..8192).map(|i| i as u8).collect();
    let frame = ProxyFrame::Data {
        session_id: "s".to_owned(),
        payload: payload.clone(),
    };
    let body = frame.encode()?;

    // 写侧：前缀覆盖整个 encode 输出。
    let mut wire = Vec::new();
    wire.extend_from_slice(&(body.len() as u32).to_le_bytes());
    wire.extend_from_slice(&body);

    // 读侧：按前缀切出 body 再交给 ProxyFrame::decode。
    let len = u32::from_le_bytes([wire[0], wire[1], wire[2], wire[3]]) as usize;
    assert_eq!(len, body.len(), "前缀长度必须覆盖整个 encode 输出");
    assert_eq!(wire.len(), len + 4, "流上总字节数 = 前缀 + 帧体");

    match ProxyFrame::decode(&wire[4..])? {
        ProxyFrame::Data {
            payload: got,
            session_id,
        } => {
            assert_eq!(session_id, "s");
            assert_eq!(got, payload, "往返后内容必须逐字节一致");
        }
        other => anyhow::bail!("往返后帧类型变了: {other:?}"),
    }
    Ok(())
}

/// 未建立的会话发帧必须报错，**不能偷偷开流**。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writing_to_unknown_session_is_an_error() -> anyhow::Result<()> {
    let (a, _b, _rx_a, _rx_b, _guard) = connected_pair().await?;
    let frame = ProxyFrame::Data {
        session_id: "never-opened".to_owned(),
        payload: vec![1, 2, 3],
    };
    let bytes = frame.encode()?;
    let err = a
        .try_write("never-opened", &bytes)
        .expect_err("未建立的会话写入必须报错，而不是悄悄开一条新流");
    assert!(
        matches!(
            err,
            super::session::QuicSendError::NoSuchSession(ref id) if id == "never-opened"
        ),
        "期望 NoSuchSession，实际 {err:?}"
    );
    assert_eq!(a.stream_count(), 0, "失败的写入不应留下任何流");
    a.shutdown(0, "done");
    Ok(())
}

/// 开流但一帧都没写就关闭：对端必须**安静地丢掉**它，且接流循环继续可用。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_stream_is_dropped_without_stalling_the_accept_loop() -> anyhow::Result<()> {
    let (a, b, _rx_a, mut rx_b, _guard) = connected_pair().await?;
    b.start_accept_loop();

    // 只开流、立刻 finish，一个字节都不写。
    let (mut send, _recv) = a.link().open_stream().await?;
    send.finish()?;

    // 紧接着开一条正常的：接流循环必须还能接。
    open(&a, "s1").await?;
    let (_peer, frame) = next_frame(&mut rx_b).await?;
    assert_eq!(
        frame.session_id(),
        Some("s1"),
        "空流之后接流循环仍应正常工作"
    );
    assert!(matches!(frame, ProxyFrame::OpenSession { .. }));

    a.shutdown(0, "done");
    b.shutdown(0, "done");
    Ok(())
}

/// 首帧带空 `session_id` 必须被丢弃。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_session_id_is_rejected_without_stalling() -> anyhow::Result<()> {
    let (a, b, _rx_a, mut rx_b, _guard) = connected_pair().await?;
    b.start_accept_loop();

    let (mut send, _recv) = a.link().open_stream().await?;
    let body = ProxyFrame::Data {
        session_id: String::new(),
        payload: vec![1, 2, 3],
    }
    .encode()?;
    // 必须和 `write_frame` 一样先写长度前缀，否则读侧会把 encode 输出的
    send.write_all(&(body.len() as u32).to_le_bytes()).await?;
    send.write_all(&body).await?;

    // 非法流之后接流循环必须还活着。
    open(&a, "s1").await?;
    let (_peer, frame) = next_frame(&mut rx_b).await?;
    assert_eq!(
        frame.session_id(),
        Some("s1"),
        "非法首帧之后接流循环仍应正常工作"
    );
    assert!(matches!(frame, ProxyFrame::OpenSession { .. }));

    a.shutdown(0, "done");
    b.shutdown(0, "done");
    Ok(())
}

/// 多条会话各自独立：一条流的数据不能串到另一条会话上。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_sessions_do_not_cross_talk() -> anyhow::Result<()> {
    let (a, b, _rx_a, mut rx_b, _guard) = connected_pair().await?;
    b.start_accept_loop();

    const N: usize = 8;
    for i in 0..N {
        open(&a, &format!("s{i}")).await?;
    }
    // N 条 OpenSession 都要被转发上来。
    for _ in 0..N {
        next_frame(&mut rx_b).await?;
    }

    // 每条会话发**不同长度**的内容：若读侧按固定块切，必然串帧。
    for i in 0..N {
        let payload: Vec<u8> = (0..(1000 + i * 977))
            .map(|k| ((i * 13 + k) % 251) as u8)
            .collect();
        send(
            &a,
            &format!("s{i}"),
            &ProxyFrame::Data {
                session_id: format!("s{i}"),
                payload,
            },
        )
        .await?;
    }

    let mut seen = Vec::new();
    for _ in 0..N {
        seen.push(next_frame(&mut rx_b).await?);
    }
    // `inbound` 是 mpsc，跨会话的到达顺序不保证，所以按会话 id 归并后再核对。
    seen.sort_by(|x, y| x.1.session_id().cmp(&y.1.session_id()));
    for (i, (peer, frame)) in seen.iter().enumerate() {
        assert_eq!(*peer, "peer_b", "第 {i} 条会话的帧被挂到了错误的连接上");
        assert_eq!(
            frame.session_id(),
            Some(format!("s{i}").as_str()),
            "第 {i} 条会话的内容串到了错误的 session_id"
        );
        match frame {
            ProxyFrame::Data { payload, .. } => {
                assert_eq!(
                    payload.len(),
                    1000 + i * 977,
                    "会话 s{i} 的 payload 长度不对：长度就是会话身份的指纹，错了就是串流"
                );
                let expect_first = ((i * 13) % 251) as u8;
                assert_eq!(payload[0], expect_first, "会话 s{i} 的首字节不对");
            }
            other => anyhow::bail!("期望 Data，实际 {other:?}"),
        }
    }

    a.shutdown(0, "done");
    b.shutdown(0, "done");
    Ok(())
}

/// `shutdown()` 之后流被收掉，读循环干净退出，不再冒出帧。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_ends_streams_without_further_frames() -> anyhow::Result<()> {
    let (a, b, _rx_a, mut rx_b, _guard) = connected_pair().await?;
    b.start_accept_loop();
    open(&a, "s1").await?;
    let _ = next_frame(&mut rx_b).await?; // OpenSession

    a.close_session("s1");
    assert_eq!(a.stream_count(), 0, "关闭会话必须同步回收流表条目");

    let extra = tokio::time::timeout(Duration::from_millis(500), rx_b.recv()).await;
    assert!(extra.is_err(), "会话已关，不该再收到帧");

    a.shutdown(0, "done");
    b.shutdown(0, "done");
    Ok(())
}

/// 等一条会话的流真正建好（`ensure_stream` 是后台异步开流）。
async fn wait_for_stream(session: &QuicSession, id: &str) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !session.has_stream(id) {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "10s 内流仍未建成（session={id}）"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

/// **回归（首帧被写两遍 → 对端「会话 ID 已存在」）**：
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ensure_stream_does_not_write_the_first_frame_itself() -> anyhow::Result<()> {
    let (a, b, _rx_a, mut rx_b, _guard) = connected_pair().await?;
    b.start_accept_loop();

    let first = ProxyFrame::OpenSession {
        session_id: "s1".to_owned(),
        target_port: 9090,
        service_id: None,
    };
    // 生产路径：flush 循环发现没有流 → 只发起开流，帧留在队首。
    assert!(a.ensure_stream("s1"), "第一次调用应当发起开流");
    wait_for_stream(&a, "s1").await?;
    // 流就绪后，队首那一帧经正常写路径发出（**只写一次**）。
    send(&a, "s1", &first).await?;

    let (_peer, frame) = next_frame(&mut rx_b).await?;
    assert!(
        matches!(frame, ProxyFrame::OpenSession { .. }),
        "首帧必须是 OpenSession，实际 {frame:?}"
    );
    let extra = tokio::time::timeout(Duration::from_millis(500), rx_b.recv()).await;
    assert!(
        extra.is_err(),
        "首帧被写了第二遍——流上就是重复记录（对端会报「会话 ID 已存在」）"
    );

    a.shutdown(0, "done");
    b.shutdown(0, "done");
    Ok(())
}

/// **回归（长会话被 3 秒误判成「开流超时」→ 中途改走 SCTP → 字节流错位）**：
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn established_stream_is_not_judged_dead_after_the_open_deadline() -> anyhow::Result<()> {
    let (a, b, _rx_a, mut rx_b, _guard) = connected_pair().await?;
    b.start_accept_loop();

    assert!(a.ensure_stream("s1"), "第一次调用应当发起开流");
    wait_for_stream(&a, "s1").await?;

    // 熬过判定阈值（真实链路里这就是「下载跑了 3 秒以上」）。
    tokio::time::sleep(Duration::from_millis(3300)).await;
    assert!(
        a.quic_usable("s1"),
        "流已建成的会话不该在开流阈值之后被判死并改走 SCTP"
    );

    // 而且数据面仍然可用：这一帧必须能正常发出去。
    let payload: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
    send(
        &a,
        "s1",
        &ProxyFrame::Data {
            session_id: "s1".to_owned(),
            payload: payload.clone(),
        },
    )
    .await?;
    let (_peer, frame) = next_frame(&mut rx_b).await?;
    assert_eq!(
        expect_data(&frame, "s1")?,
        payload,
        "长会话的数据必须原样送达"
    );

    a.shutdown(0, "done");
    b.shutdown(0, "done");
    Ok(())
}

/// 这条路径只在「QUIC 数据面已断、而会话已经有字节在途」时触发。此时绝不能
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aborting_a_session_closes_the_stream_and_keeps_it_dead() -> anyhow::Result<()> {
    let (a, b, _rx_a, mut rx_b, _guard) = connected_pair().await?;
    b.start_accept_loop();
    // 走**生产路径**：`ensure_stream` 只开流、不写字节，首帧由写路径
    assert!(a.ensure_stream("s1"), "第一次调用应当发起开流");
    wait_for_stream(&a, "s1").await?;
    send(
        &a,
        "s1",
        &ProxyFrame::OpenSession {
            session_id: "s1".to_owned(),
            target_port: 9090,
            service_id: None,
        },
    )
    .await?;
    let _ = next_frame(&mut rx_b).await?; // OpenSession
    assert!(a.has_quic_bytes("s1"), "已经写过首帧，应当记下字节历史");
    assert!(!a.is_dead_quic_session("s1"));

    assert!(a.abort_dead_quic_session("s1"), "第一次了断应当返回 true");
    assert!(a.is_dead_quic_session("s1"), "了断后必须留在死亡名单里");
    assert!(!a.has_quic_bytes("s1"), "字节历史应随会话一起清掉");
    assert!(!a.has_stream("s1"), "QUIC 流必须已关");
    // 幂等：重复了断不算「新的」，调用方据此只打一条 WARN。
    assert!(!a.abort_dead_quic_session("s1"));

    // 流已关：对端读循环应当干净结束，而不是继续等帧。
    let extra = tokio::time::timeout(Duration::from_millis(500), rx_b.recv()).await;
    assert!(extra.is_err(), "流关闭后不应再有帧");

    a.shutdown(0, "done");
    b.shutdown(0, "done");
    Ok(())
}

/// **Phase 1 回归**：控制帧走独立单向流，不占数据流，也不吃 bulk 的队头。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_frames_use_a_dedicated_stream() -> anyhow::Result<()> {
    let (a, b, mut rx_a, mut rx_b, _guard) = connected_pair().await?;
    a.start_accept_loop();
    b.start_accept_loop();
    a.start_extras();
    b.start_extras();
    for _ in 0..300 {
        if a.control_ready() && b.control_ready() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    anyhow::ensure!(a.control_ready(), "A 侧控制流未就绪");
    anyhow::ensure!(b.control_ready(), "B 侧控制流未就绪");

    let frame = ProxyFrame::EndpointHello {
        node: "peer_a".to_owned(),
        addr: "127.0.0.1:8080".to_owned(),
        role: "public".to_owned(),
    };
    assert!(a.queue_control(frame.encode()?));
    let (_from, got) = next_frame(&mut rx_b).await?;
    match got {
        ProxyFrame::EndpointHello { node, .. } => assert_eq!(node, "peer_a"),
        other => anyhow::bail!("控制流收到意外帧: {other:?}"),
    }

    // 双向：B 也能通过自己的控制流发回 A。
    assert!(b.queue_control(frame.encode()?));
    let (_from, _got) = next_frame(&mut rx_a).await?;

    a.shutdown(0, "done");
    b.shutdown(0, "done");
    Ok(())
}

/// 回归：控制流**开流失败后必须允许重试**。
///
/// 旧实现失败时把 `control_tx` 槽位永久留在 `Some`，之后即使
/// `update_caps` 再被调用也不会重新开流，控制面只能一直退回 SCTP。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_writer_retries_after_open_failure() -> anyhow::Result<()> {
    let (a, b, _rx_a, _rx_b, _guard) = connected_pair().await?;
    // 关掉连接：`open_stream` 必定失败，走到失败清理分支。
    a.shutdown(0, "test");
    // 反复触发 `start_extras`：只有槽位在失败后被清掉，才会出现第 2 次尝试。
    let retried = tokio::time::timeout(Duration::from_secs(10), async {
        while a.control_attempts() < 2 {
            a.start_extras();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    anyhow::ensure!(
        retried.is_ok(),
        "控制流开流失败后没有重试（control_tx 槽位未清空），实际尝试 {} 次",
        a.control_attempts()
    );
    assert!(!a.control_ready(), "连接已关闭，控制流不应就绪");
    b.shutdown(0, "test");
    Ok(())
}

/// **Phase 3 回归**：DATAGRAM 双向可达（UDP 代理 / WireGuard 的基础）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn datagrams_roundtrip_both_ways() -> anyhow::Result<()> {
    let (a, b, _rx_a, _rx_b, _guard) = connected_pair().await?;
    anyhow::ensure!(a.link().datagram_ready(), "A 侧 DATAGRAM 未协商");
    anyhow::ensure!(b.link().datagram_ready(), "B 侧 DATAGRAM 未协商");

    let payload = b"wireguard-like-payload".to_vec();
    a.link().send_datagram(&payload)?;
    let got = tokio::time::timeout(Duration::from_secs(5), b.link().read_datagram()).await??;
    assert_eq!(&got[..], &payload[..]);

    b.link().send_datagram(b"back")?;
    let back = tokio::time::timeout(Duration::from_secs(5), a.link().read_datagram()).await??;
    assert_eq!(&back[..], b"back");

    a.shutdown(0, "done");
    b.shutdown(0, "done");
    Ok(())
}
