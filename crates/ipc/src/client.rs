//! IPC 客户端：自动重连 + 请求/应答配对 + 事件回调。

use portable_atomic::AtomicU64;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{oneshot, Mutex, Notify};
use tokio_util::codec::Framed;

use futures_util::{SinkExt, StreamExt};

use crate::codec::IpcCodec;
use crate::protocol::{IpcCommand, IpcEvent, IpcMessage, IpcResponse, IPC_PROTOCOL_VERSION};
use crate::transport::{connect, default_endpoints, IpcEndpoint, IpcStream};

/// 断线重连的退避参数：首次 200ms，之后翻倍，封顶 5s。
const RECONNECT_MIN: Duration = Duration::from_millis(200);
const RECONNECT_MAX: Duration = Duration::from_secs(5);

/// 单次请求等待应答的上限。
const CALL_TIMEOUT: Duration = Duration::from_secs(15);

/// `rdp_connect` includes the full AccessService/QUIC handshake, which may
const RDP_CALL_TIMEOUT: Duration = Duration::from_secs(45);
/// 端口自检要等控制面从外部回探，给足 30 秒（守护进程内部 12 秒超时）。
const PORT_CHECK_CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// 握手（Hello/版本回执）的上限。
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

struct Inner {
    /// 候选端点（按优先级尝试）。
    endpoints: Vec<IpcEndpoint>,
    /// 请求序号。
    next_id: AtomicU64,
    /// 是否已连上守护进程（UI 用它显示连接状态）。
    connected: std::sync::atomic::AtomicBool,
    /// 在途请求：`id` → 应答通道。
    pending: Mutex<HashMap<u64, oneshot::Sender<IpcResponse>>>,
    /// 待发送的命令队列（连接未就绪时先排队，连上后补发）。
    outbound: Mutex<VecDeque<(u64, IpcCommand)>>,
    /// 队列有货时唤醒发送方。
    outbound_notify: Notify,
}

/// IPC 客户端。
#[derive(Clone)]
pub struct IpcClient {
    inner: Arc<Inner>,
}

impl IpcClient {
    /// 用默认端点构造客户端。
    pub fn new() -> Self {
        Self::with_endpoints(default_endpoints())
    }

    /// 用指定端点构造客户端。
    pub fn with_endpoints(endpoints: Vec<IpcEndpoint>) -> Self {
        Self {
            inner: Arc::new(Inner {
                endpoints,
                next_id: AtomicU64::new(1),
                connected: std::sync::atomic::AtomicBool::new(false),
                pending: Mutex::new(HashMap::new()),
                outbound: Mutex::new(VecDeque::new()),
                outbound_notify: Notify::new(),
            }),
        }
    }

    /// 启动后台会话任务（自动重连）。
    pub fn spawn(
        &self,
        on_event: impl Fn(IpcEvent) + Send + Sync + 'static,
    ) -> tokio::task::JoinHandle<()> {
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            let mut delay = RECONNECT_MIN;
            loop {
                match connect_any(&inner.endpoints).await {
                    Ok(stream) => {
                        delay = RECONNECT_MIN;
                        if let Err(error) = run_session(stream, &inner, &on_event).await {
                            tracing::debug!(%error, "IPC 会话结束，准备重连");
                        }
                        // 会话结束 = 连接已断：把"已连接"标记清掉（UI 立刻
                        inner.connected.store(false, Ordering::SeqCst);
                        inner.pending.lock().await.clear();
                    }
                    Err(error) => {
                        tracing::debug!(%error, "IPC 连接失败，稍后重试");
                    }
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(RECONNECT_MAX);
            }
        })
    }

    /// 发一条命令并等待应答。
    pub async fn call(&self, command: IpcCommand) -> Result<serde_json::Value, String> {
        let timeout = match &command {
            IpcCommand::RdpConnect { .. } => RDP_CALL_TIMEOUT,
            IpcCommand::CheckServerPorts => PORT_CHECK_CALL_TIMEOUT,
            _ => CALL_TIMEOUT,
        };
        self.call_with_timeout(command, timeout).await
    }

    /// 发一条命令并等待应答（自定义超时）。
    pub async fn call_with_timeout(
        &self,
        command: IpcCommand,
        timeout: Duration,
    ) -> Result<serde_json::Value, String> {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.inner.pending.lock().await.insert(id, tx);
        self.inner.outbound.lock().await.push_back((id, command));
        self.inner.outbound_notify.notify_one();

        let response = tokio::time::timeout(timeout, rx)
            .await
            .map_err(|_| "等待 IPC 应答超时".to_owned())?
            .map_err(|_| "IPC 连接已断开".to_owned())?;
        if response.ok {
            Ok(response.payload.unwrap_or(serde_json::Value::Null))
        } else {
            Err(response
                .error
                .unwrap_or_else(|| "IPC 处理失败（无原因）".to_owned()))
        }
    }

    /// 同步读取连接状态。
    pub fn is_connected_now(&self) -> bool {
        self.inner.connected.load(Ordering::SeqCst)
    }

    /// 是否已连接（供 UI 显示连接状态）。
    pub async fn is_connected(&self) -> bool {
        // 只看**连接状态**，不看"有没有在途请求"：请求挂着恰恰说明连不上
        self.inner.connected.load(Ordering::SeqCst)
    }

    /// 本客户端尝试的端点（诊断用：两端算出的路径不一致时能一眼看出）。
    pub fn endpoints(&self) -> &[crate::transport::IpcEndpoint] {
        &self.inner.endpoints
    }
}

impl Default for IpcClient {
    fn default() -> Self {
        Self::new()
    }
}

/// 单次请求：连接指定端点 → 握手 → 发一条命令 → 等应答。
pub async fn call_once(
    endpoint: &IpcEndpoint,
    command: IpcCommand,
    timeout: Duration,
) -> Result<serde_json::Value, String> {
    let stream = tokio::time::timeout(timeout, connect(endpoint))
        .await
        .map_err(|_| format!("连接 {} 超时", endpoint.describe()))?
        .map_err(|error| format!("连接 {} 失败: {error}", endpoint.describe()))?;
    let mut framed = Framed::new(stream, IpcCodec::new());
    tokio::time::timeout(timeout, handshake(&mut framed, 1))
        .await
        .map_err(|_| "IPC 握手超时".to_owned())?
        .map_err(|error| format!("IPC 握手失败: {error}"))?;
    let id = 2_u64;
    framed
        .send(IpcMessage::request(id, command))
        .await
        .map_err(|error| format!("发送命令失败: {error}"))?;
    loop {
        let message = tokio::time::timeout(timeout, framed.next())
            .await
            .map_err(|_| "等待 IPC 应答超时".to_owned())?
            .ok_or_else(|| "IPC 连接已关闭".to_owned())?
            .map_err(|error| format!("读取 IPC 应答失败: {error}"))?;
        match message {
            IpcMessage::Response(response) if response.id == id => {
                return if response.ok {
                    Ok(response.payload.unwrap_or(serde_json::Value::Null))
                } else {
                    Err(response
                        .error
                        .unwrap_or_else(|| "IPC 处理失败（无原因）".to_owned()))
                };
            }
            // 握手应答之外的帧（事件 / 其它应答）与本次单次调用无关。
            _ => continue,
        }
    }
}

/// 依次尝试候选端点，返回第一个连上的。
async fn connect_any(endpoints: &[IpcEndpoint]) -> io::Result<IpcStream> {
    let mut last_error = None;
    for endpoint in endpoints {
        match connect(endpoint).await {
            Ok(stream) => return Ok(stream),
            Err(error) => {
                tracing::trace!(endpoint = %endpoint.describe(), %error, "IPC 端点连接失败");
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| io::Error::other("没有可用的 IPC 端点")))
}

/// 握手：发 Hello 并等版本回执（带超时由调用方施加）。
async fn handshake(framed: &mut Framed<IpcStream, IpcCodec>, hello_id: u64) -> io::Result<()> {
    framed
        .send(IpcMessage::request(
            hello_id,
            IpcCommand::Hello {
                version: IPC_PROTOCOL_VERSION,
            },
        ))
        .await?;
    match framed.next().await {
        Some(Ok(IpcMessage::Response(response))) if response.ok => Ok(()),
        Some(Ok(IpcMessage::Response(response))) => {
            let message = response.error.unwrap_or_else(|| "握手被拒绝".to_owned());
            Err(io::Error::new(io::ErrorKind::InvalidData, message))
        }
        Some(Ok(_)) => Ok(()),
        Some(Err(error)) => Err(error),
        None => Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "握手期间连接被关闭",
        )),
    }
}

/// 一个已连接会话：握手 → 收发循环。
async fn run_session(
    stream: IpcStream,
    inner: &Arc<Inner>,
    on_event: &(impl Fn(IpcEvent) + Send + Sync + 'static),
) -> io::Result<()> {
    let mut framed = Framed::new(stream, IpcCodec::new());
    // 握手：协议版本不一致就别往下走了——命令语义可能已经变了。
    let hello_id = inner.next_id.fetch_add(1, Ordering::SeqCst);
    tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake(&mut framed, hello_id))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "IPC 握手超时（对端未响应，稍后重连）",
            )
        })??;
    inner.connected.store(true, Ordering::SeqCst);
    tracing::info!("IPC 已连接守护进程");

    loop {
        tokio::select! {
            frame = framed.next() => {
                let Some(frame) = frame else {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "连接已关闭"));
                };
                match frame? {
                    IpcMessage::Response(response) => {
                        let waiter = inner.pending.lock().await.remove(&response.id);
                        if let Some(waiter) = waiter {
                            let _ = waiter.send(response);
                        }
                    }
                    IpcMessage::Event(event) => on_event(event),
                    IpcMessage::Request(_) => {
                        // 客户端不发请求；收到就忽略。
                    }
                }
            }
            _ = inner.outbound_notify.notified() => {
                // 把排队的命令发出去（一次尽量多发，减少写次数）。
                let pending: Vec<(u64, IpcCommand)> = {
                    let mut queue = inner.outbound.lock().await;
                    queue.drain(..).collect()
                };
                for (id, command) in pending {
                    framed.send(IpcMessage::request(id, command)).await?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::IpcRequest;
    use crate::server::{HandlerFuture, IpcHandler, IpcServer};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;

    struct EchoHandler {
        calls: Arc<AtomicUsize>,
    }

    impl IpcHandler for EchoHandler {
        fn handle(&self, request: IpcRequest) -> HandlerFuture {
            let calls = Arc::clone(&self.calls);
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                match request.command {
                    IpcCommand::Status => Ok(serde_json::json!({ "peer_id": "peer_a" })),
                    IpcCommand::SetSpeedFeedback { enabled } => {
                        Ok(serde_json::json!({ "enabled": enabled }))
                    }
                    other => Err(format!("不支持的命令: {other:?}")),
                }
            })
        }
    }

    /// 端到端：客户端连上服务端 -> 发命令 -> 收应答 -> 收广播事件。
    #[tokio::test]
    async fn client_calls_the_server_and_receives_events() {
        let endpoint = crate::transport::test_endpoint(crate::transport::TransportKind::Tcp);
        let calls = Arc::new(AtomicUsize::new(0));
        let server = match IpcServer::bind(
            &endpoint,
            Arc::new(EchoHandler {
                calls: Arc::clone(&calls),
            }),
        )
        .await
        {
            Ok(server) => Arc::new(server),
            // 端口被占用：跳过（主路径已由服务端侧用例覆盖）。
            Err(_) => return,
        };

        let events: Arc<StdMutex<Vec<IpcEvent>>> = Arc::new(StdMutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        let client = IpcClient::with_endpoints(vec![endpoint.clone()]);
        client.spawn(move |event| {
            sink.lock().expect("事件锁").push(event);
        });

        // 命令往返（客户端会等连上再发）。
        let payload = client
            .call(IpcCommand::Status)
            .await
            .expect("状态命令应成功");
        assert_eq!(payload["peer_id"], "peer_a");

        // 广播事件。
        server
            .broadcast(IpcEvent::Speed {
                bytes_up_per_sec: 7,
                bytes_down_per_sec: 9,
            })
            .await;
        // 事件是异步的：轮询一小会儿。
        for _ in 0..50 {
            if !events.lock().expect("事件锁").is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let events = events.lock().expect("事件锁").clone();
        assert!(
            events.iter().any(|event| matches!(
                event,
                IpcEvent::Speed {
                    bytes_up_per_sec: 7,
                    bytes_down_per_sec: 9
                }
            )),
            "应收到速度事件: {events:?}"
        );
        assert!(calls.load(Ordering::SeqCst) >= 1);
    }

    /// 单次调用：握手 → 一条命令 → 应答；对端不存在时立即失败（供
    #[tokio::test]
    async fn call_once_round_trips_and_fails_fast() -> io::Result<()> {
        let endpoint = crate::transport::test_endpoint(crate::transport::TransportKind::Tcp);
        let calls = Arc::new(AtomicUsize::new(0));
        let server = match IpcServer::bind(
            &endpoint,
            Arc::new(EchoHandler {
                calls: Arc::clone(&calls),
            }),
        )
        .await
        {
            Ok(server) => server,
            Err(_) => return Ok(()),
        };
        let payload = call_once(&endpoint, IpcCommand::Status, Duration::from_secs(2))
            .await
            .expect("单次调用应成功");
        assert_eq!(payload["peer_id"], "peer_a");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let missing = crate::transport::IpcEndpoint::new(
            crate::transport::TransportKind::Tcp,
            "127.0.0.1:1".to_owned(),
        );
        let error = call_once(&missing, IpcCommand::Status, Duration::from_millis(300))
            .await
            .expect_err("没有服务端时应快速失败");
        assert!(!error.is_empty());
        drop(server);
        Ok(())
    }

    /// 永远挂着）。
    #[tokio::test]
    async fn call_times_out_when_no_server_is_listening() {
        let endpoint = crate::transport::IpcEndpoint::new(
            crate::transport::TransportKind::Tcp,
            "127.0.0.1:1".to_owned(),
        );
        let client = IpcClient::with_endpoints(vec![endpoint]);
        let error = client
            .call_with_timeout(IpcCommand::Status, Duration::from_millis(300))
            .await
            .expect_err("没有服务端时应失败");
        assert!(
            error.contains("超时") || error.contains("断开"),
            "错误原因应说明连接不通: {error}"
        );
        // 请求挂着 ≠ 已连接。
        assert!(
            !client.is_connected().await,
            "连不上时不能报“已连接”（否则 GUI 不会提示装服务）"
        );
    }
}
