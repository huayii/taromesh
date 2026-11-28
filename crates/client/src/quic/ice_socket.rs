//! QUIC over ICE：QUIC 报文直接走会话**已经打通的**那条路径。

use portable_atomic::AtomicU64;
use std::{
    collections::VecDeque,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{atomic::Ordering, Arc, Mutex as StdMutex},
    task::{Context, Poll, Waker},
};

use quinn::udp::{RecvMeta, Transmit};
use tokio::net::UdpSocket;

use crate::turn::TurnPacket;

/// 入站队列默认容量（包）。
const DEFAULT_INBOX_CAP: usize = 256;
const MIN_INBOX_CAP: usize = 64;
const MAX_INBOX_CAP: usize = 4096;

/// 入站队列容量：`TAROMESH_QUIC_INBOX_CAP` 覆盖，clamp 到 [64, 4096]。
fn inbox_capacity() -> usize {
    std::env::var("TAROMESH_QUIC_INBOX_CAP")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .map(|value| value.clamp(MIN_INBOX_CAP, MAX_INBOX_CAP))
        .unwrap_or(DEFAULT_INBOX_CAP)
}

/// 一条 ICE 路径上的 QUIC 发送/接收端。
pub struct IceUdpSocket {
    /// 直连路径：发往本会话 ICE socket 的**有界队列**，由独立任务异步发送。
    direct_tx: Option<tokio::sync::mpsc::Sender<(Vec<u8>, SocketAddr)>>,
    /// 中继路径：本会话**已有的** TURN 分配发送队列（权限已由 ICE 装好）。
    turn: Option<tokio::sync::mpsc::Sender<TurnPacket>>,
    /// 本端 ICE 地址（直连）或中继地址（中继），仅用于 quinn 记账。
    local_addr: SocketAddr,
    /// 入站队列（由事件循环投递）。
    inbox: StdMutex<VecDeque<(Vec<u8>, SocketAddr)>>,
    /// 入站队列容量（`TAROMESH_QUIC_INBOX_CAP`，默认 256，clamp 64..=4096）。
    inbox_cap: usize,
    /// `Vec<Waker>` 在"发送密集、入站稀疏"时只增不减。
    waker: StdMutex<Option<Waker>>,
    /// 因发送队列满而丢弃的报文数（QUIC 会重传，但必须可见）。
    dropped: AtomicU64,
    /// 入站队列当前深度（gauge）与因队列满/超长包丢弃的报文数（单调）。
    rx_inbox_depth: AtomicU64,
    rx_inbox_dropped: AtomicU64,
    /// 诊断计数：入队/发出/队列满/收到 的报文数与字节数。
    tx_packets: AtomicU64,
    tx_bytes: AtomicU64,
    tx_blocked: AtomicU64,
    rx_packets: AtomicU64,
    rx_bytes: AtomicU64,
}

impl std::fmt::Debug for IceUdpSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IceUdpSocket")
            .field("local", &self.local_addr)
            .field("relayed", &self.turn.is_some())
            .finish()
    }
}

impl IceUdpSocket {
    /// `direct` 与 `turn` 二选一：本端提名的若是 relay 候选就走 TURN。
    pub fn new(
        direct: Option<Arc<UdpSocket>>,
        turn: Option<tokio::sync::mpsc::Sender<TurnPacket>>,
        local_addr: SocketAddr,
    ) -> Arc<Self> {
        Self::with_inbox_cap(direct, turn, local_addr, inbox_capacity())
    }

    /// 可注入容量的构造函数（单测用它锁定"有界 + 丢最旧"的语义）。
    fn with_inbox_cap(
        direct: Option<Arc<UdpSocket>>,
        turn: Option<tokio::sync::mpsc::Sender<TurnPacket>>,
        local_addr: SocketAddr,
        inbox_cap: usize,
    ) -> Arc<Self> {
        let direct_tx = direct.map(|socket| {
            // 4096 个报文 ≈ 5MB 的在途上限；满了按丢包处理（QUIC 重传）。
            let (tx, mut rx) = tokio::sync::mpsc::channel::<(Vec<u8>, SocketAddr)>(4096);
            tokio::spawn(async move {
                while let Some((data, dest)) = rx.recv().await {
                    if let Err(error) = socket.send_to(&data, dest).await {
                        tracing::debug!(
                            %error,
                            %dest,
                            len = data.len(),
                            "QUIC 直连发送失败（该报文由 QUIC 重传）"
                        );
                    }
                }
            });
            tx
        });
        Arc::new(Self {
            direct_tx,
            turn,
            local_addr,
            inbox: StdMutex::new(VecDeque::with_capacity(inbox_cap.min(64))),
            inbox_cap: inbox_cap.max(1),
            waker: StdMutex::new(None),
            dropped: AtomicU64::new(0),
            rx_inbox_depth: AtomicU64::new(0),
            rx_inbox_dropped: AtomicU64::new(0),
            tx_packets: AtomicU64::new(0),
            tx_bytes: AtomicU64::new(0),
            tx_blocked: AtomicU64::new(0),
            rx_packets: AtomicU64::new(0),
            rx_bytes: AtomicU64::new(0),
        })
    }

    /// `(发出报文数, 发出字节数, 发送缓冲满次数, 收到报文数, 收到字节数)`。
    pub fn counters(&self) -> (u64, u64, u64, u64, u64) {
        (
            self.tx_packets.load(Ordering::Relaxed),
            self.tx_bytes.load(Ordering::Relaxed),
            self.tx_blocked.load(Ordering::Relaxed),
            self.rx_packets.load(Ordering::Relaxed),
            self.rx_bytes.load(Ordering::Relaxed),
        )
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// 事件循环把解复用出来的 QUIC 报文投递进来。
    pub fn deliver(&self, data: Vec<u8>, from: SocketAddr) {
        self.rx_packets.fetch_add(1, Ordering::Relaxed);
        self.rx_bytes
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        {
            let mut inbox = self.inbox.lock().expect("QUIC 入站队列锁中毒");
            if inbox.len() >= self.inbox_cap {
                inbox.pop_front();
                self.rx_inbox_dropped.fetch_add(1, Ordering::Relaxed);
            }
            inbox.push_back((data, from));
            self.rx_inbox_depth
                .store(inbox.len() as u64, Ordering::Relaxed);
        }
        if let Some(waker) = self.waker.lock().expect("QUIC 收包 waker 锁中毒").take() {
            waker.wake();
        }
    }

    /// 入站队列当前深度（诊断 gauge）。
    pub fn rx_inbox_depth(&self) -> u64 {
        self.rx_inbox_depth.load(Ordering::Relaxed)
    }

    /// 入站丢弃总数：队列满丢最旧 + 超过 quinn 缓冲长度的异常包。
    pub fn rx_inbox_dropped(&self) -> u64 {
        self.rx_inbox_dropped.load(Ordering::Relaxed)
    }

    /// 累计因 TURN 队列满而丢弃的报文数（诊断用）。
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// **原始 UDP 发送**（WireGuard 专用通道）：不经过 QUIC 的收发队列语义。
    pub fn send_raw(&self, dest: SocketAddr, payload: &[u8]) {
        if let Some(turn) = &self.turn {
            if turn
                .try_send(TurnPacket {
                    peer_addr: dest,
                    data: payload.to_vec(),
                })
                .is_err()
            {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }
        let Some(tx) = &self.direct_tx else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if tx.try_send((payload.to_vec(), dest)).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl quinn::AsyncUdpSocket for IceUdpSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn quinn::UdpPoller>> {
        Box::pin(WritePoller)
    }

    fn try_send(&self, transmit: &Transmit<'_>) -> io::Result<()> {
        if let Some(turn) = &self.turn {
            // 经本会话已有的 TURN 分配发出（权限由 ICE 建好，不新建分配）。
            return match turn.try_send(TurnPacket {
                peer_addr: transmit.destination,
                data: transmit.contents.to_vec(),
            }) {
                Ok(()) => Ok(()),
                Err(_) => {
                    // 队列满按一次丢包处理（QUIC 自己重传），但必须计数。
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                }
            };
        }
        let Some(tx) = &self.direct_tx else {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "该会话既没有直连 socket 也没有 TURN 分配",
            ));
        };
        match tx.try_send((transmit.contents.to_vec(), transmit.destination)) {
            Ok(()) => {
                self.tx_packets.fetch_add(1, Ordering::Relaxed);
                self.tx_bytes
                    .fetch_add(transmit.contents.len() as u64, Ordering::Relaxed);
                Ok(())
            }
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                // 队列满 = 一次丢包，交给 QUIC 重传；绝不返回 `WouldBlock`
                self.tx_blocked.fetch_add(1, Ordering::Relaxed);
                self.dropped.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "QUIC 直连发送任务已结束",
            )),
        }
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [io::IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        // 先注册 waker：报文由事件循环投递，不注册就会「队列有包但没人醒」。
        {
            let mut slot = self.waker.lock().expect("QUIC 收包 waker 锁中毒");
            match slot.as_ref() {
                Some(existing) if existing.will_wake(cx.waker()) => {}
                _ => *slot = Some(cx.waker().clone()),
            }
        }

        let mut filled = 0usize;
        while filled < bufs.len() {
            let next = {
                let mut inbox = self.inbox.lock().expect("QUIC 入站队列锁中毒");
                inbox.pop_front()
            };
            let Some((data, from)) = next else {
                break;
            };
            let Some(buf) = bufs.get_mut(filled) else {
                // 槽位不够：放回队首，下一轮再取（不能丢）。
                self.inbox
                    .lock()
                    .expect("QUIC 入站队列锁中毒")
                    .push_front((data, from));
                break;
            };
            if data.len() > buf.len() {
                // 超过 quinn 给的最大报文长度：丢弃（不该发生），但必须可见。
                self.rx_inbox_dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            buf[..data.len()].copy_from_slice(&data);
            let entry = &mut meta[filled];
            entry.addr = from;
            entry.len = data.len();
            entry.stride = data.len();
            filled += 1;
        }

        // 深度 gauge 与真实队列对齐（含 push_front 回填的情况）。
        let depth = self.inbox.lock().expect("QUIC 入站队列锁中毒").len() as u64;
        self.rx_inbox_depth.store(depth, Ordering::Relaxed);

        if filled > 0 {
            Poll::Ready(Ok(filled))
        } else {
            Poll::Pending
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local_addr)
    }
}

/// 写就绪：发送走的是有界队列 + 异步发送任务，永远不会 `WouldBlock`，
struct WritePoller;

impl std::fmt::Debug for WritePoller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WritePoller").finish()
    }
}

impl quinn::UdpPoller for WritePoller {
    fn poll_writable(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quic::config::QuicConfig;
    use crate::quic::transport::QuicEndpoint;
    use std::time::Duration;

    /// 有界性：容量 N 时第 N+1 个包进队必须丢最旧的，深度钉在 N。
    #[test]
    fn inbox_is_bounded_and_drops_oldest() {
        use quinn::AsyncUdpSocket;
        use std::task::Wake;

        struct Noop;
        impl Wake for Noop {
            fn wake(self: Arc<Self>) {}
        }

        let addr: SocketAddr = "127.0.0.1:9000".parse().expect("addr");
        let from: SocketAddr = "127.0.0.1:9100".parse().expect("from");
        let sock = IceUdpSocket::with_inbox_cap(None, None, addr, 2);
        for value in 1..=3u8 {
            sock.deliver(vec![value], from);
        }
        assert_eq!(sock.rx_inbox_depth(), 2);
        assert_eq!(sock.rx_inbox_dropped(), 1, "溢出必须计数");

        let waker = Waker::from(Arc::new(Noop));
        let mut cx = Context::from_waker(&waker);
        let mut buf1 = [0u8; 8];
        let mut buf2 = [0u8; 8];
        let mut bufs = [
            io::IoSliceMut::new(&mut buf1),
            io::IoSliceMut::new(&mut buf2),
        ];
        let mut meta: [RecvMeta; 2] = std::array::from_fn(|_| RecvMeta::default());
        match sock.poll_recv(&mut cx, &mut bufs, &mut meta) {
            Poll::Ready(Ok(count)) => assert_eq!(count, 2),
            other => panic!("应取到 2 个包: {other:?}"),
        }
        assert_eq!((buf1[0], buf2[0]), (2, 3), "队列满时必须丢最旧、保最新");
        assert_eq!(sock.rx_inbox_depth(), 0);
    }

    /// 单槽 waker：重复 poll 不堆积，deliver 只唤醒一次。
    #[test]
    fn inbox_waker_is_single_slot() {
        use quinn::AsyncUdpSocket;
        use std::sync::atomic::AtomicUsize;
        use std::task::Wake;

        struct Counting(AtomicUsize);
        impl Wake for Counting {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let addr: SocketAddr = "127.0.0.1:9001".parse().expect("addr");
        let from: SocketAddr = "127.0.0.1:9101".parse().expect("from");
        let sock = IceUdpSocket::with_inbox_cap(None, None, addr, 8);
        let counter = Arc::new(Counting(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&counter));
        let mut cx = Context::from_waker(&waker);
        let mut buf = [0u8; 8];
        let mut bufs = [io::IoSliceMut::new(&mut buf)];
        let mut meta = [RecvMeta::default()];
        assert!(sock.poll_recv(&mut cx, &mut bufs, &mut meta).is_pending());
        assert!(sock.poll_recv(&mut cx, &mut bufs, &mut meta).is_pending());
        sock.deliver(vec![1], from);
        assert_eq!(
            counter.0.load(Ordering::Relaxed),
            1,
            "只应唤醒最后一次注册的 waker"
        );
        sock.deliver(vec![2], from);
        assert_eq!(
            counter.0.load(Ordering::Relaxed),
            1,
            "waker 已被取走，第二次不应再唤醒"
        );
    }

    /// **端到端回归**：两个 `IceUdpSocket` 之间跑 4MB 流，必须逐字节完整，
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bulk_stream_roundtrips_over_ice_socket() -> anyhow::Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let a_udp = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
        let b_udp = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
        let a_addr = a_udp.local_addr()?;
        let b_addr = b_udp.local_addr()?;
        let a_sock = IceUdpSocket::new(Some(a_udp.clone()), None, a_addr);
        let b_sock = IceUdpSocket::new(Some(b_udp.clone()), None, b_addr);
        let without_fixed_bit = Arc::new(AtomicUsize::new(0));

        // 用两个任务模拟事件循环的解复用：带固定位的投递，不带的一律丢弃。
        let fwd_a = {
            let sock = a_sock.clone();
            let udp = a_udp.clone();
            let dropped = without_fixed_bit.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65535];
                loop {
                    match udp.recv_from(&mut buf).await {
                        Ok((len, from)) => {
                            if len == 0 || buf[0] & 0x40 == 0 {
                                dropped.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            sock.deliver(buf[..len].to_vec(), from);
                        }
                        Err(_) => return,
                    }
                }
            })
        };
        let fwd_b = {
            let sock = b_sock.clone();
            let udp = b_udp.clone();
            let dropped = without_fixed_bit.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65535];
                loop {
                    match udp.recv_from(&mut buf).await {
                        Ok((len, from)) => {
                            if len == 0 || buf[0] & 0x40 == 0 {
                                dropped.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            sock.deliver(buf[..len].to_vec(), from);
                        }
                        Err(_) => return,
                    }
                }
            })
        };

        let cfg = Arc::new(QuicConfig::default());
        let tls = cfg.tls()?;
        let server =
            QuicEndpoint::server_with_socket(cfg.clone(), cfg.server(tls.server), b_sock.clone())?;
        let client_crypto = cfg.client_crypto_for(&tls.fingerprint)?;
        let client = QuicEndpoint::client_with_socket(
            cfg.clone(),
            cfg.client(client_crypto),
            a_sock.clone(),
        )?;

        let server_task = tokio::spawn({
            let server = server.clone();
            async move {
                let link = server.accept("srv").await?;
                let (_send, mut recv) = link.accept_stream().await?;
                let mut got = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    use tokio::io::AsyncReadExt;
                    let n = AsyncReadExt::read(&mut recv, &mut buf).await?;
                    if n == 0 {
                        break;
                    }
                    got.extend_from_slice(&buf[..n]);
                }
                Ok::<Vec<u8>, anyhow::Error>(got)
            }
        });

        let link = client.connect("cli", b_addr).await?;
        let (mut send, mut recv) = link.open_stream().await?;
        let payload: Vec<u8> = (0..4 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
        tokio::time::timeout(Duration::from_secs(20), async {
            use tokio::io::AsyncWriteExt;
            AsyncWriteExt::write_all(&mut send, &payload).await?;
            send.finish()?;
            Ok::<(), anyhow::Error>(())
        })
        .await
        .map_err(|_| anyhow::anyhow!("4MB 写入超时（QUIC 流停住了）"))??;

        let got = tokio::time::timeout(Duration::from_secs(20), server_task)
            .await
            .map_err(|_| anyhow::anyhow!("服务端 20s 内没读完 4MB"))?
            .map_err(|error| anyhow::anyhow!("服务端任务异常: {error}"))?
            .map_err(|error| anyhow::anyhow!("服务端读流失败: {error}"))?;
        assert_eq!(got.len(), payload.len(), "字节数不一致");
        assert_eq!(got, payload, "内容不一致");
        assert_eq!(
            without_fixed_bit.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "有 QUIC 报文清掉了固定位 0x40：生产解复用会把它们误判成 STUN/DTLS，\
             一半数据包将被丢弃（dimpl parse incomplete / Unknown datagram）"
        );

        let _ = &mut recv;
        fwd_a.abort();
        fwd_b.abort();
        client.close(0, "test");
        server.close(0, "test");
        Ok(())
    }
}
