//! `_rdp` host: a small TCP service embedded in the TaroMesh daemon.

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex as StdMutex, RwLock,
    },
    time::Duration,
};

use anyhow::{Context, Result};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};

use crate::{
    audio::AudioCapture,
    capture::{primary_display_size, spawn_capture, CaptureConfig, VideoProfile},
    cursor,
    file::SharedDir,
    input::InputInjector,
    protocol::{
        read_json, write_audio, write_json, AudioHeader, CaptureSource, Channel, ControlEvent,
        ControlServerEvent, FileRequest, FileResponse, Hello, HelloAck, WhiteboardStroke,
    },
};

/// Shared password so the GUI can change it without restarting the host.
pub type PasswordHandle = Arc<RwLock<String>>;

/// 每条控制连接出站队列的条目上限。
const CONTROL_QUEUE_CAPACITY: usize = 64;
/// 给"不可静默丢"事件预留的槽位（白板 Clear/Undo/剪贴板响应/错误）。
const CONTROL_RESERVED_SLOTS: usize = 8;
/// 每条控制连接出站队列的估算字节预算（单条协议消息上限 4MiB）。
const CONTROL_QUEUE_BYTES: u64 = 4 * 1024 * 1024;

/// 控制事件的丢弃优先级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlPriority {
    /// 最新值有效或可重发：光标、Pong、剪贴板"变化通知"、白板笔迹。
    Lossy,
    /// 丢了会让 UI 挂起或白板状态错位：剪贴板响应、错误、白板状态事件。
    Critical,
}

/// 分类穷尽全部变体：以后新增事件时编译器会强制作者先想清楚能不能丢。
fn control_priority(event: &ControlServerEvent) -> ControlPriority {
    match event {
        ControlServerEvent::CursorShape { .. }
        | ControlServerEvent::Pong { .. }
        | ControlServerEvent::ClipboardFilesChanged { .. }
        | ControlServerEvent::WhiteboardStroke { .. } => ControlPriority::Lossy,
        ControlServerEvent::ClipboardText { .. }
        | ControlServerEvent::ClipboardFiles { .. }
        | ControlServerEvent::ClipboardFilesStaged { .. }
        | ControlServerEvent::Error { .. }
        | ControlServerEvent::WhiteboardClear
        | ControlServerEvent::WhiteboardUndo
        | ControlServerEvent::WhiteboardVisible { .. } => ControlPriority::Critical,
    }
}

/// 估算一条事件在队列里占的字节数。
fn approx_event_bytes(event: &ControlServerEvent) -> usize {
    const BASE: usize = 64;
    match event {
        ControlServerEvent::ClipboardText { text } => BASE + text.len(),
        ControlServerEvent::ClipboardFiles { paths }
        | ControlServerEvent::ClipboardFilesStaged { paths } => {
            BASE + paths.iter().map(|path| path.len() + 8).sum::<usize>()
        }
        ControlServerEvent::ClipboardFilesChanged { names, .. } => {
            BASE + names.iter().map(|name| name.len() + 8).sum::<usize>()
        }
        ControlServerEvent::Error { message } => BASE + message.len(),
        ControlServerEvent::CursorShape { cursor, image } => {
            BASE + cursor.as_ref().map(|name| name.len()).unwrap_or(0)
                + image.as_ref().map(|image| image.rgba.len()).unwrap_or(0)
        }
        ControlServerEvent::WhiteboardStroke { stroke } => {
            // 每个点两个 f32 的 JSON 约 30–40 字节。
            BASE + stroke.points.len() * 40 + 32
        }
        ControlServerEvent::Pong { .. } => BASE,
        ControlServerEvent::WhiteboardClear
        | ControlServerEvent::WhiteboardUndo
        | ControlServerEvent::WhiteboardVisible { .. } => BASE,
    }
}

/// 原子地做饱和减法，避免并发下把 gauge 减到 0 以下。
fn sub_saturating(value: &AtomicU64, bytes: u64) {
    let _ = value.try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
        Some(current.saturating_sub(bytes))
    });
}

/// 一条控制连接的出站队列计数器。
#[derive(Debug, Default)]
struct ControlStats {
    dropped_lossy: AtomicU64,
    dropped_critical: AtomicU64,
    backlog_bytes: AtomicU64,
    high_water: AtomicU64,
}

/// 一条控制连接的出站队列：有界 + try_send。
#[derive(Debug)]
struct ControlSink {
    tx: mpsc::Sender<Arc<ControlServerEvent>>,
    stats: Arc<ControlStats>,
    global: Arc<HostTraffic>,
}

impl ControlSink {
    fn new(tx: mpsc::Sender<Arc<ControlServerEvent>>, global: Arc<HostTraffic>) -> Self {
        Self {
            tx,
            stats: Arc::new(ControlStats::default()),
            global,
        }
    }

    fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    /// 入队一条事件；返回是否成功。
    fn enqueue(&self, event: Arc<ControlServerEvent>) -> bool {
        let bytes = approx_event_bytes(&event) as u64;
        let priority = control_priority(&event);
        // 可丢事件给关键事件留出预留槽：宁可丢光标/笔迹，也不丢剪贴板响应。
        if priority == ControlPriority::Lossy && self.tx.capacity() <= CONTROL_RESERVED_SLOTS {
            self.record_drop(true);
            return false;
        }
        let backlog = self.stats.backlog_bytes.load(Ordering::Relaxed);
        if backlog.saturating_add(bytes) > CONTROL_QUEUE_BYTES {
            self.record_drop(true);
            return false;
        }
        match self.tx.try_send(event) {
            Ok(()) => {
                let current = self.stats.backlog_bytes.fetch_add(bytes, Ordering::Relaxed) + bytes;
                self.stats.high_water.fetch_max(current, Ordering::Relaxed);
                self.global
                    .control_backlog_bytes
                    .fetch_add(bytes, Ordering::Relaxed);
                true
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.record_drop(priority == ControlPriority::Lossy);
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.record_drop(false);
                false
            }
        }
    }

    fn record_drop(&self, lossy: bool) {
        let total = if lossy {
            self.stats.dropped_lossy.fetch_add(1, Ordering::Relaxed)
        } else {
            self.stats.dropped_critical.fetch_add(1, Ordering::Relaxed)
        };
        self.global.control_dropped.fetch_add(1, Ordering::Relaxed);
        // 限频：每 256 条丢一次日志，避免"丢包日志本身"变成新的风暴。
        if (total + 1) % 256 == 1 {
            tracing::warn!(
                lossy,
                backlog_bytes = self.stats.backlog_bytes.load(Ordering::Relaxed),
                dropped = total + 1,
                "控制通道过载，已丢弃事件（慢客户端降级）"
            );
        }
    }
}

impl Drop for ControlSink {
    fn drop(&mut self) {
        let left = self.stats.backlog_bytes.swap(0, Ordering::Relaxed);
        sub_saturating(&self.global.control_backlog_bytes, left);
    }
}

/// Fans whiteboard changes out to every active controller of this host.
#[derive(Debug, Default)]
pub struct WhiteboardHub {
    inner: StdMutex<HubInner>,
}

#[derive(Debug, Default)]
struct HubInner {
    next_id: u64,
    clients: HashMap<u64, Arc<ControlSink>>,
}

impl WhiteboardHub {
    fn register(&self, sink: Arc<ControlSink>) -> u64 {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        inner.next_id = inner.next_id.wrapping_add(1);
        let id = inner.next_id;
        inner.clients.insert(id, sink);
        id
    }

    fn unregister(&self, id: u64) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        inner.clients.remove(&id);
    }

    fn broadcast_except(&self, except: u64, event: ControlServerEvent) {
        // 只克隆一次（Arc），避免 N 个客户端各深拷贝一份笔迹。
        let event = Arc::new(event);
        let mut dead = Vec::new();
        {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            for (id, sink) in &inner.clients {
                if *id == except {
                    continue;
                }
                if sink.is_closed() {
                    dead.push(*id);
                    continue;
                }
                sink.enqueue(Arc::clone(&event));
            }
        }
        if !dead.is_empty() {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            for id in dead {
                inner.clients.remove(&id);
            }
        }
    }
}

/// Passive-host byte counters for the GUI connection list.
#[derive(Debug, Default)]
pub struct HostTraffic {
    pub up_bytes: AtomicU64,
    pub down_bytes: AtomicU64,
    /// 控制通道因慢客户端丢弃的事件数（全局累计）。
    pub control_dropped: AtomicU64,
    /// 所有控制连接在途控制事件的估算字节数（gauge）。
    pub control_backlog_bytes: AtomicU64,
}

#[derive(Debug, Clone)]
pub struct HostConfig {
    pub password: PasswordHandle,
    pub shared_dir: PathBuf,
    pub capture: CaptureConfig,
    pub whiteboard_hub: Arc<WhiteboardHub>,
    pub traffic: Arc<HostTraffic>,
}

impl HostConfig {
    pub fn new(
        password: impl Into<String>,
        shared_dir: impl Into<PathBuf>,
        capture: CaptureConfig,
    ) -> Self {
        Self {
            password: Arc::new(RwLock::new(password.into())),
            shared_dir: shared_dir.into(),
            capture,
            whiteboard_hub: Arc::new(WhiteboardHub::default()),
            traffic: Arc::new(HostTraffic::default()),
        }
    }
}

/// Accept `_rdp` controller connections until the listener is dropped.
pub async fn serve(listener: TcpListener, config: HostConfig) -> Result<()> {
    let config = Arc::new(config);
    let shared = Arc::new(SharedDir::new(&config.shared_dir)?);
    tracing::info!(
        addr = %listener.local_addr()?,
        shared_dir = %shared.root().display(),
        "远程桌面 _rdp 服务已监听"
    );
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(%error, "远程桌面 accept 失败");
                continue;
            }
        };
        let config = Arc::clone(&config);
        let shared = Arc::clone(&shared);
        tokio::spawn(async move {
            if let Err(error) = handle_connection(stream, peer, config, shared).await {
                tracing::debug!(%peer, %error, "远程桌面连接结束");
            }
        });
    }
}

/// Proxy every accepted `_rdp` connection to a capture/input worker running in
pub async fn serve_proxy(listener: TcpListener, upstream: SocketAddr) -> Result<()> {
    tracing::info!(
        addr = %listener.local_addr()?,
        %upstream,
        "远程桌面 _rdp 服务已监听（转发到用户会话 Worker）"
    );
    loop {
        let (mut inbound, peer) = match listener.accept().await {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(%error, "远程桌面 accept 失败");
                continue;
            }
        };
        tokio::spawn(async move {
            match TcpStream::connect(upstream).await {
                Ok(mut outbound) => {
                    if let Err(error) =
                        tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await
                    {
                        tracing::debug!(%peer, %error, "远程桌面 Worker 转发结束");
                    }
                }
                Err(error) => {
                    tracing::warn!(%peer, %upstream, %error, "连接远程桌面 Worker 失败");
                }
            }
        });
    }
}

/// Demand/idle bookkeeping shared by the Windows service proxy and the worker
#[derive(Debug, Default)]
pub struct WorkerDemand {
    pub demand: AtomicBool,
    pub active: AtomicUsize,
    pub last_active: StdMutex<Option<std::time::Instant>>,
    pub up_bytes: AtomicU64,
    pub down_bytes: AtomicU64,
    /// Set by a password change: the monitor kills the current worker and
    pub restart: AtomicBool,
    pub wake: tokio::sync::Notify,
}

impl WorkerDemand {
    pub fn note_started(&self) {
        self.demand.store(true, Ordering::Relaxed);
        self.active.fetch_add(1, Ordering::AcqRel);
        self.note_activity();
        self.wake.notify_waiters();
    }

    pub fn note_finished(&self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
        self.note_activity();
        self.wake.notify_waiters();
    }

    fn note_activity(&self) {
        if let Ok(mut last) = self.last_active.lock() {
            *last = Some(std::time::Instant::now());
        }
    }

    pub fn idle_for(&self) -> Option<Duration> {
        self.last_active
            .lock()
            .ok()
            .and_then(|last| *last)
            .map(|last| last.elapsed())
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire) > 0
    }

    /// 探活：Worker 端口**能连上**不代表它还活着。
    ///
    /// 已回收（killed）的 Worker 进程若仍持有监听 socket，TCP 三次握手会成功，
    /// 但再也不会有任何数据 —— 直接转发会让控制端在 RDP 握手第一步读到 EOF
    /// （"读取 RDP 消息长度失败: unexpected end of file"）。
    ///
    /// 所以只 connect 成功是不够的：必须让对端**真正回一个 HelloAck**。
    /// 这里发一个空密码的 Hello（不含真实密码），收到任何合法 HelloAck
    /// 即证明 Worker 在正常 accept/处理；否则视为僵尸。
    pub async fn probe(address: SocketAddr) -> bool {
        let connect = tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(address)).await;
        let Ok(Ok(mut stream)) = connect else {
            return false;
        };
        // 探活用空密码：Worker 会立刻回 ok=false（访问密码错误），
        // 这已经足以证明它活着，且不会建立任何可用会话。
        let hello = crate::protocol::Hello::new("", crate::protocol::Channel::Control);
        let respond = async {
            if crate::protocol::write_json(&mut stream, &hello).await.is_err() {
                return false;
            }
            crate::protocol::read_json::<_, crate::protocol::HelloAck>(&mut stream)
                .await
                .is_ok()
        };
        matches!(
            tokio::time::timeout(Duration::from_secs(2), respond).await,
            Ok(true)
        )
    }

    /// Wait until the monitor publishes an upstream, or the timeout expires.
    pub async fn wait_upstream(
        upstream: &Arc<std::sync::RwLock<Option<SocketAddr>>>,
        timeout: Duration,
    ) -> Option<SocketAddr> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Some(address) = *upstream.read().unwrap_or_else(|poison| poison.into_inner()) {
                return Some(address);
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

/// Like [`serve_proxy`], but the upstream can be replaced while the service is
pub async fn serve_proxy_dynamic(
    listener: TcpListener,
    upstream: Arc<std::sync::RwLock<Option<SocketAddr>>>,
    demand: Arc<WorkerDemand>,
) -> Result<()> {
    tracing::info!(
        addr = %listener.local_addr()?,
        "远程桌面 _rdp 服务已监听（等待用户会话 Worker）"
    );
    loop {
        let (mut inbound, peer) = match listener.accept().await {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(%error, "远程桌面 accept 失败");
                continue;
            }
        };
        demand.note_started();
        let demand_for_task = Arc::clone(&demand);
        let upstream_for_task = Arc::clone(&upstream);
        tokio::spawn(async move {
            // 缓存的 upstream 可能是**僵尸 Worker**：进程还在、端口仍被占用，
            // 但已不再处理连接（TCP 能连上、握手永远没应答）。此时直接转发会
            // 让客户端收到 EOF（"读取 RDP 消息长度失败: unexpected end of file"）。
            // 只有探活通过才复用缓存，否则丢弃缓存等 monitor 重新拉起 Worker。
            let cached = {
                let guard = upstream_for_task
                    .read()
                    .unwrap_or_else(|poison| poison.into_inner());
                *guard
            };
            let target = match cached {
                Some(target) if WorkerDemand::probe(target).await => Some(target),
                Some(stale) => {
                    tracing::warn!(%stale, "远程桌面 Worker 无响应，丢弃缓存地址并等待重启");
                    upstream_for_task
                        .write()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .take();
                    WorkerDemand::wait_upstream(&upstream_for_task, Duration::from_secs(10)).await
                }
                None => {
                    WorkerDemand::wait_upstream(&upstream_for_task, Duration::from_secs(10)).await
                }
            };
            let Some(target) = target else {
                tracing::debug!(%peer, "远程桌面 Worker 尚未就绪，拒绝本次连接");
                demand_for_task.note_finished();
                return;
            };
            match TcpStream::connect(target).await {
                Ok(mut outbound) => {
                    let (mut read_in, mut write_in) = inbound.split();
                    let (mut read_out, mut write_out) = outbound.split();
                    let up_counter = Arc::clone(&demand_for_task);
                    let down_counter = Arc::clone(&demand_for_task);
                    let up = async move {
                        let mut buffer = vec![0u8; 64 * 1024];
                        loop {
                            let read = match read_in.read(&mut buffer).await {
                                Ok(0) => break Ok(()),
                                Ok(read) => read,
                                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                                    continue
                                }
                                Err(error) => break Err(error),
                            };
                            if let Err(error) = write_out.write_all(&buffer[..read]).await {
                                break Err(error);
                            }
                            up_counter
                                .up_bytes
                                .fetch_add(read as u64, Ordering::Relaxed);
                        }
                    };
                    let down = async move {
                        let mut buffer = vec![0u8; 64 * 1024];
                        loop {
                            let read = match read_out.read(&mut buffer).await {
                                Ok(0) => break Ok(()),
                                Ok(read) => read,
                                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                                    continue
                                }
                                Err(error) => break Err(error),
                            };
                            if let Err(error) = write_in.write_all(&buffer[..read]).await {
                                break Err(error);
                            }
                            down_counter
                                .down_bytes
                                .fetch_add(read as u64, Ordering::Relaxed);
                        }
                    };
                    let (up, down) = tokio::join!(up, down);
                    if up.is_err() || down.is_err() {
                        tracing::debug!(%peer, "远程桌面 Worker 转发结束");
                    }
                }
                Err(error) => {
                    tracing::warn!(%peer, %target, %error, "连接远程桌面 Worker 失败");
                }
            }
            demand_for_task.note_finished();
        });
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    config: Arc<HostConfig>,
    shared: Arc<SharedDir>,
) -> Result<()> {
    stream.set_nodelay(true).ok();
    let hello: Hello = read_json(&mut stream)
        .await
        .context("读取 RDP Hello 失败")?;
    if hello.version != crate::protocol::PROTOCOL_VERSION {
        let _ = write_json(
            &mut stream,
            &HelloAck::error(format!("协议版本不匹配: {}", hello.version)),
        )
        .await;
        anyhow::bail!("协议版本不匹配");
    }
    let expected = config
        .password
        .read()
        .map(|value| value.clone())
        .unwrap_or_default();
    if hello.password != expected {
        let _ = write_json(&mut stream, &HelloAck::error("访问密码错误")).await;
        anyhow::bail!("访问密码错误");
    }
    tracing::info!(%peer, channel = ?hello.channel, client = %hello.client, "远程桌面通道已接入");

    match hello.channel {
        Channel::Control => control_loop(stream, peer, config, shared).await,
        Channel::Video => video_loop(stream, config).await,
        Channel::Audio => audio_loop(stream, config).await,
        Channel::File => file_loop(stream, shared, config).await,
    }
}

async fn control_loop(
    mut stream: TcpStream,
    peer: SocketAddr,
    config: Arc<HostConfig>,
    shared: Arc<SharedDir>,
) -> Result<()> {
    let mut injector = match InputInjector::new(Arc::clone(&config.capture.wayland)) {
        Ok(injector) => Some(injector),
        Err(error) => {
            // Input injection may be unavailable (no graphical session, a
            tracing::warn!(%peer, %error, "远程桌面输入注入不可用，控制通道继续服务");
            None
        }
    };
    let (whiteboard, whiteboard_visible) = config.capture.whiteboard_snapshot();
    let profile = config.capture.profile();
    write_json(
        &mut stream,
        &HelloAck {
            ok: true,
            message: "control ready".into(),
            width: 0,
            height: 0,
            codec: crate::protocol::CodecId::Jpeg,
            fps: profile.fps,
            codecs: config.capture.available_codecs(),
            displays: crate::capture::displays(),
            windows: crate::capture::windows(),
            cameras: crate::capture::cameras(&config.capture.ffmpeg_path),
            whiteboard,
            whiteboard_visible,
            source: config.capture.source(),
            audio: config.capture.audio_enabled,
            audio_sample_rate: 0,
            audio_channels: 0,
            quality: profile.quality,
            max_width: profile.max_width,
        },
    )
    .await?;

    let (mut reader, writer) = stream.into_split();
    let (out_tx, mut out_rx) = mpsc::channel::<Arc<ControlServerEvent>>(CONTROL_QUEUE_CAPACITY);
    let sink = Arc::new(ControlSink::new(out_tx, Arc::clone(&config.traffic)));
    let client_id = config.whiteboard_hub.register(Arc::clone(&sink));
    let writer_stats = Arc::clone(&sink.stats);
    let writer_traffic = Arc::clone(&config.traffic);
    let writer_task = tokio::spawn(async move {
        let mut writer = writer;
        while let Some(event) = out_rx.recv().await {
            let bytes = approx_event_bytes(&event) as u64;
            if write_json(&mut writer, &*event).await.is_err() {
                break;
            }
            // 写成功后从在途预算里扣掉；写失败则保留，交给 drop 统一结算。
            sub_saturating(&writer_stats.backlog_bytes, bytes);
            sub_saturating(&writer_traffic.control_backlog_bytes, bytes);
        }
    });
    let cursor_sink = Arc::clone(&sink);
    let cursor_task = tokio::spawn(async move {
        let mut last = None;
        let mut ticker = tokio::time::interval(Duration::from_millis(150));
        loop {
            ticker.tick().await;
            let Some(shape) = cursor::current() else {
                continue;
            };
            if last == Some(shape.serial) {
                continue;
            }
            let event = Arc::new(ControlServerEvent::CursorShape {
                cursor: shape.cursor,
                image: shape.image,
            });
            if cursor_sink.enqueue(event) {
                // 只有真正入队才推进 serial：队列满时下个 tick 自动重试
                last = Some(shape.serial);
            } else if cursor_sink.is_closed() {
                break;
            }
        }
    });
    let watch_task = tokio::spawn(clipboard_watch(
        shared.root().to_path_buf(),
        Arc::clone(&sink),
    ));

    loop {
        let event: ControlEvent = match read_json(&mut reader).await {
            Ok(event) => event,
            Err(_) => break,
        };
        match &event {
            ControlEvent::Ping { timestamp } => {
                sink.enqueue(Arc::new(ControlServerEvent::Pong {
                    timestamp: *timestamp,
                }));
                continue;
            }
            ControlEvent::SetCaptureSource { source } => {
                config.capture.set_source(*source);
                continue;
            }
            ControlEvent::SetVideoProfile {
                max_width,
                quality,
                fps,
            } => {
                config.capture.set_profile(VideoProfile {
                    max_width: *max_width,
                    quality: *quality,
                    fps: *fps,
                });
                // 超清档位优先 RGB JPEG：H.264/VP9 的 4:2:0 色度抽样会把
                config.capture.set_auto_codec_override(
                    (*quality >= 90).then_some(crate::protocol::CodecId::Jpeg),
                );
                continue;
            }
            ControlEvent::SetCodec { codec } => {
                let override_codec = match codec.trim().to_ascii_lowercase().as_str() {
                    "" | "auto" | "default" => None,
                    other => crate::protocol::CodecId::parse(other),
                };
                config.capture.set_codec_override(override_codec);
                continue;
            }
            ControlEvent::WhiteboardStroke {
                color,
                width,
                points,
            } => {
                let mut stroke = WhiteboardStroke {
                    color: *color,
                    width: *width,
                    points: points.clone(),
                };
                // 笔迹，在线 viewer 与后加入 viewer 的 HelloAck 快照会不一致，
                crate::whiteboard::normalize_stroke(&mut stroke);
                if stroke.points.is_empty() {
                    continue;
                }
                if let Ok(mut board) = config.capture.whiteboard.write() {
                    board.add_stroke(stroke.clone());
                }
                config.capture.mark_whiteboard_dirty();
                config
                    .whiteboard_hub
                    .broadcast_except(client_id, ControlServerEvent::WhiteboardStroke { stroke });
                continue;
            }
            ControlEvent::WhiteboardClear => {
                if let Ok(mut board) = config.capture.whiteboard.write() {
                    board.clear();
                }
                config.capture.mark_whiteboard_dirty();
                config
                    .whiteboard_hub
                    .broadcast_except(client_id, ControlServerEvent::WhiteboardClear);
                continue;
            }
            ControlEvent::WhiteboardUndo => {
                if let Ok(mut board) = config.capture.whiteboard.write() {
                    board.undo();
                }
                config.capture.mark_whiteboard_dirty();
                config
                    .whiteboard_hub
                    .broadcast_except(client_id, ControlServerEvent::WhiteboardUndo);
                continue;
            }
            ControlEvent::WhiteboardVisible { visible } => {
                if let Ok(mut board) = config.capture.whiteboard.write() {
                    board.set_visible(*visible);
                }
                config.capture.mark_whiteboard_dirty();
                config.whiteboard_hub.broadcast_except(
                    client_id,
                    ControlServerEvent::WhiteboardVisible { visible: *visible },
                );
                continue;
            }
            _ => {}
        }
        if matches!(config.capture.source(), CaptureSource::Camera { .. }) {
            // A camera view is watch-only: never inject the controller's
            continue;
        }
        let Some(injector) = injector.as_mut() else {
            continue;
        };
        injector.set_geometry(config.capture.geometry());
        if matches!(event, ControlEvent::ClipboardGet) {
            let response = match injector.clipboard_text() {
                Ok(text) => ControlServerEvent::ClipboardText { text },
                Err(error) => ControlServerEvent::Error {
                    message: format!("{error:#}"),
                },
            };
            sink.enqueue(Arc::new(response));
            continue;
        }
        match &event {
            ControlEvent::ClipboardFilesGet => {
                let response = match injector.clipboard_files() {
                    Ok(paths) => ControlServerEvent::ClipboardFiles { paths },
                    Err(error) => ControlServerEvent::Error {
                        message: format!("{error:#}"),
                    },
                };
                sink.enqueue(Arc::new(response));
                continue;
            }
            ControlEvent::ClipboardFilesSet { paths, paste } => {
                let mut absolute = Vec::with_capacity(paths.len());
                for path in paths {
                    match shared.resolve(path) {
                        Ok(path) => absolute.push(path.to_string_lossy().into_owned()),
                        Err(error) => {
                            sink.enqueue(Arc::new(ControlServerEvent::Error {
                                message: format!("{error:#}"),
                            }));
                        }
                    }
                }
                if let Err(error) = injector.set_clipboard_files(&absolute) {
                    sink.enqueue(Arc::new(ControlServerEvent::Error {
                        message: format!("{error:#}"),
                    }));
                    continue;
                }
                if *paste {
                    if let Err(error) = injector.paste() {
                        sink.enqueue(Arc::new(ControlServerEvent::Error {
                            message: format!("{error:#}"),
                        }));
                    }
                }
                continue;
            }
            ControlEvent::ClipboardFilesStage => {
                let files = match injector.clipboard_files() {
                    Ok(files) => files,
                    Err(error) => {
                        sink.enqueue(Arc::new(ControlServerEvent::Error {
                            message: format!("{error:#}"),
                        }));
                        continue;
                    }
                };
                let root = shared.root().to_path_buf();
                let out = Arc::clone(&sink);
                tokio::task::spawn_blocking(move || {
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|duration| duration.as_millis().to_string())
                        .unwrap_or_else(|_| "clipboard".to_owned());
                    let paths = files
                        .into_iter()
                        .map(std::path::PathBuf::from)
                        .collect::<Vec<_>>();
                    let response = match crate::clipboard::stage_paths(&root, &paths, &stamp) {
                        Ok(staged) => ControlServerEvent::ClipboardFilesStaged {
                            paths: staged
                                .iter()
                                .filter_map(|path| path.strip_prefix(&root).ok())
                                .map(|path| path.to_string_lossy().replace('\\', "/"))
                                .collect(),
                        },
                        Err(error) => ControlServerEvent::Error {
                            message: format!("{error:#}"),
                        },
                    };
                    out.enqueue(Arc::new(response));
                });
                continue;
            }
            _ => {}
        }
        if let Err(error) = injector.apply(&event) {
            tracing::warn!(%peer, %error, event = ?event, "远程桌面输入注入失败");
        }
    }

    config.whiteboard_hub.unregister(client_id);
    cursor_task.abort();
    watch_task.abort();
    drop(sink);
    let _ = writer_task.await;
    Ok(())
}

/// Watch the host clipboard and tell the controller when files or folders were
async fn clipboard_watch(root: std::path::PathBuf, sink: Arc<ControlSink>) {
    let interval = if crate::clipboard::sequence_number().is_some() {
        Duration::from_millis(300)
    } else {
        Duration::from_secs(1)
    };
    let mut ticker = tokio::time::interval(interval);
    let mut last_seq: Option<u32> = None;
    let mut last_files: Vec<std::path::PathBuf> = Vec::new();
    loop {
        ticker.tick().await;
        let seq = crate::clipboard::sequence_number();
        if seq.is_some() && seq == last_seq {
            continue;
        }
        let files = match tokio::task::spawn_blocking(crate::clipboard::get_files).await {
            Ok(Ok(files)) => files,
            _ => continue,
        };
        if files == last_files {
            last_seq = seq;
            continue;
        }
        // Our own paste or staging writes into the share; that is not a copy
        if files.is_empty() || files.iter().all(|path| is_under(path, &root)) {
            last_files = files;
            last_seq = seq;
            continue;
        }
        let to_summarize = files.clone();
        let Ok((count, total_bytes, names)) =
            tokio::task::spawn_blocking(move || summarize(&to_summarize)).await
        else {
            continue;
        };
        // 只有真正入队才推进 last_seq/last_files：队列满时下个 tick 重试，
        if sink.enqueue(Arc::new(ControlServerEvent::ClipboardFilesChanged {
            count,
            total_bytes,
            names,
        })) {
            last_files = files;
            last_seq = seq;
        } else if sink.is_closed() {
            break;
        }
    }
}

/// Count, total size and the first names of a clipboard file list. The walk is
fn summarize(files: &[std::path::PathBuf]) -> (u32, u64, Vec<String>) {
    let mut total = 0u64;
    let mut budget = 50_000u32;
    let mut names = Vec::new();
    for path in files {
        names.push(
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned()),
        );
        sum_size(path, &mut total, &mut budget, 0);
    }
    names.truncate(16);
    (files.len() as u32, total, names)
}

fn sum_size(path: &std::path::Path, total: &mut u64, budget: &mut u32, depth: u32) {
    if *budget == 0 || depth > 48 {
        return;
    }
    *budget -= 1;
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    if metadata.is_file() {
        *total += metadata.len();
    } else if metadata.is_dir() {
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                sum_size(&entry.path(), total, budget, depth + 1);
            }
        }
    }
}

/// Whether `path` resolves inside the shared directory (`root` is canonical).
fn is_under(path: &std::path::Path, root: &std::path::Path) -> bool {
    std::fs::canonicalize(path)
        .map(|canonical| canonical.starts_with(root))
        .unwrap_or(false)
}

async fn video_loop(mut stream: TcpStream, config: Arc<HostConfig>) -> Result<()> {
    let (width, height) = match primary_display_size() {
        Ok(size) => size,
        Err(error) => {
            let _ = write_json(
                &mut stream,
                &HelloAck::error(format!("屏幕捕获不可用: {error}")),
            )
            .await;
            return Err(error.into());
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    let (codec, mut frames) = spawn_capture(config.capture.clone(), Arc::clone(&stop));
    let (whiteboard, whiteboard_visible) = config.capture.whiteboard_snapshot();
    write_json(
        &mut stream,
        &HelloAck {
            ok: true,
            message: "video ready".into(),
            width,
            height,
            codec,
            fps: config.capture.profile().fps,
            codecs: config.capture.available_codecs(),
            displays: crate::capture::displays(),
            windows: crate::capture::windows(),
            cameras: crate::capture::cameras(&config.capture.ffmpeg_path),
            whiteboard,
            whiteboard_visible,
            source: config.capture.source(),
            audio: config.capture.audio_enabled,
            audio_sample_rate: 0,
            audio_channels: 0,
            quality: config.capture.profile().quality,
            max_width: config.capture.profile().max_width,
        },
    )
    .await?;

    tracing::info!(width, height, ?codec, "远程桌面视频通道已就绪");
    loop {
        tokio::select! {
            packet = frames.recv() => {
                let Some(packet) = packet else { break };
                config
                    .traffic
                    .down_bytes
                    .fetch_add(packet.len() as u64, Ordering::Relaxed);
                if stream.write_all(&packet).await.is_err() {
                    tracing::warn!("远程桌面视频通道写入失败，结束捕获");
                    break;
                }
            }
            // Video is one-way, so the host otherwise only notices a closed
            readable = stream.readable() => {
                if readable.is_err() {
                    break;
                }
                let mut probe = [0u8; 8];
                match stream.try_read(&mut probe) {
                    Ok(0) => {
                        tracing::info!("远程桌面视频通道对端已关闭");
                        break;
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => {
                        tracing::debug!(%error, "远程桌面视频通道读取探测失败");
                        break;
                    }
                }
            }
        }
    }
    tracing::info!("远程桌面视频通道结束");
    stop.store(true, Ordering::Relaxed);
    Ok(())
}

async fn audio_loop(mut stream: TcpStream, config: Arc<HostConfig>) -> Result<()> {
    if !config.capture.audio_enabled {
        let _ = write_json(&mut stream, &HelloAck::error("本端未启用远程桌面音频")).await;
        anyhow::bail!("本端未启用远程桌面音频");
    }
    let capture = match AudioCapture::start(&config.capture.audio_device) {
        Ok(capture) => capture,
        Err(error) => {
            let _ = write_json(
                &mut stream,
                &HelloAck::error(format!("音频采集不可用: {error:#}")),
            )
            .await;
            return Err(error);
        }
    };
    write_json(
        &mut stream,
        &HelloAck {
            ok: true,
            message: "audio ready".into(),
            width: 0,
            height: 0,
            codec: crate::protocol::CodecId::Jpeg,
            fps: 0,
            codecs: Vec::new(),
            displays: Vec::new(),
            windows: Vec::new(),
            cameras: Vec::new(),
            whiteboard: Vec::new(),
            whiteboard_visible: false,
            source: config.capture.source(),
            audio: true,
            audio_sample_rate: capture.sample_rate,
            audio_channels: capture.channels,
            quality: config.capture.profile().quality,
            max_width: config.capture.profile().max_width,
        },
    )
    .await?;

    let sample_rate = capture.sample_rate;
    let channels = capture.channels;
    let mut sequence = 0u32;
    let mut packets = capture.packets;
    while let Some(pcm) = packets.recv().await {
        let mut payload = Vec::with_capacity(pcm.len() * 2);
        for sample in pcm {
            payload.extend_from_slice(&sample.to_le_bytes());
        }
        let header = AudioHeader {
            sample_rate,
            channels,
            sequence,
            payload_len: payload.len() as u32,
        };
        sequence = sequence.wrapping_add(1);
        config.traffic.down_bytes.fetch_add(
            (payload.len() + crate::protocol::AUDIO_HEADER_LEN) as u64,
            Ordering::Relaxed,
        );
        if write_audio(&mut stream, &header, &payload).await.is_err() {
            break;
        }
    }
    tracing::debug!("远程桌面音频通道结束");
    Ok(())
}

async fn file_loop(
    mut stream: TcpStream,
    shared: Arc<SharedDir>,
    config: Arc<HostConfig>,
) -> Result<()> {
    write_json(
        &mut stream,
        &HelloAck {
            ok: true,
            message: "file ready".into(),
            width: 0,
            height: 0,
            codec: crate::protocol::CodecId::Jpeg,
            fps: 0,
            codecs: config.capture.available_codecs(),
            displays: Vec::new(),
            windows: Vec::new(),
            cameras: Vec::new(),
            whiteboard: Vec::new(),
            whiteboard_visible: false,
            source: config.capture.source(),
            audio: config.capture.audio_enabled,
            audio_sample_rate: 0,
            audio_channels: 0,
            quality: config.capture.profile().quality,
            max_width: config.capture.profile().max_width,
        },
    )
    .await?;

    loop {
        let request: FileRequest = match read_json(&mut stream).await {
            Ok(request) => request,
            Err(_) => break,
        };
        if let Ok(bytes) = serde_json::to_vec(&request) {
            config
                .traffic
                .up_bytes
                .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        }
        let shared = Arc::clone(&shared);
        let response = tokio::task::spawn_blocking(move || handle_file_request(&shared, request))
            .await
            .unwrap_or_else(|error| FileResponse::Error {
                message: format!("文件任务失败: {error}"),
            });
        if let Ok(bytes) = serde_json::to_vec(&response) {
            config
                .traffic
                .down_bytes
                .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        }
        write_json(&mut stream, &response).await?;
    }
    Ok(())
}

fn handle_file_request(shared: &SharedDir, request: FileRequest) -> FileResponse {
    let result = match request {
        FileRequest::List { path } => shared.list(&path),
        FileRequest::Stat { path } => shared.stat(&path),
        FileRequest::Mkdir { path } => shared.mkdir(&path),
        FileRequest::Remove { path, recursive } => shared.remove(&path, recursive),
        FileRequest::Rename { from, to } => shared.rename(&from, &to),
        FileRequest::Read { path, offset, len } => shared.read_chunk(&path, offset, len),
        FileRequest::Write {
            path,
            offset,
            data,
            truncate,
        } => shared.write_chunk(&path, offset, &data, truncate),
    };
    result.unwrap_or_else(|error| FileResponse::Error {
        message: format!("{error:#}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_demand_tracks_active_and_idle() {
        let demand = WorkerDemand::default();
        assert!(!demand.is_active());
        demand.note_started();
        assert!(demand.is_active());
        demand.note_started();
        assert_eq!(demand.active.load(Ordering::Acquire), 2);
        demand.note_finished();
        demand.note_finished();
        assert!(!demand.is_active());
        assert!(demand.idle_for().is_some());
    }

    // ---------- 控制通道有界化 ----------

    fn test_sink() -> (Arc<ControlSink>, mpsc::Receiver<Arc<ControlServerEvent>>) {
        let (tx, rx) = mpsc::channel(CONTROL_QUEUE_CAPACITY);
        (
            Arc::new(ControlSink::new(tx, Arc::new(HostTraffic::default()))),
            rx,
        )
    }

    fn error_event(id: usize) -> Arc<ControlServerEvent> {
        Arc::new(ControlServerEvent::Error {
            message: format!("event-{id}"),
        })
    }

    fn stroke_event(points: usize) -> ControlServerEvent {
        ControlServerEvent::WhiteboardStroke {
            stroke: WhiteboardStroke {
                color: 0xff0000,
                width: 0.01,
                points: vec![crate::protocol::WhiteboardPoint { x: 0.0, y: 0.0 }; points],
            },
        }
    }

    #[test]
    fn control_priority_is_lossy_only_for_replaceable_events() {
        assert_eq!(
            control_priority(&ControlServerEvent::Pong { timestamp: 1 }),
            ControlPriority::Lossy
        );
        assert_eq!(control_priority(&stroke_event(1)), ControlPriority::Lossy);
        assert_eq!(
            control_priority(&ControlServerEvent::WhiteboardClear),
            ControlPriority::Critical
        );
        assert_eq!(
            control_priority(&ControlServerEvent::ClipboardText { text: "x".into() }),
            ControlPriority::Critical
        );
    }

    /// 队列满时关键事件被拒并计数；不同事件互不覆盖。
    #[test]
    fn control_queue_is_bounded_and_counts_drops() {
        let (sink, rx) = test_sink();
        for index in 0..CONTROL_QUEUE_CAPACITY {
            assert!(sink.enqueue(error_event(index)), "第 {index} 条应入队");
        }
        assert_eq!(rx.len(), CONTROL_QUEUE_CAPACITY);
        assert!(!sink.enqueue(error_event(999)), "第 N+1 条必须被拒");
        assert_eq!(rx.len(), CONTROL_QUEUE_CAPACITY, "队列不能继续增长");
        assert_eq!(sink.stats.dropped_critical.load(Ordering::Relaxed), 1);
        assert_eq!(
            sink.global.control_dropped.load(Ordering::Relaxed),
            1,
            "全局丢弃计数必须同步"
        );
    }

    /// 可丢事件给关键事件预留槽位：剩余 <= 8 时丢光标/笔迹，但关键事件仍可入队。
    #[test]
    fn lossy_events_leave_reserved_slots_for_critical_ones() {
        let (sink, rx) = test_sink();
        let fill = CONTROL_QUEUE_CAPACITY - CONTROL_RESERVED_SLOTS;
        for index in 0..fill {
            assert!(sink.enqueue(error_event(index)));
        }
        // 剩余槽位 == 预留数：可丢事件必须让路。
        assert!(!sink.enqueue(Arc::new(ControlServerEvent::Pong { timestamp: 1 })));
        assert_eq!(rx.len(), fill, "可丢事件不应占用预留槽");
        // 关键事件仍能占用预留槽。
        assert!(sink.enqueue(error_event(1000)));
        assert_eq!(rx.len(), fill + 1);
    }

    /// 字节预算：单条超 4MiB 的笔迹直接丢，不能靠"条数没满"挤进队列。
    #[test]
    fn oversized_events_are_rejected_by_byte_budget() {
        let (sink, _rx) = test_sink();
        // 20 万个点 × 40B ≈ 8MB > 4MiB。
        assert!(
            !sink.enqueue(Arc::new(stroke_event(200_000))),
            "超过字节预算的事件必须被拒"
        );
        assert_eq!(sink.stats.dropped_lossy.load(Ordering::Relaxed), 1);
    }

    /// 回归：僵尸 Worker（端口仍被占用但不再响应）必须被判为不健康。
    ///
    /// 现象：被控端回收 Worker 后，服务端 _rdp 仍缓存旧地址；控制端 TCP
    /// 能连上，却在 RDP 握手第一帧读到 EOF（读取 RDP 消息长度失败:
    /// unexpected end of file）。只判断 connect 成功会误判为健康。
    #[tokio::test]
    async fn probe_rejects_zombie_worker() {
        // 只 accept 不回复：这正是被回收但端口未释放的僵尸 Worker。
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let address = listener.local_addr().expect("addr");
        let hold = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        assert!(
            !WorkerDemand::probe(address).await,
            "只 accept 不回复的僵尸 Worker 必须判为不健康"
        );
        hold.abort();
    }

    /// 端口关闭 / 无人监听时探活必须快速失败，不能挂住连接处理。
    #[tokio::test]
    async fn probe_rejects_closed_port() {
        let dead = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let address = dead.local_addr().expect("addr");
        drop(dead);
        let started = std::time::Instant::now();
        assert!(!WorkerDemand::probe(address).await, "端口关闭必须判为不健康");
        assert!(started.elapsed() < Duration::from_secs(3), "探活不能长时间阻塞");
    }

    /// 正常 Worker（会回 HelloAck）必须探活通过。
    #[tokio::test]
    async fn probe_accepts_responding_worker() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let address = listener.local_addr().expect("addr");
        let hold = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                // 读走 Hello，回一个 HelloAck（模拟真实 Worker）。
                let _ = crate::protocol::read_json::<_, crate::protocol::Hello>(&mut stream).await;
                let ack = crate::protocol::HelloAck::error("访问密码错误");
                let _ = crate::protocol::write_json(&mut stream, &ack).await;
            }
        });
        assert!(
            WorkerDemand::probe(address).await,
            "会回 HelloAck 的 Worker 必须探活通过"
        );
        hold.abort();
    }
    /// 存储与广播用同一份归一化结果（点数截断 + 线宽 clamp）。
    #[test]
    fn stroke_normalization_matches_storage_limits() {
        let mut stroke = match stroke_event(5000) {
            ControlServerEvent::WhiteboardStroke { stroke } => stroke,
            _ => unreachable!(),
        };
        stroke.width = 10.0;
        crate::whiteboard::normalize_stroke(&mut stroke);
        assert_eq!(stroke.points.len(), 4096, "必须截断到协议上限");
        assert!(
            (0.0005..=0.05).contains(&stroke.width),
            "线宽必须 clamp 到合法范围: {}",
            stroke.width
        );
    }
}
