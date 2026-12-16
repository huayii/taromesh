//! QUIC 会话层：把 `ProxyFrame` 的双向传输映射到 QUIC 的流上。

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::{Duration, Instant},
};

use quinn::{RecvStream, SendStream};
use tokio::sync::mpsc;

use crate::proxy::ProxyFrame;

use super::{
    config::QuicConfig,
    hub::QuicCaps,
    transport::{QuicDatagramError, QuicLink},
};

/// QUIC 独立控制流的前缀。
pub const CONTROL_MAGIC: &[u8; 4] = b"RBc1";

/// 单帧上限。`Data` 帧是 8KB（`proxy.rs` 的 `BUFFER_SIZE`），控制帧百来字节，
const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// 整帧长度前缀的字节数。见 [`QuicSession::try_write_frame`]。
pub const PREFIX_LEN: usize = 4;

/// 同一会话连续开流失败到这次数，即判定该会话的 QUIC 数据面不可用。
const QUIC_OPEN_MAX_FAILURES: u32 = 2;

/// 从**第一次**发起开流起，等这么久仍未建立就判定 QUIC 数据面不可用。
const QUIC_OPEN_DEADLINE: Duration = Duration::from_secs(3);

/// 「已就地了断」的会话集合上限。
const DEAD_SESSIONS_MAX: usize = 4096;

/// 「已就地了断」的会话集合（有上限，满了淘汰最老的）。
#[derive(Default)]
struct DeadSessions {
    order: VecDeque<String>,
    set: HashSet<String>,
}

impl DeadSessions {
    /// 记下一条会话；返回 `true` 表示这是一次**新的**了断。
    fn insert(&mut self, session_id: &str) -> bool {
        if !self.set.insert(session_id.to_owned()) {
            return false;
        }
        self.order.push_back(session_id.to_owned());
        // 淘汰最老的。重复 id 不会堆积（上面已经去重）。
        while self.order.len() > DEAD_SESSIONS_MAX {
            if let Some(oldest) = self.order.pop_front() {
                self.set.remove(&oldest);
            }
        }
        true
    }

    fn contains(&self, session_id: &str) -> bool {
        self.set.contains(session_id)
    }
}

/// 一次 QUIC 会话的全部状态。廉价可克隆。
#[derive(Clone)]
pub struct QuicSession {
    inner: Arc<Inner>,
}

struct Inner {
    /// 本会话归属的 Peer。所有帧都带上它——事件循环要靠它在多条
    peer_id: String,
    link: QuicLink,
    /// 本端主动发起的会话：`session_id -> 流`。
    opened: StdMutex<HashMap<String, OpenedStream>>,
    /// 对端发起的会话：`session_id -> 该会话的发送端`。
    accepted: StdMutex<HashMap<String, SendStream>>,
    /// 读循环任务。持有是为了让 [`QuicSession::shutdown`] 能取消它们——
    pumps: StdMutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    /// 接收侧读出的**原始帧字节**送往这里，由 runtime 的事件循环消费。
    inbound: mpsc::Sender<(String, Vec<u8>)>,
    /// 接流循环是否已启动。防止重复 spawn 造成两条 accept 循环抢同一条流。
    accepting: AtomicBool,
    /// 正在开流中的会话。防止每拍重复发起 `open_bi`。
    opening: StdMutex<HashSet<String>>,
    /// 开流尝试与「退回 SCTP」的判定状态。见 [`OpenTracker`]。
    open: StdMutex<OpenTracker>,
    /// **已经有字节写进 QUIC 流**的会话。
    wrote: StdMutex<HashSet<String>>,
    /// 已「就地了断」的会话：QUIC 数据面断了、而它已经有字节在途。
    dead: StdMutex<DeadSessions>,
    /// 控制流发送端（独立单向流）。`None` = 尚未打开。
    control_tx: StdMutex<Option<mpsc::Sender<Vec<u8>>>>,
    /// 控制流已就绪（`open_uni` 成功且魔数已写入）。
    control_ready: AtomicBool,
    /// 对端在 `QuicHello` 里通告的能力。可后到/更新：只快照一次会让
    /// 重建后迟到的 hello 永久失效，控制流再也起不来。
    caps: StdMutex<QuicCaps>,
    /// DATAGRAM 读循环是否已启动（caps 后到时只能补一次，不能重复 spawn）。
    datagram_started: AtomicBool,
    /// 测试用：控制流开流尝试次数（验证失败后可以重试）。
    #[cfg(test)]
    control_attempts: std::sync::atomic::AtomicUsize,
    /// 入站 DATAGRAM 通道（UDP 代理 / 未来 WireGuard/gotatun）。
    datagram_tx: Option<mpsc::Sender<(std::sync::Arc<str>, bytes::Bytes)>>,
}

/// 本端主动发起的会话持有的流。
struct OpenedStream {
    send: SendStream,
}

/// 「这个会话还能不能走 QUIC」的判定状态。
#[derive(Default)]
struct OpenTracker {
    /// `session_id -> (连续开流失败次数, 首次发起开流的时刻)`。
    attempts: HashMap<String, (u32, Instant)>,
    /// 已判定 QUIC 不可用、必须改走 SCTP 的会话。
    fallback: HashSet<String>,
}

impl OpenTracker {
    /// 记下开流起点。**重复调用不重置**——它是超时判定的锚点。
    fn begin(&mut self, session_id: &str) {
        self.attempts
            .entry(session_id.to_owned())
            .or_insert_with(|| (0, Instant::now()));
    }

    /// 记一次开流失败；返回 `true` 表示**本次判定**该会话退回 SCTP。
    fn fail(&mut self, session_id: &str) -> bool {
        let entry = self
            .attempts
            .entry(session_id.to_owned())
            .or_insert_with(|| (0, Instant::now()));
        entry.0 += 1;
        if entry.0 < QUIC_OPEN_MAX_FAILURES {
            return false;
        }
        self.fallback.insert(session_id.to_owned())
    }

    /// 是否已经判定退回 SCTP。
    fn in_fallback(&self, session_id: &str) -> bool {
        self.fallback.contains(session_id)
    }

    /// 开流等待是否已超上限（`now` 由调用方注入，便于测试）。
    fn wait_exceeded(&self, session_id: &str, now: Instant) -> bool {
        self.attempts
            .get(session_id)
            .is_some_and(|(_, first)| now.saturating_duration_since(*first) >= QUIC_OPEN_DEADLINE)
    }

    /// 标进退回集合；返回 `true` 表示这是一次**新的**判定
    fn mark(&mut self, session_id: &str) -> bool {
        self.fallback.insert(session_id.to_owned())
    }

    /// 会话关掉后清账：`session_id` 可能被复用（测试里就很常见）。
    fn clear(&mut self, session_id: &str) {
        self.attempts.remove(session_id);
        self.fallback.remove(session_id);
    }
}

impl QuicSession {
    pub fn new(
        peer_id: String,
        link: QuicLink,
        config: Arc<QuicConfig>,
        inbound: mpsc::Sender<(String, Vec<u8>)>,
        caps: QuicCaps,
        datagram_tx: Option<mpsc::Sender<(std::sync::Arc<str>, bytes::Bytes)>>,
    ) -> Self {
        let _ = config;
        Self {
            inner: Arc::new(Inner {
                peer_id,
                link,
                opened: StdMutex::new(HashMap::new()),
                accepted: StdMutex::new(HashMap::new()),
                pumps: StdMutex::new(HashMap::new()),
                inbound,
                accepting: AtomicBool::new(false),
                opening: StdMutex::new(HashSet::new()),
                open: StdMutex::new(OpenTracker::default()),
                wrote: StdMutex::new(HashSet::new()),
                dead: StdMutex::new(DeadSessions::default()),
                control_tx: StdMutex::new(None),
                control_ready: AtomicBool::new(false),
                caps: StdMutex::new(caps),
                datagram_started: AtomicBool::new(false),
                #[cfg(test)]
                control_attempts: std::sync::atomic::AtomicUsize::new(0),
                datagram_tx,
            }),
        }
    }

    pub fn link(&self) -> &QuicLink {
        &self.inner.link
    }

    /// 已建立的流数（诊断用）。
    pub fn stream_count(&self) -> usize {
        self.inner.opened.lock().expect("流表锁中毒").len()
            + self.inner.accepted.lock().expect("流表锁中毒").len()
    }

    /// 本会话是否还活着（对端没关）。
    pub fn is_alive(&self) -> bool {
        self.inner.link.connection().close_reason().is_none()
    }

    /// 启动对端能力对应的扩展通道（控制流 / DATAGRAM 接收）。
    pub fn start_extras(&self) {
        let caps = *self.inner.caps.lock().expect("QUIC caps 锁中毒");
        if caps.control {
            self.start_control_writer();
        }
        if caps.datagram && !self.inner.datagram_started.swap(true, Ordering::AcqRel) {
            self.start_datagram_reader();
        }
    }

    /// 更新对端能力。`QuicHello` 可能在会话建好之后才到（尤其是
    /// rebuild/rebind 之后），只快照一次会让控制流永远起不来，发布应答
    /// 只能走 SCTP——而 relay-only 下 SCTP 通道当时可能还没就绪。
    pub fn update_caps(&self, caps: QuicCaps) {
        {
            let mut guard = self.inner.caps.lock().expect("QUIC caps 锁中毒");
            *guard = QuicCaps {
                control: guard.control || caps.control,
                datagram: guard.datagram || caps.datagram,
            };
        }
        self.start_extras();
    }

    /// 控制流是否已就绪（可以安全地把控制帧改投 QUIC）。
    pub fn control_ready(&self) -> bool {
        self.inner.control_ready.load(Ordering::Relaxed)
    }

    /// 把一帧控制消息放进控制流发送队列。
    pub fn queue_control(&self, frame: Vec<u8>) -> bool {
        let guard = self.inner.control_tx.lock().expect("控制流锁中毒");
        match guard.as_ref() {
            Some(tx) => tx.try_send(frame).is_ok(),
            None => false,
        }
    }

    /// UDP 业务能否走 QUIC DATAGRAM：对端能力 + 传输层协商都成立。
    pub fn datagram_ok(&self) -> bool {
        self.inner.caps.lock().expect("QUIC caps 锁中毒").datagram
            && self.inner.link.datagram_ready()
    }

    /// 当前路径允许的单个 DATAGRAM 字节数。
    pub fn max_datagram_size(&self) -> Option<usize> {
        self.inner.link.max_datagram_size()
    }

    /// 发送一个 UDP DATAGRAM（不保证送达、不重传）。
    pub fn send_datagram(&self, bytes: &[u8]) -> Result<(), QuicDatagramError> {
        self.inner.link.send_datagram(bytes)
    }

    /// 打开本端的控制流（双向流，只写本端方向），并顺序写出队列里的帧。
    fn start_control_writer(&self) {
        let mut slot = self.inner.control_tx.lock().expect("控制流锁中毒");
        if slot.is_some() {
            return;
        }
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(256);
        *slot = Some(tx.clone());
        drop(slot);

        let session = self.clone();
        tokio::spawn(async move {
            #[cfg(test)]
            session
                .inner
                .control_attempts
                .fetch_add(1, Ordering::Relaxed);
            let (mut send, recv) = match session.inner.link.open_stream().await {
                Ok(pair) => pair,
                Err(error) => {
                    // 放开槽位：迟到的 QuicHello / 下一次 start_extras 还能重试。
                    // 旧实现把 `Some` 永久留在槽里，控制面此后只能走 SCTP。
                    session.reset_control_writer(&tx);
                    tracing::debug!(%error, "QUIC 控制流打开失败，控制帧继续走 SCTP");
                    return;
                }
            };
            // 本端不读对端在这个流上的方向；对端也不往这里写。
            drop(recv);
            if send.write_all(CONTROL_MAGIC).await.is_err() {
                session.reset_control_writer(&tx);
                return;
            }
            session.inner.control_ready.store(true, Ordering::Relaxed);
            tracing::info!(peer = %session.inner.peer_id, "QUIC 独立控制流已就绪");
            while let Some(frame) = rx.recv().await {
                if send
                    .write_all(&(frame.len() as u32).to_le_bytes())
                    .await
                    .is_err()
                {
                    break;
                }
                if send.write_all(&frame).await.is_err() {
                    break;
                }
            }
            session.inner.control_ready.store(false, Ordering::Relaxed);
            // 流已结束：放开槽位，后续能力更新还有机会重开。
            session.reset_control_writer(&tx);
            let _ = send.finish();
        });
    }

    /// 清掉控制流发送端槽位，使后续 `start_extras` 可以重新开流。
    ///
    /// 只在槽位仍指向本次尝试的 sender 时才清：并发出现的新尝试不能被误删。
    fn reset_control_writer(&self, expected: &mpsc::Sender<Vec<u8>>) {
        let mut slot = self.inner.control_tx.lock().expect("控制流锁中毒");
        if slot
            .as_ref()
            .is_some_and(|current| current.same_channel(expected))
        {
            *slot = None;
        }
    }

    /// 测试用：控制流开流尝试次数。
    #[cfg(test)]
    pub(crate) fn control_attempts(&self) -> usize {
        self.inner.control_attempts.load(Ordering::Relaxed)
    }

    /// 读取对端发来的 DATAGRAM，转交给事件循环按 UDP 代理规则路由。
    fn start_datagram_reader(&self) {
        let Some(tx) = self.inner.datagram_tx.clone() else {
            return;
        };
        let session = self.clone();
        tokio::spawn(async move {
            // `Arc<str>` 只克隆指针：UDP/WG 热路径上每秒上千包，每包
            let peer: std::sync::Arc<str> = std::sync::Arc::from(session.inner.peer_id.as_str());
            loop {
                match session.inner.link.read_datagram().await {
                    Ok(data) => {
                        // `data` 是 `Bytes`，直接移交，不再 `to_vec()` 复制。
                        if tx.send((peer.clone(), data)).await.is_err() {
                            return;
                        }
                    }
                    Err(_) => return,
                }
            }
        });
    }

    /// **本端发起**一条会话：开流并写入首帧（首帧必须是 `OpenSession`）。
    pub async fn open_session(
        &self,
        session_id: &str,
        frame: &ProxyFrame,
    ) -> Result<(), QuicOpenError> {
        {
            let opened = self.inner.opened.lock().expect("流表锁中毒");
            if opened.contains_key(session_id) {
                return Err(QuicOpenError::AlreadyOpen(session_id.to_owned()));
            }
        }
        let (mut send, recv) = self
            .inner
            .link
            .open_stream()
            .await
            .map_err(|e| QuicOpenError::Stream(e.to_string()))?;
        write_frame(&mut send, frame)
            .await
            .map_err(QuicOpenError::Send)?;

        let pump = tokio::spawn(pump_frames(
            self.clone(),
            session_id.to_owned(),
            recv,
            self.inner.inbound.clone(),
        ));
        self.inner
            .opened
            .lock()
            .expect("流表锁中毒")
            .insert(session_id.to_owned(), OpenedStream { send });
        self.inner
            .pumps
            .lock()
            .expect("流表锁中毒")
            .insert(session_id.to_owned(), pump);
        Ok(())
    }

    /// 启动接流循环。幂等。
    pub fn start_accept_loop(&self) {
        if self
            .inner
            .accepting
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let session = self.clone();
        tokio::spawn(async move {
            session.accept_loop().await;
        });
    }

    async fn accept_loop(self) {
        while self.is_alive() {
            let (send, mut recv) = match self.inner.link.accept_stream().await {
                Ok(pair) => pair,
                Err(error) => {
                    tracing::debug!(%error, "QUIC 接流结束");
                    return;
                }
            };
            // 先读 4 字节：控制流魔数，或数据流的帧长度前缀。
            let mut head = [0u8; 4];
            let mut filled = 0usize;
            while filled < head.len() {
                match recv.read(&mut head[filled..]).await {
                    Ok(Some(0)) | Ok(None) => break,
                    Ok(Some(n)) => filled += n,
                    Err(_) => break,
                }
            }
            if filled != head.len() {
                tracing::warn!("QUIC 收到一条不足 4 字节的流，已丢弃");
                continue;
            }
            if &head == CONTROL_MAGIC {
                // 对端控制流：只读；不占数据流的 session 映射。
                drop(send);
                let inbound = self.inner.inbound.clone();
                let peer = self.inner.peer_id.clone();
                tokio::spawn(async move {
                    while let Some(bytes) = read_frame_bytes(&mut recv).await {
                        if inbound.send((peer.clone(), bytes)).await.is_err() {
                            return;
                        }
                    }
                });
                continue;
            }
            let len = u32::from_le_bytes(head) as usize;
            if len == 0 || len > MAX_FRAME_BYTES {
                tracing::warn!(len, "QUIC 首帧长度非法，已丢弃");
                continue;
            }
            let mut first_bytes = vec![0u8; len];
            if read_exact_or_eof(&mut recv, &mut first_bytes)
                .await
                .is_none()
            {
                tracing::warn!("QUIC 首流读完长度后对端关闭，已丢弃");
                continue;
            }
            // 只解这一次，用来确定归属；转发给上层的仍是原始字节。
            let session_id = match ProxyFrame::decode(&first_bytes) {
                Ok(frame) => frame
                    .session_id()
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned),
                Err(error) => {
                    tracing::warn!(%error, "QUIC 首帧解码失败，已丢弃该流");
                    continue;
                }
            };
            let Some(session_id) = session_id else {
                // 空 id 必须拒绝而不是放过：它是个「看起来合法」的值，一旦
                tracing::warn!("QUIC 流的首帧不带有效 session_id，已丢弃");
                continue;
            };

            self.inner
                .accepted
                .lock()
                .expect("流表锁中毒")
                .insert(session_id.clone(), send);
            let pump = tokio::spawn(pump_frames(
                self.clone(),
                session_id.clone(),
                recv,
                self.inner.inbound.clone(),
            ));
            self.inner
                .pumps
                .lock()
                .expect("流表锁中毒")
                .insert(session_id.clone(), pump);

            if self
                .inner
                .inbound
                .send((self.inner.peer_id.clone(), first_bytes))
                .await
                .is_err()
            {
                return;
            }
        }
    }

    /// 确保该会话已开流。**不开流就不写任何字节**。
    pub fn ensure_stream(&self, session_id: &str) -> bool {
        if self.has_stream(session_id) {
            return false;
        }
        // 已经「就地了断」的会话**不再开流**：它的数据帧已被丢弃，只等一条
        if self.is_dead_quic_session(session_id) {
            return false;
        }
        // 已判定 QUIC 不可用的会话**不再发起开流**：否则每拍一次 `open_bi`、
        if !self.quic_usable(session_id) {
            return false;
        }
        // 同一拍只发起一次开流：流建立是异步的，期间每拍都会调用到这里，
        {
            let mut open = self.inner.open.lock().expect("开流跟踪表锁中毒");
            if open.in_fallback(session_id) {
                return false;
            }
            open.begin(session_id);
            let mut opening = self.inner.opening.lock().expect("开流中去重表锁中毒");
            if !opening.insert(session_id.to_owned()) {
                return false;
            }
        }
        let this = self.clone();
        let id = session_id.to_owned();
        tokio::spawn(async move {
            let (send, recv) = match this.inner.link.open_stream().await {
                Ok(pair) => pair,
                Err(error) => {
                    // 每拍一次的重试日志降到 DEBUG：真正的判定是
                    tracing::debug!(%error, session = %id, "QUIC 开流失败");
                    this.inner.opening.lock().expect("锁中毒").remove(&id);
                    this.note_open_failure(&id, "开流连续失败");
                    return;
                }
            };
            let pump = tokio::spawn(pump_frames(
                this.clone(),
                id.clone(),
                recv,
                this.inner.inbound.clone(),
            ));
            this.inner
                .opened
                .lock()
                .expect("流表锁中毒")
                .insert(id.clone(), OpenedStream { send });
            this.inner
                .pumps
                .lock()
                .expect("流表锁中毒")
                .insert(id.clone(), pump);
            this.inner.opening.lock().expect("锁中毒").remove(&id);
        });
        true
    }

    /// **非阻塞**地把一帧写进流，自动处理长度前缀。
    pub fn try_write_frame(
        &self,
        session_id: &str,
        body: &[u8],
        written: usize,
    ) -> Result<WriteProgress, QuicSendError> {
        let total = PREFIX_LEN.saturating_add(body.len());
        if written >= total {
            return Ok(WriteProgress::Wrote(0));
        }
        let mut record = Vec::with_capacity(total);
        record.extend_from_slice(&(body.len() as u32).to_le_bytes());
        record.extend_from_slice(body);
        let result = self.try_write(session_id, &record[written..]);
        // 只要有一个字节落进流里，这条会话就**再也不能改走 SCTP**：
        if matches!(result, Ok(WriteProgress::Wrote(n)) if n > 0) {
            self.note_quic_bytes(session_id);
        }
        result
    }

    /// 裸写：把给定的字节直接推进流，不加分帧。
    pub fn try_write(
        &self,
        session_id: &str,
        bytes: &[u8],
    ) -> Result<WriteProgress, QuicSendError> {
        let waker = std::task::Waker::from(Arc::new(NoopWake));
        let mut cx = std::task::Context::from_waker(&waker);

        // 本端开的流优先：那是热路径，不希望每次都去锁 accepted。
        let opened_result = {
            let mut opened = self.inner.opened.lock().expect("流表锁中毒");
            match opened.get_mut(session_id) {
                Some(stream) => Some(poll_write(&mut stream.send, bytes, &mut cx)),
                None => None,
            }
        };
        if let Some(result) = opened_result {
            return result;
        }

        let mut accepted = self.inner.accepted.lock().expect("流表锁中毒");
        match accepted.get_mut(session_id) {
            Some(send) => poll_write(send, bytes, &mut cx),
            None => Err(QuicSendError::NoSuchSession(session_id.to_owned())),
        }
    }

    /// 该会话的数据帧**本拍能不能走 QUIC**。
    pub fn quic_usable(&self, session_id: &str) -> bool {
        if !self.is_alive() {
            self.mark_sctp_fallback(session_id, "QUIC 链路已关闭");
            return false;
        }
        // **流已经建成 = 开流这条路径没有问题**，判定到此为止。
        if self.has_stream(session_id) {
            return true;
        }
        let open = self.inner.open.lock().expect("开流跟踪表锁中毒");
        if open.in_fallback(session_id) {
            return false;
        }
        if open.wait_exceeded(session_id, Instant::now()) {
            drop(open);
            self.mark_sctp_fallback(session_id, "开流等待超时");
            return false;
        }
        true
    }

    /// 只在该会话第一次被判定时记录——这是「传输层死了」唯一需要人看到的
    pub fn mark_sctp_fallback(&self, session_id: &str, reason: &str) -> bool {
        let newly = self
            .inner
            .open
            .lock()
            .expect("开流跟踪表锁中毒")
            .mark(session_id);
        if newly {
            self.log_sctp_fallback(session_id, reason);
        }
        newly
    }

    /// 记一次开流 / 首帧失败，到阈值即判定退回 SCTP。
    fn note_open_failure(&self, session_id: &str, reason: &str) {
        let newly = self
            .inner
            .open
            .lock()
            .expect("开流跟踪表锁中毒")
            .fail(session_id);
        if newly {
            self.log_sctp_fallback(session_id, reason);
        }
    }

    /// 「判定日志」只有一个出口：措辞与字段稳定，才 grep 得出来。
    fn log_sctp_fallback(&self, session_id: &str, reason: &str) {
        let fallbacks = super::note_sctp_fallback();
        if super::strict_mode() {
            tracing::error!(
                peer = %self.inner.peer_id,
                session = %session_id,
                reason,
                fallbacks,
                "严格 QUIC 模式：数据面回退到 SCTP（跑测应断言此计数为 0）"
            );
        } else {
            tracing::warn!(
                peer = %self.inner.peer_id,
                session = %session_id,
                reason,
                "QUIC 数据面不可用，该会话改走 SCTP"
            );
        }
    }

    /// 把一条会话钉成「不再走 QUIC」，但**不打**「改走 SCTP」那条判定日志。
    pub fn mark_quic_unusable(&self, session_id: &str) -> bool {
        self.inner
            .open
            .lock()
            .expect("开流跟踪表锁中毒")
            .mark(session_id)
    }

    /// 记下「这条会话已经有字节写进 QUIC 流」。
    fn note_quic_bytes(&self, session_id: &str) {
        self.inner
            .wrote
            .lock()
            .expect("会话状态锁中毒")
            .insert(session_id.to_owned());
    }

    /// 这条会话**是否已经有字节写进 QUIC 流**。
    pub fn has_quic_bytes(&self, session_id: &str) -> bool {
        self.inner
            .wrote
            .lock()
            .expect("会话状态锁中毒")
            .contains(session_id)
    }

    /// 就地了断一条会话：QUIC 数据面已断、而它已经有字节在流里飞。
    pub fn abort_dead_quic_session(&self, session_id: &str) -> bool {
        self.close_session(session_id);
        self.inner
            .dead
            .lock()
            .expect("会话状态锁中毒")
            .insert(session_id)
    }

    /// 这条会话是否已被就地了断（后续数据帧一律丢弃）。
    pub fn is_dead_quic_session(&self, session_id: &str) -> bool {
        self.inner
            .dead
            .lock()
            .expect("会话状态锁中毒")
            .contains(session_id)
    }

    /// 该会话是否已经可以写入（流已建立）。
    pub fn has_stream(&self, session_id: &str) -> bool {
        self.inner
            .opened
            .lock()
            .expect("流表锁中毒")
            .contains_key(session_id)
            || self
                .inner
                .accepted
                .lock()
                .expect("流表锁中毒")
                .contains_key(session_id)
    }

    /// 关掉一条会话的流。
    pub fn close_session(&self, session_id: &str) {
        if let Some(mut stream) = self
            .inner
            .opened
            .lock()
            .expect("流表锁中毒")
            .remove(session_id)
        {
            let _ = stream.send.finish();
        }
        if let Some(mut send) = self
            .inner
            .accepted
            .lock()
            .expect("流表锁中毒")
            .remove(session_id)
        {
            let _ = send.finish();
        }
        if let Some(pump) = self
            .inner
            .pumps
            .lock()
            .expect("流表锁中毒")
            .remove(session_id)
        {
            pump.abort();
        }
        // 会话关掉后清账：`session_id` 可能被复用，旧判定不能留着。
        self.inner
            .open
            .lock()
            .expect("开流跟踪表锁中毒")
            .clear(session_id);
        // （`dead` 的标记**不在这里清**：它要在了断之后继续挡住该会话的后续
        self.inner
            .wrote
            .lock()
            .expect("会话状态锁中毒")
            .remove(session_id);
    }

    /// 读循环自然结束后，回收它在 `pumps` 表里的句柄。
    fn finish_pump(&self, session_id: &str) {
        self.inner
            .pumps
            .lock()
            .expect("流表锁中毒")
            .remove(session_id);
    }

    /// 关闭当前会话表里所有数据流。
    pub fn close_all_streams(&self) {
        let ids: Vec<String> = {
            let opened = self.inner.opened.lock().expect("流表锁中毒");
            let accepted = self.inner.accepted.lock().expect("流表锁中毒");
            opened.keys().chain(accepted.keys()).cloned().collect()
        };
        for id in ids {
            self.close_session(&id);
        }
    }

    /// 关闭整条 QUIC 连接，并收掉所有后台任务。
    pub fn shutdown(&self, code: u32, reason: &str) {
        self.inner.link.close(code, reason);
        let mut pumps = self.inner.pumps.lock().expect("流表锁中毒");
        for (_, pump) in pumps.drain() {
            pump.abort();
        }
    }
}

#[cfg(test)]
mod open_tracker_tests {
    use super::*;

    /// 连续两次开流失败即判定退回 SCTP（单次可能只是抓拍，连续失败才是
    #[test]
    fn two_consecutive_failures_mark_fallback() {
        let mut tracker = OpenTracker::default();
        tracker.begin("s1");
        assert!(!tracker.in_fallback("s1"));
        assert!(!tracker.fail("s1"), "第一次失败不该判定退回");
        assert!(tracker.fail("s1"), "第二次连续失败必须判定退回");
        assert!(tracker.in_fallback("s1"), "判定是永久的，不会再发起开流");
    }

    /// 开流可能既不成功也不报错（连接半死）。「等下去」必须有上限，
    #[test]
    fn waiting_past_deadline_marks_fallback() {
        let mut tracker = OpenTracker::default();
        tracker.begin("s1");
        let first = tracker.attempts["s1"].1;
        assert!(!tracker.wait_exceeded("s1", first));
        assert!(!tracker.wait_exceeded("s1", first + QUIC_OPEN_DEADLINE - Duration::from_millis(1)));
        assert!(tracker.wait_exceeded("s1", first + QUIC_OPEN_DEADLINE));
    }

    /// `begin` 是超时判定的锚点：每拍都会调用，绝不能把起点往后推——
    #[test]
    fn begin_does_not_reset_the_deadline_anchor() {
        let mut tracker = OpenTracker::default();
        tracker.begin("s1");
        let first = tracker.attempts["s1"].1;
        tracker.begin("s1");
        assert_eq!(tracker.attempts["s1"].1, first);
    }

    /// 会话可能重开（`session_id` 复用）：关掉之后旧判定必须清干净，
    #[test]
    fn clear_forgets_both_failures_and_fallback() {
        let mut tracker = OpenTracker::default();
        tracker.begin("s1");
        tracker.fail("s1");
        tracker.fail("s1");
        assert!(tracker.in_fallback("s1"));

        tracker.clear("s1");
        assert!(!tracker.in_fallback("s1"));
        assert!(!tracker.wait_exceeded("s1", Instant::now() + QUIC_OPEN_DEADLINE * 2));
    }
}

#[cfg(test)]
mod dead_sessions_tests {
    use super::*;

    /// 死会话集合的上限：满表时淘汰**最老的**，而刚插入的标记必须活着。
    #[test]
    fn dead_sessions_evict_oldest_and_keep_the_newest() {
        let mut dead = DeadSessions::default();
        assert!(dead.insert("first"));
        assert!(!dead.insert("first"), "重复了断不算新的");
        for i in 0..DEAD_SESSIONS_MAX {
            dead.insert(&format!("s{i}"));
        }
        assert!(
            dead.contains(&format!("s{}", DEAD_SESSIONS_MAX - 1)),
            "最新的必须还在"
        );
        assert!(!dead.contains("first"), "最老的应当被淘汰");
        assert!(dead.insert("newest"), "满表后新插入的会话仍算新的");
        assert!(dead.contains("newest"), "刚了断的会话绝不能被淘汰");
        assert_eq!(dead.order.len(), DEAD_SESSIONS_MAX, "表必须保持有界");
    }
}

/// 把 quinn 的 `poll_write` 结果翻成我们要的三态。
fn poll_write(
    send: &mut SendStream,
    bytes: &[u8],
    cx: &mut std::task::Context<'_>,
) -> Result<WriteProgress, QuicSendError> {
    match std::pin::Pin::new(send).poll_write(cx, bytes) {
        std::task::Poll::Ready(Ok(n)) => Ok(WriteProgress::Wrote(n)),
        // 流控窗口满：一个字节都写不进。等下一拍再问。
        std::task::Poll::Pending => Ok(WriteProgress::Blocked),
        std::task::Poll::Ready(Err(error)) => Err(QuicSendError::Io(error.to_string())),
    }
}

/// 永不唤醒的 waker。见 [`QuicSession::try_write`] 的说明。
struct NoopWake;

impl std::task::Wake for NoopWake {
    fn wake(self: Arc<Self>) {}
}

/// 一次非阻塞写的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteProgress {
    /// 写进了 `n` 字节。`n == 0` 表示对端流已关且缓冲区已排空。
    Wrote(usize),
    /// 流控窗口满，本拍一个字节也写不进。
    Blocked,
}

/// 会话的读循环：一直读到流关闭。
async fn pump_frames(
    session: QuicSession,
    session_id: String,
    mut recv: RecvStream,
    inbound: mpsc::Sender<(String, Vec<u8>)>,
) {
    loop {
        let Some(bytes) = read_frame_bytes(&mut recv).await else {
            break;
        };
        // 通道满 = 消费端暂时跟不上：等待即可（见函数文档）。
        if inbound
            .send((session.inner.peer_id.clone(), bytes))
            .await
            .is_err()
        {
            break;
        }
    }
    // 读循环结束（对端 FIN / 连接关闭）时必须摘掉自己的 JoinHandle，
    session.finish_pump(&session_id);
}

/// 把一个帧写进流。
async fn write_frame(send: &mut SendStream, frame: &ProxyFrame) -> Result<(), QuicSendError> {
    let body = frame
        .encode()
        .map_err(|e| QuicSendError::Encode(e.to_string()))?;
    write_encoded(send, &body).await
}

/// 写一段已编码的帧体，自动补长度前缀。
async fn write_encoded(send: &mut SendStream, body: &[u8]) -> Result<(), QuicSendError> {
    if body.len() > MAX_FRAME_BYTES {
        return Err(QuicSendError::TooLarge(body.len()));
    }
    send.write_all(&(body.len() as u32).to_le_bytes())
        .await
        .map_err(|e| QuicSendError::Io(e.to_string()))?;
    send.write_all(body)
        .await
        .map_err(|e| QuicSendError::Io(e.to_string()))?;
    Ok(())
}

/// 从流里读出一个帧的**原始字节**。
pub async fn read_frame_bytes(recv: &mut RecvStream) -> Option<Vec<u8>> {
    let mut head = [0u8; 4];
    read_exact_or_eof(recv, &mut head).await?;
    let len = u32::from_le_bytes(head) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        tracing::warn!(
            len,
            limit = MAX_FRAME_BYTES,
            "QUIC 帧长度非法，丢弃该流剩余数据"
        );
        return None;
    }
    let mut body = vec![0u8; len];
    read_exact_or_eof(recv, &mut body).await?;
    Some(body)
}

/// 读满 `buf`；流结束时返回 `None`。
async fn read_exact_or_eof(recv: &mut RecvStream, buf: &mut [u8]) -> Option<()> {
    let mut filled = 0usize;
    while filled < buf.len() {
        // quinn 的 `read` 用 `None` 表示 FIN（不是 `Some(0)`），与
        match recv.read(&mut buf[filled..]).await.ok()? {
            None | Some(0) => return None,
            Some(n) => filled += n,
        }
    }
    Some(())
}

/// 开流失败。
#[derive(Debug)]
pub enum QuicOpenError {
    AlreadyOpen(String),
    /// `open_bi` 失败：连接已断或流数达上限。
    Stream(String),
    /// 首帧写入失败。
    Send(QuicSendError),
}

impl std::fmt::Display for QuicOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyOpen(id) => write!(f, "会话 {id} 已开过流"),
            Self::Stream(e) => write!(f, "开流失败: {e}"),
            Self::Send(e) => write!(f, "首帧写入失败: {e}"),
        }
    }
}

impl std::error::Error for QuicOpenError {}

/// 发帧失败。
#[derive(Debug)]
pub enum QuicSendError {
    NoSuchSession(String),
    Encode(String),
    Io(String),
    /// 帧超过 [`MAX_FRAME_BYTES`]。不截断——半个帧只会让对端解析错位。
    TooLarge(usize),
}

impl std::fmt::Display for QuicSendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSuchSession(id) => write!(f, "会话 {id} 未建立流，丢弃该帧"),
            Self::Encode(e) => write!(f, "帧编码失败: {e}"),
            Self::Io(e) => write!(f, "写入 QUIC 流失败: {e}"),
            Self::TooLarge(len) => {
                write!(f, "帧长 {len} 字节超过上限 {MAX_FRAME_BYTES}，拒绝发送")
            }
        }
    }
}

impl std::error::Error for QuicSendError {}
