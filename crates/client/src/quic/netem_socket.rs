//! netem 损伤注入的 QUIC 适配。

use portable_atomic::AtomicU64;
use std::{
    collections::{BinaryHeap, VecDeque},
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex as StdMutex,
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use crate::netem::{Netem, NetemDecision};

/// 一条被 netem 判定为「延迟发送」的报文。
struct Deferred {
    at: Instant,
    seq: u64,
    data: Vec<u8>,
    dest: SocketAddr,
}

impl PartialEq for Deferred {
    fn eq(&self, other: &Self) -> bool {
        (self.at, self.seq) == (other.at, other.seq)
    }
}
impl Eq for Deferred {}
impl PartialOrd for Deferred {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Deferred {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // 最小堆语义：`BinaryHeap` 是 max-heap，所以反过来比。
        other
            .at
            .cmp(&self.at)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

/// 套了 netem 的 QUIC UDP socket。
pub struct NetemUdpSocket {
    inner: Arc<std::net::UdpSocket>,
    netem: Arc<Netem>,
    /// 后台读线程填充。
    inbox: StdMutex<VecDeque<(Vec<u8>, SocketAddr)>>,
    /// `poll_recv` 的等待者。可能有多个（quinn 每个连接一个任务）。
    read_wakers: StdMutex<Vec<Waker>>,
    /// 延迟发送队列。
    deferred: StdMutex<BinaryHeap<Deferred>>,
    seq: AtomicU64,
    /// `poll_writable` 的等待者。`blocked` 期间注册，flusher 唤醒。
    write_wakers: StdMutex<Vec<Waker>>,
    /// `try_send` 最近一次返回 `WouldBlock`。
    blocked: AtomicBool,
    /// 停止信号。**必须存在**：后台读线程阻塞在 `recv_from` 上，
    stop: AtomicBool,
}

impl std::fmt::Debug for NetemUdpSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetemUdpSocket")
            .field(
                "deferred",
                &self.deferred.lock().map(|h| h.len()).unwrap_or(0),
            )
            .finish()
    }
}

impl NetemUdpSocket {
    /// 绑定并启动收发后台任务。**必须在 tokio 运行时内调用。**
    pub fn bind(addr: SocketAddr, netem: Arc<Netem>) -> io::Result<Arc<Self>> {
        let socket = std::net::UdpSocket::bind(addr)?;
        // 非阻塞：`try_send` 绝不能阻塞 QUIC 的状态机。
        socket.set_nonblocking(true)?;
        // 但读侧要带超时——只有超时才能周期性醒来检查 `stop`。后台读线程
        socket.set_read_timeout(Some(Duration::from_millis(50)))?;
        let inner = Arc::new(socket);

        let me = Arc::new(Self {
            inner: inner.clone(),
            netem,
            inbox: StdMutex::new(VecDeque::new()),
            read_wakers: StdMutex::new(Vec::new()),
            write_wakers: StdMutex::new(Vec::new()),
            blocked: AtomicBool::new(false),
            deferred: StdMutex::new(BinaryHeap::new()),
            seq: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });

        spawn_reader(me.clone());
        spawn_flusher(me.clone());
        Ok(me)
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    /// 停止收发后台任务并关闭 socket。
    pub fn close(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// 收包队列当前长度（测试与诊断用）。
    pub fn inbox_len(&self) -> usize {
        self.inbox.lock().expect("收包队列锁中毒").len()
    }

    /// 延迟发送队列当前长度（测试与诊断用）。
    pub fn deferred_len(&self) -> usize {
        self.deferred.lock().expect("延迟队列锁中毒").len()
    }

    /// 取出收包队列里最早的一条（测试与诊断用）。
    pub fn pop_inbox(&self) -> Option<(Vec<u8>, SocketAddr)> {
        self.inbox.lock().expect("收包队列锁中毒").pop_front()
    }

    /// 真正把报文发出去（跳过 netem 判定）。
    fn emit(&self, data: &[u8], dest: SocketAddr) -> io::Result<usize> {
        self.inner.send_to(data, dest)
    }

    /// 把一条 `Transmit` 拆成逐报文。
    fn split_segments<'a>(transmit: &'a quinn::udp::Transmit<'_>) -> Vec<(&'a [u8], SocketAddr)> {
        match transmit.segment_size {
            Some(seg) if seg > 0 && transmit.contents.len() > seg => transmit
                .contents
                .chunks(seg)
                .map(|chunk| (chunk, transmit.destination))
                .collect(),
            _ => vec![(transmit.contents, transmit.destination)],
        }
    }
}

/// 后台读：一个阻塞在 `recv_from` 上的线程，收到就入队并唤醒等待者。
fn spawn_reader(socket: Arc<NetemUdpSocket>) {
    tokio::task::spawn_blocking(move || {
        let mut buf = vec![0u8; 65_536];
        loop {
            match socket.inner.recv_from(&mut buf) {
                // 没有数据。非阻塞 socket 上 `SO_RCVTIMEO` 是**无效**的
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        || error.kind() == io::ErrorKind::TimedOut =>
                {
                    if socket.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok((len, addr)) => {
                    let packet = buf[..len].to_vec();
                    let mut inbox = socket.inbox.lock().expect("收包队列锁中毒");
                    inbox.push_back((packet, addr));
                    // 有界：队列爆掉说明读得太慢，必须丢而不是把内存吃光。
                    while inbox.len() > 4096 {
                        inbox.pop_front();
                    }
                    drop(inbox);
                    wake_readers(&socket);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    tracing::warn!(kind = ?e.kind(), "netem 收包线程退出: {e}");
                    return;
                }
            }
        }
    });
}

fn wake_readers(socket: &Arc<NetemUdpSocket>) {
    let mut wakers = socket.read_wakers.lock().expect("读唤醒器锁中毒");
    for waker in wakers.drain(..) {
        waker.wake();
    }
}

/// 后台写：按 `at` 顺序投递到期报文。
fn spawn_flusher(socket: Arc<NetemUdpSocket>) {
    tokio::spawn(async move {
        loop {
            if socket.stop.load(Ordering::Relaxed) {
                return;
            }
            let sleep_for = {
                let heap = socket.deferred.lock().expect("延迟队列锁中毒");
                match heap.peek() {
                    Some(front) => front.at.saturating_duration_since(Instant::now()),
                    None => Duration::from_millis(5),
                }
            };
            // 1ms 是上限：延迟注入的分辨率本来就只到 ms。
            tokio::time::sleep(sleep_for.min(Duration::from_millis(1))).await;

            let now = Instant::now();
            let due = {
                let mut heap = socket.deferred.lock().expect("延迟队列锁中毒");
                let mut due = Vec::new();
                while let Some(front) = heap.peek() {
                    if front.at > now {
                        break;
                    }
                    if let Some(item) = heap.pop() {
                        due.push(item);
                    }
                }
                due
            };
            for item in due {
                let _ = socket.emit(&item.data, item.dest);
                socket.netem.deferred_released();
            }

            // 发送被 `WouldBlock` 卡住时，QUIC 那边注册了 waker 在等。
            if socket.blocked.swap(false, Ordering::Relaxed) {
                let mut wakers = socket.write_wakers.lock().expect("写唤醒器锁中毒");
                for waker in wakers.drain(..) {
                    waker.wake();
                }
            }
        }
    });
}

impl quinn::AsyncUdpSocket for NetemUdpSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn quinn::UdpPoller>> {
        Box::pin(WritePoller {
            socket: self,
            _pin: std::marker::PhantomPinned,
        })
    }

    fn try_send(&self, transmit: &quinn::udp::Transmit<'_>) -> io::Result<()> {
        // 每次尝试发送前都要清掉 `blocked`：quinn 正是因为它才在
        self.blocked.store(false, Ordering::Relaxed);
        // 与 async 路径同序：先丢包判定，再算时延/限速。
        let result = match self.netem.decide(transmit.contents.len()) {
            NetemDecision::Drop => {
                // **必须返回 Ok**：告诉 QUIC 这批报文已经交出去了。QUIC 的
                Ok(())
            }
            NetemDecision::SendNow => self.emit_now(transmit),
            NetemDecision::Enqueue { at } => {
                // 延迟路径：登记后立刻返回 Ok，实际发送交给 flusher。
                self.deferred
                    .lock()
                    .expect("延迟队列锁中毒")
                    .push(Deferred {
                        at: std::time::Instant::from(at),
                        seq: self.seq.fetch_add(1, Ordering::Relaxed),
                        data: transmit.contents.to_vec(),
                        dest: transmit.destination,
                    });
                if let Some(extra) = self.netem.dup_delay() {
                    self.deferred
                        .lock()
                        .expect("延迟队列锁中毒")
                        .push(Deferred {
                            at: std::time::Instant::from(at) + extra,
                            seq: self.seq.fetch_add(1, Ordering::Relaxed),
                            data: transmit.contents.to_vec(),
                            dest: transmit.destination,
                        });
                }
                Ok(())
            }
        };
        if let Err(error) = &result {
            if error.kind() == io::ErrorKind::WouldBlock {
                // 内核发送缓冲满。置位 `blocked` 让 `poll_writable` 改回
                self.blocked.store(true, Ordering::Relaxed);
            }
        }
        result
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [io::IoSliceMut<'_>],
        meta: &mut [quinn::udp::RecvMeta],
    ) -> Poll<io::Result<usize>> {
        // 先取数据：即便队列里有货也要注册 waker，否则「取完发现空了」到
        let mut filled = 0usize;
        loop {
            let next = {
                let mut inbox = self.inbox.lock().expect("收包队列锁中毒");
                inbox.pop_front()
            };
            let Some((data, addr)) = next else { break };
            let Some((buf, m)) = bufs.get_mut(filled).zip(meta.get_mut(filled)) else {
                // 本轮缓冲已满，剩下的留给下次 poll。
                self.inbox
                    .lock()
                    .expect("收包队列锁中毒")
                    .push_front((data, addr));
                break;
            };
            let n = data.len().min(buf.len());
            // 装填的 `IoSliceMut` 可能比实际收到的短：此时必须丢掉整个
            if n < data.len() {
                tracing::debug!(
                    recv = data.len(),
                    cap = buf.len(),
                    "收包缓冲不足，丢弃整个 UDP 报文"
                );
                continue;
            }
            for (slot, byte) in buf.iter_mut().take(n).zip(data.iter()) {
                *slot = *byte;
            }
            m.addr = addr;
            m.len = n;
            m.stride = n;
            filled += 1;
        }

        if filled > 0 {
            return Poll::Ready(Ok(filled));
        }
        self.read_wakers
            .lock()
            .expect("读唤醒器锁中毒")
            .push(cx.waker().clone());
        Poll::Pending
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        NetemUdpSocket::local_addr(self)
    }

    fn max_transmit_segments(&self) -> usize {
        // 与 `Transmit.segment_size` 配套：保守返回 1，quinn 就不会给我们
        1
    }

    fn max_receive_segments(&self) -> usize {
        1
    }

    /// 明确声明不支持 IP 分片，让 MTU 探测去发现真实路径 MTU。
    fn may_fragment(&self) -> bool {
        false
    }
}

impl NetemUdpSocket {
    fn emit_now(&self, transmit: &quinn::udp::Transmit<'_>) -> io::Result<()> {
        for (data, dest) in Self::split_segments(transmit) {
            match self.inner.send_to(data, dest) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    // 内核发送缓冲满。UDP 场景下这很少见；返回错误让 quinn
                    return Err(error);
                }
                Err(error) => return Err(error),
            }
        }
        if let Some(extra) = self.netem.dup_delay() {
            let seq = self.seq.fetch_add(1, Ordering::Relaxed);
            self.deferred
                .lock()
                .expect("延迟队列锁中毒")
                .push(Deferred {
                    at: Instant::now() + extra,
                    seq,
                    data: transmit.contents.to_vec(),
                    dest: transmit.destination,
                });
        }
        Ok(())
    }
}

/// 写就绪 poller。
struct WritePoller {
    socket: Arc<NetemUdpSocket>,
    _pin: std::marker::PhantomPinned,
}

impl std::fmt::Debug for WritePoller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WritePoller").finish()
    }
}

impl quinn::UdpPoller for WritePoller {
    fn poll_writable(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // ## 这里返回 Pending 等于「QUIC 一个包都发不出去」
        let socket = &self.socket;
        if socket.blocked.load(Ordering::Relaxed) {
            socket
                .write_wakers
                .lock()
                .expect("写唤醒器锁中毒")
                .push(cx.waker().clone());
            return Poll::Pending;
        }
        Poll::Ready(Ok(()))
    }
}
