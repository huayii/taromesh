//! IPC 服务端：接受连接、读命令、调用处理器、回应答、广播事件。

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::{mpsc, Mutex};
use tokio_util::codec::Framed;

use futures_util::{SinkExt, StreamExt};

use crate::codec::IpcCodec;
use crate::protocol::{
    IpcCommand, IpcEvent, IpcMessage, IpcRequest, IpcResponse, IPC_PROTOCOL_VERSION,
};
use crate::transport::{IpcEndpoint, IpcListener, IpcStream};

pub type IpcResult = Result<serde_json::Value, String>;

/// 处理器的异步返回值。
pub type HandlerFuture = Pin<Box<dyn Future<Output = IpcResult> + Send>>;

/// 命令处理器：把一条请求变成一条应答。
pub trait IpcHandler: Send + Sync + 'static {
    /// 处理请求。
    fn handle(&self, request: IpcRequest) -> HandlerFuture;
}

/// IPC 服务端（句柄）。
pub struct IpcServer {
    handler: Arc<dyn IpcHandler>,
    /// 已连接的客户端（每项是一个发送端，用于广播事件）。
    clients: Arc<Mutex<Vec<mpsc::UnboundedSender<IpcMessage>>>>,
}

impl IpcServer {
    /// 在给定端点上监听，并启动接受连接的后台任务。
    pub async fn bind(endpoint: &IpcEndpoint, handler: Arc<dyn IpcHandler>) -> io::Result<Self> {
        let listener = IpcListener::bind(endpoint).await?;
        let clients: Arc<Mutex<Vec<mpsc::UnboundedSender<IpcMessage>>>> =
            Arc::new(Mutex::new(Vec::new()));
        let accept_clients = Arc::clone(&clients);
        let accept_handler = Arc::clone(&handler);
        tokio::spawn(async move {
            accept_loop(listener, accept_handler, accept_clients).await;
        });
        Ok(Self { handler, clients })
    }

    /// 已连接客户端数（测试与状态展示用）。
    pub async fn client_count(&self) -> usize {
        self.clients.lock().await.len()
    }

    /// 广播事件给所有已连接的客户端。
    pub async fn broadcast(&self, event: IpcEvent) {
        let message = IpcMessage::Event(event);
        let mut clients = self.clients.lock().await;
        clients.retain(|sender| sender.send(message.clone()).is_ok());
    }

    /// 处理器（测试里用来直接调用业务逻辑）。
    pub fn handler(&self) -> &Arc<dyn IpcHandler> {
        &self.handler
    }
}

/// 接受连接的后台循环。
async fn accept_loop(
    mut listener: IpcListener,
    handler: Arc<dyn IpcHandler>,
    clients: Arc<Mutex<Vec<mpsc::UnboundedSender<IpcMessage>>>>,
) {
    loop {
        let stream = match listener.accept().await {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!(%error, "IPC 接受连接失败，稍后重试");
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                continue;
            }
        };
        let handler = Arc::clone(&handler);
        let clients = Arc::clone(&clients);
        tokio::spawn(async move {
            if let Err(error) = serve_connection(stream, handler, clients).await {
                tracing::debug!(%error, "IPC 连接结束");
            }
        });
    }
}

/// 处理一条连接：读命令 → **并发**调处理器 → 回应答，同时接收广播事件。
async fn serve_connection(
    stream: IpcStream,
    handler: Arc<dyn IpcHandler>,
    clients: Arc<Mutex<Vec<mpsc::UnboundedSender<IpcMessage>>>>,
) -> io::Result<()> {
    const MAX_INFLIGHT: usize = 64;
    let mut framed = Framed::new(stream, IpcCodec::new());
    // 本连接的广播邮箱：服务端把事件塞进来，本任务择机写回 socket。
    let (broadcast_tx, mut broadcast_rx) = mpsc::unbounded_channel::<IpcMessage>();
    clients.lock().await.push(broadcast_tx);
    // 并发处理后的应答统一从这个通道回到唯一的写端（避免多任务同时写帧）。
    let (response_tx, mut response_rx) = mpsc::unbounded_channel::<IpcMessage>();
    let inflight = Arc::new(tokio::sync::Semaphore::new(MAX_INFLIGHT));
    tracing::info!("IPC 客户端已连接");

    loop {
        tokio::select! {
            frame = framed.next() => {
                let Some(frame) = frame else {
                    // 客户端关闭了连接。
                    break;
                };
                let message = frame?;
                match message {
                    IpcMessage::Request(request) => {
                        let handler = Arc::clone(&handler);
                        let response_tx = response_tx.clone();
                        let inflight = Arc::clone(&inflight);
                        tokio::spawn(async move {
                            // 限流：极端情况下（GUI 批量测速）也不能无限堆积。
                            let Ok(_permit) = inflight.acquire_owned().await else {
                                return;
                            };
                            let response = dispatch(&handler, request).await;
                            let _ = response_tx.send(IpcMessage::Response(response));
                        });
                    }
                    IpcMessage::Response(_) | IpcMessage::Event(_) => {
                        // 客户端只发请求；收到其它种类的帧直接忽略（不
                    }
                }
            }
            Some(message) = response_rx.recv() => {
                framed.send(message).await?;
            }
            event = broadcast_rx.recv() => {
                let Some(event) = event else {
                    break;
                };
                framed.send(event).await?;
            }
        }
    }
    Ok(())
}

/// 分发一条请求：握手在服务端统一处理，其余交给业务处理器。
async fn dispatch(handler: &Arc<dyn IpcHandler>, request: IpcRequest) -> IpcResponse {
    if let IpcCommand::Hello { version } = request.command {
        if version != IPC_PROTOCOL_VERSION {
            return IpcResponse::err(
                request.id,
                format!(
                    "IPC 协议版本不一致（守护进程 {IPC_PROTOCOL_VERSION}，客户端 {version}），请同步升级"
                ),
            );
        }
        return IpcResponse::ok(request.id, serde_json::json!({ "version": version }));
    }
    match handler.handle(request.clone()).await {
        Ok(payload) => IpcResponse::ok(request.id, payload),
        Err(message) => IpcResponse::err(request.id, message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
                    other => Err(format!("不支持的命令: {other:?}")),
                }
            })
        }
    }

    /// 端到端：监听 → 连接 → 发命令 → 收应答 → 收广播事件。
    #[tokio::test]
    async fn server_answers_requests_and_broadcasts_events() -> io::Result<()> {
        // 用平台原生的本地传输（Windows 命名管道 / Unix 域套接字），
        let endpoint = crate::transport::native_test_endpoint();
        let calls = Arc::new(AtomicUsize::new(0));
        let server = IpcServer::bind(
            &endpoint,
            Arc::new(EchoHandler {
                calls: Arc::clone(&calls),
            }),
        )
        .await?;

        let mut framed = Framed::new(crate::transport::connect(&endpoint).await?, IpcCodec::new());
        // 握手
        framed
            .send(IpcMessage::request(
                1,
                IpcCommand::Hello {
                    version: IPC_PROTOCOL_VERSION,
                },
            ))
            .await?;
        match framed.next().await.expect("应有回执")? {
            IpcMessage::Response(response) => assert!(response.ok),
            other => panic!("期望应答，得到 {other:?}"),
        }
        // 普通命令
        framed
            .send(IpcMessage::request(2, IpcCommand::Status))
            .await?;
        match framed.next().await.expect("应有回执")? {
            IpcMessage::Response(response) => {
                assert!(response.ok);
                assert_eq!(response.payload.unwrap()["peer_id"], "peer_a");
            }
            other => panic!("期望应答，得到 {other:?}"),
        }
        // 广播事件
        server
            .broadcast(IpcEvent::Speed {
                bytes_up_per_sec: 1,
                bytes_down_per_sec: 2,
            })
            .await;
        match framed.next().await.expect("应有事件")? {
            IpcMessage::Event(IpcEvent::Speed {
                bytes_up_per_sec,
                bytes_down_per_sec,
            }) => {
                assert_eq!(bytes_up_per_sec, 1);
                assert_eq!(bytes_down_per_sec, 2);
            }
            other => panic!("期望事件，得到 {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "只有业务命令才进处理器");
        Ok(())
    }

    /// 协议版本不一致必须被拒绝（半兼容的交互比直接报错更难排查）。
    #[tokio::test]
    async fn mismatched_protocol_version_is_rejected() -> io::Result<()> {
        // 回环兜底路径：端口用进程号派生，避免与其它测试/实例撞端口。
        let endpoint = crate::transport::test_endpoint(crate::transport::TransportKind::Tcp);
        let server = IpcServer::bind(
            &endpoint,
            Arc::new(EchoHandler {
                calls: Arc::new(AtomicUsize::new(0)),
            }),
        )
        .await;
        // 端口可能被占用：占用时跳过该用例（其余用例已覆盖主路径）。
        let Ok(_server) = server else {
            return Ok(());
        };
        let mut framed = Framed::new(crate::transport::connect(&endpoint).await?, IpcCodec::new());
        framed
            .send(IpcMessage::request(
                1,
                IpcCommand::Hello {
                    version: IPC_PROTOCOL_VERSION + 1,
                },
            ))
            .await?;
        match framed.next().await.expect("应有回执")? {
            IpcMessage::Response(response) => {
                assert!(!response.ok, "版本不一致必须拒绝");
                assert!(response.error.unwrap().contains("协议版本不一致"));
            }
            other => panic!("期望应答，得到 {other:?}"),
        }
        Ok(())
    }

    /// 慢命令不能堵住同一连接上的快命令。
    struct SlowFastHandler;

    impl IpcHandler for SlowFastHandler {
        fn handle(&self, request: IpcRequest) -> HandlerFuture {
            Box::pin(async move {
                match request.command {
                    IpcCommand::Status => {
                        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                        Ok(serde_json::json!({ "slow": true }))
                    }
                    IpcCommand::SetSpeedFeedback { enabled } => {
                        Ok(serde_json::json!({ "enabled": enabled }))
                    }
                    other => Err(format!("不支持的命令: {other:?}")),
                }
            })
        }
    }

    #[tokio::test]
    async fn slow_command_does_not_block_fast_commands_on_one_connection() -> io::Result<()> {
        let endpoint = crate::transport::native_test_endpoint();
        let server = IpcServer::bind(&endpoint, Arc::new(SlowFastHandler)).await?;
        let mut framed = Framed::new(crate::transport::connect(&endpoint).await?, IpcCodec::new());
        framed
            .send(IpcMessage::request(
                1,
                IpcCommand::Hello {
                    version: IPC_PROTOCOL_VERSION,
                },
            ))
            .await?;
        match framed.next().await.expect("应有回执")? {
            IpcMessage::Response(response) => assert!(response.ok),
            other => panic!("期望应答，得到 {other:?}"),
        }

        let started = tokio::time::Instant::now();
        // 先发慢命令，再发快命令（同一连接、背靠背）。
        framed
            .send(IpcMessage::request(2, IpcCommand::Status))
            .await?;
        framed
            .send(IpcMessage::request(
                3,
                IpcCommand::SetSpeedFeedback { enabled: true },
            ))
            .await?;

        let mut ids = Vec::new();
        let mut first_response = None;
        while ids.len() < 2 {
            match framed.next().await.expect("应有应答")? {
                IpcMessage::Response(response) => {
                    if ids.is_empty() {
                        // 只断言**第一个**应答足够快：慢命令总耗时要 600ms。
                        first_response = Some(started.elapsed());
                    }
                    ids.push(response.id);
                }
                other => panic!("期望应答，得到 {other:?}"),
            }
        }
        assert_eq!(ids, vec![3, 2], "快命令必须先回（慢命令不能堵住连接）");
        let first_response = first_response.expect("应有第一个应答");
        assert!(
            first_response < std::time::Duration::from_millis(550),
            "快命令被慢命令拖住了: {first_response:?}"
        );
        drop(server);
        Ok(())
    }
}
