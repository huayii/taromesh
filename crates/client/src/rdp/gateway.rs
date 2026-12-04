//! Local WebSocket media gateway for the GUI.

use portable_atomic::AtomicU64;
use std::{
    collections::HashMap,
    sync::{atomic::Ordering, Arc, Mutex as StdMutex},
};

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use rdp::{
    client::{FileClient, RdpClient, VideoEvent},
    protocol::{
        CameraInfo, CaptureSource, CodecId, ControlEvent, ControlServerEvent, DisplayInfo,
        FileRequest, FileResponse, HelloAck, WhiteboardStroke, WindowInfo,
    },
};
use serde::{Deserialize, Serialize};
use tokio::{
    net::TcpListener,
    sync::{Mutex as AsyncMutex, Notify, OnceCell},
};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        handshake::server::{ErrorResponse, Request, Response},
        http::StatusCode,
        Message,
    },
};
use tracing::{debug, warn};

use crate::service_manager::ServiceManager;

static GATEWAY: OnceCell<Arc<RdpGateway>> = OnceCell::const_new();

/// Start (or reuse) the loopback gateway.
pub async fn ensure_gateway() -> Result<Arc<RdpGateway>> {
    GATEWAY
        .get_or_try_init(|| async {
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .await
                .context("绑定远程桌面本地网关端口失败")?;
            let port = listener.local_addr()?.port();
            let gateway = Arc::new(RdpGateway {
                port,
                sessions: Arc::new(StdMutex::new(HashMap::new())),
            });
            let sessions = Arc::clone(&gateway.sessions);
            tokio::spawn(async move { accept_loop(listener, sessions).await });
            tracing::info!(port, "远程桌面本地 WebSocket 网关已启动");
            Ok(gateway)
        })
        .await
        .cloned()
}

pub struct RdpGateway {
    port: u16,
    sessions: Arc<StdMutex<HashMap<String, Session>>>,
}

struct Session {
    token: String,
    info: HelloAck,
    control_tx: tokio::sync::mpsc::Sender<ControlEvent>,
    control_rx: Option<tokio::sync::mpsc::Receiver<ControlServerEvent>>,
    file: Arc<AsyncMutex<FileClient>>,
    video_rx: Option<tokio::sync::mpsc::Receiver<VideoEvent>>,
    audio_rx: Option<tokio::sync::mpsc::Receiver<Vec<u8>>>,
    access_id: i64,
    access_addr: std::net::SocketAddr,
    password: String,
    service_id: String,
    ws_url: String,
    peer_id: String,
    up_bytes: Arc<AtomicU64>,
    down_bytes: Arc<AtomicU64>,
    connected_at: i64,
    service_manager: ServiceManager,
    refresh_wake: Arc<Notify>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GatewaySession {
    pub session_id: String,
    pub ws_url: String,
    pub service_id: String,
    pub peer_id: String,
    pub access_id: i64,
    pub width: u32,
    pub height: u32,
    pub codec: CodecId,
    pub fps: u32,
    pub codecs: Vec<CodecId>,
    pub displays: Vec<DisplayInfo>,
    pub windows: Vec<WindowInfo>,
    pub cameras: Vec<CameraInfo>,
    pub whiteboard: Vec<WhiteboardStroke>,
    pub whiteboard_visible: bool,
    pub source: CaptureSource,
    pub audio: bool,
    pub audio_sample_rate: u32,
    pub audio_channels: u16,
    /// Loopback access port. File transfers open their own connections here,
    pub file_addr: String,
    /// Service password the file connections authenticate with.
    pub file_password: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionView {
    pub session_id: String,
    pub service_id: String,
    pub peer_id: String,
    pub access_id: i64,
    pub width: u32,
    pub height: u32,
    pub codec: CodecId,
    pub ws_url: String,
    pub direction: String,
    pub remote_ip: String,
    pub transport: String,
    pub up_bytes: u64,
    pub down_bytes: u64,
    pub connected_at: i64,
    pub file_addr: String,
    pub file_password: String,
}

impl RdpGateway {
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Register an already-connected controller session and return the URL the
    pub fn add_session(
        &self,
        service_id: String,
        peer_id: String,
        access_id: i64,
        access_addr: std::net::SocketAddr,
        password: String,
        client: RdpClient,
        service_manager: ServiceManager,
        refresh_wake: Arc<Notify>,
    ) -> GatewaySession {
        let session_id = uuid::Uuid::new_v4().simple().to_string();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let info = client.info.clone();
        let ws_url = format!(
            "ws://127.0.0.1:{}/rdp/{}?token={}",
            self.port, session_id, token
        );
        let file_password = password.clone();
        let session = Session {
            token,
            info: info.clone(),
            control_tx: client.control_tx,
            control_rx: Some(client.control_rx),
            file: Arc::new(AsyncMutex::new(client.file)),
            video_rx: Some(client.video_rx),
            audio_rx: client.audio_rx,
            access_id,
            access_addr,
            password,
            service_id: service_id.clone(),
            ws_url: ws_url.clone(),
            peer_id: peer_id.clone(),
            up_bytes: Arc::new(AtomicU64::new(0)),
            down_bytes: Arc::new(AtomicU64::new(0)),
            connected_at: shared_control::models::now_secs(),
            service_manager,
            refresh_wake,
        };
        self.sessions
            .lock()
            .expect("rdp sessions lock")
            .insert(session_id.clone(), session);
        GatewaySession {
            session_id,
            ws_url: ws_url.clone(),
            service_id,
            peer_id,
            access_id,
            width: info.width,
            height: info.height,
            codec: info.codec,
            fps: info.fps,
            codecs: info.codecs,
            displays: info.displays,
            windows: info.windows,
            cameras: info.cameras,
            whiteboard: info.whiteboard,
            whiteboard_visible: info.whiteboard_visible,
            source: info.source,
            audio: info.audio,
            audio_sample_rate: info.audio_sample_rate,
            audio_channels: info.audio_channels,
            file_addr: access_addr.to_string(),
            file_password,
        }
    }

    pub fn sessions(&self) -> Vec<SessionView> {
        self.sessions
            .lock()
            .expect("rdp sessions lock")
            .iter()
            .map(|(id, session)| {
                let link = crate::rdp::links::get(&session.peer_id).unwrap_or_default();
                SessionView {
                    session_id: id.clone(),
                    service_id: session.service_id.clone(),
                    peer_id: session.peer_id.clone(),
                    access_id: session.access_id,
                    width: session.info.width,
                    height: session.info.height,
                    codec: session.info.codec,
                    ws_url: session.ws_url.clone(),
                    direction: "active".to_owned(),
                    remote_ip: link.remote_ip,
                    transport: link.transport,
                    up_bytes: session.up_bytes.load(Ordering::Relaxed),
                    down_bytes: session.down_bytes.load(Ordering::Relaxed),
                    connected_at: session.connected_at,
                    file_addr: session.access_addr.to_string(),
                    file_password: session.password.clone(),
                }
            })
            .collect()
    }

    /// Close a session and remove its temporary access-service record.
    pub async fn disconnect(&self, session_id: &str) -> Option<(i64, String, String)> {
        let removed = self
            .sessions
            .lock()
            .expect("rdp sessions lock")
            .remove(session_id);
        let Some(session) = removed else {
            return None;
        };
        let access_id = session.access_id;
        let peer_id = session.peer_id.clone();
        let service_id = session.service_id.clone();
        if let Err(error) = session
            .service_manager
            .delete_access_service(access_id)
            .await
        {
            warn!(%error, access_id, "删除远程桌面访问服务失败");
        }
        session.refresh_wake.notify_one();
        Some((access_id, peer_id, service_id))
    }
}

async fn accept_loop(listener: TcpListener, sessions: Arc<StdMutex<HashMap<String, Session>>>) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(value) => value,
            Err(error) => {
                warn!(%error, "远程桌面网关 accept 失败");
                continue;
            }
        };
        let sessions = Arc::clone(&sessions);
        tokio::spawn(async move {
            if let Err(error) = handle_ws(stream, sessions).await {
                debug!(%peer, %error, "远程桌面网关连接结束");
            }
        });
    }
}

async fn handle_ws(
    stream: tokio::net::TcpStream,
    sessions: Arc<StdMutex<HashMap<String, Session>>>,
) -> Result<()> {
    let selected = Arc::new(StdMutex::new(None::<(String, bool)>));
    let selected_for_cb = Arc::clone(&selected);
    let sessions_for_cb = Arc::clone(&sessions);
    let ws = accept_hdr_async(stream, move |request: &Request, response: Response| {
        let Some((session_id, token, file_only)) = parse_route(request) else {
            return Err(error_response(
                StatusCode::NOT_FOUND,
                "unknown RDP gateway route",
            ));
        };
        let authorized = sessions_for_cb
            .lock()
            .expect("rdp sessions lock")
            .get(&session_id)
            .is_some_and(|session| session.token == token);
        if !authorized {
            return Err(error_response(
                StatusCode::UNAUTHORIZED,
                "invalid RDP session token",
            ));
        }
        *selected_for_cb.lock().expect("selected lock") = Some((session_id, file_only));
        Ok(response)
    })
    .await
    .context("远程桌面 WebSocket 握手失败")?;

    let (session_id, file_only) = selected
        .lock()
        .expect("selected lock")
        .take()
        .context("远程桌面会话未选中")?;
    if file_only {
        return serve_file_only(ws, sessions, session_id).await;
    }

    let (control_tx, control_rx, file, video_rx, audio_rx, info, up_bytes, down_bytes) = {
        let mut map = sessions.lock().expect("rdp sessions lock");
        let session = map
            .get_mut(&session_id)
            .context("远程桌面会话不存在或已结束")?;
        (
            session.control_tx.clone(),
            session.control_rx.take(),
            Arc::clone(&session.file),
            session.video_rx.take(),
            session.audio_rx.take(),
            session.info.clone(),
            Arc::clone(&session.up_bytes),
            Arc::clone(&session.down_bytes),
        )
    };
    let Some(mut video_rx) = video_rx else {
        anyhow::bail!("远程桌面会话的视频通道已被另一个页面占用");
    };
    let Some(mut control_rx) = control_rx else {
        anyhow::bail!("远程桌面会话的控制通道已被另一个页面占用");
    };
    let mut audio_rx = audio_rx;

    let (mut sink, mut incoming) = ws.split();
    sink.send(Message::Text(serde_json::to_string(
        &ServerMessage::Hello {
            width: info.width,
            height: info.height,
            codec: info.codec,
            fps: info.fps,
            codecs: info.codecs,
            displays: info.displays,
            windows: info.windows,
            cameras: info.cameras,
            whiteboard: info.whiteboard,
            whiteboard_visible: info.whiteboard_visible,
            source: info.source,
            audio: info.audio,
            audio_sample_rate: info.audio_sample_rate,
            audio_channels: info.audio_channels,
        },
    )?))
    .await?;

    loop {
        tokio::select! {
            control = control_rx.recv() => {
                match control {
                    Some(event) => {
                        let message = ServerMessage::Control { event };
                        let text = serde_json::to_string(&message)?;
                        down_bytes.fetch_add(text.len() as u64, Ordering::Relaxed);
                        if sink.send(Message::Text(text)).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            video = video_rx.recv() => {
                match video {
                    Some(VideoEvent::Packet(packet)) => {
                        down_bytes.fetch_add(packet.len() as u64, Ordering::Relaxed);
                        if sink.send(Message::Binary(packet)).await.is_err() {
                            break;
                        }
                    }
                    Some(VideoEvent::Error(message)) => {
                        let _ = sink.send(Message::Text(serde_json::to_string(
                            &ServerMessage::Error { message },
                        )?)).await;
                    }
                    Some(VideoEvent::Closed) | None => break,
                }
            }
            audio = recv_audio(&mut audio_rx) => {
                match audio {
                    Some(packet) => {
                        down_bytes.fetch_add(packet.len() as u64, Ordering::Relaxed);
                        if sink.send(Message::Binary(packet)).await.is_err() {
                            break;
                        }
                    }
                    // The host closed the audio channel; keep video/control alive.
                    None => audio_rx = None,
                }
            }
            message = incoming.next() => {
                let Some(message) = message else { break };
                match message {
                    Ok(Message::Text(text)) => {
                        up_bytes.fetch_add(text.len() as u64, Ordering::Relaxed);
                        let parsed: ClientMessage = match serde_json::from_str(&text) {
                            Ok(value) => value,
                            Err(error) => {
                                let _ = sink.send(Message::Text(serde_json::to_string(
                                    &ServerMessage::Error { message: format!("请求格式错误: {error}") },
                                )?)).await;
                                continue;
                            }
                        };
                        match parsed {
                            ClientMessage::Control { event } => {
                                // 有界 + try_send：链路慢时丢弃这一条并明确告知，
                                if let Err(error) = control_tx.try_send(event) {
                                    let message = match error {
                                        tokio::sync::mpsc::error::TrySendError::Full(_) => {
                                            "控制通道拥塞，已丢弃该操作"
                                        }
                                        tokio::sync::mpsc::error::TrySendError::Closed(_) => {
                                            "控制通道已关闭"
                                        }
                                    };
                                    let _ = sink.send(Message::Text(serde_json::to_string(
                                        &ServerMessage::Error { message: message.into() },
                                    )?)).await;
                                }
                            }
                            ClientMessage::File { request } => {
                                let response = match file.lock().await.request(request).await {
                                    Ok(response) => response,
                                    Err(error) => FileResponse::Error { message: format!("{error:#}") },
                                };
                                let text = serde_json::to_string(
                                    &ServerMessage::File { response },
                                )?;
                                down_bytes.fetch_add(text.len() as u64, Ordering::Relaxed);
                                let _ = sink.send(Message::Text(text)).await;
                            }
                            ClientMessage::Ping => {
                                let _ = sink.send(Message::Text(serde_json::to_string(&ServerMessage::Pong)?)).await;
                            }
                        }
                    }
                    Ok(Message::Binary(_)) => {}
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(Message::Ping(_)) | Ok(Message::Pong(_)) | Ok(Message::Frame(_)) => {}
                }
            }
        }
    }

    let removed = sessions
        .lock()
        .expect("rdp sessions lock")
        .remove(&session_id);
    if let Some(session) = removed {
        if let Err(error) = session
            .service_manager
            .delete_access_service(session.access_id)
            .await
        {
            warn!(%error, "清理远程桌面访问服务失败");
        }
        session.refresh_wake.notify_one();
    }
    Ok(())
}

/// Wait for an audio packet, or forever when this session has no audio.
async fn recv_audio(
    audio_rx: &mut Option<tokio::sync::mpsc::Receiver<Vec<u8>>>,
) -> Option<Vec<u8>> {
    match audio_rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

fn error_response(status: StatusCode, message: &str) -> ErrorResponse {
    let mut response = ErrorResponse::new(Some(message.to_owned()));
    *response.status_mut() = status;
    response
}

fn parse_route(request: &Request) -> Option<(String, String, bool)> {
    let path = request.uri().path();
    let session_id = path.strip_prefix("/rdp/")?.trim_matches('/').to_owned();
    if session_id.is_empty() || session_id.contains('/') {
        return None;
    }
    let query = request.uri().query().unwrap_or_default();
    let mut token = None;
    let mut file_only = false;
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        match key {
            "token" => token = Some(value.to_owned()),
            "file" => file_only = value == "1" || value == "true",
            _ => {}
        }
    }
    Some((session_id, token?, file_only))
}

/// File-transfer window: attaches to an existing session for file RPC only.
async fn serve_file_only(
    ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    sessions: Arc<StdMutex<HashMap<String, Session>>>,
    session_id: String,
) -> Result<()> {
    let (file, info, up_bytes, down_bytes) = {
        let sessions = sessions.lock().expect("rdp sessions lock");
        let session = sessions
            .get(&session_id)
            .context("远程桌面会话不存在或已结束")?;
        (
            Arc::clone(&session.file),
            session.info.clone(),
            Arc::clone(&session.up_bytes),
            Arc::clone(&session.down_bytes),
        )
    };
    let (mut sink, mut incoming) = ws.split();
    // The file window ignores video/control, but a hello keeps the protocol
    let hello = ServerMessage::Hello {
        width: info.width,
        height: info.height,
        codec: info.codec,
        fps: info.fps,
        codecs: info.codecs,
        displays: Vec::new(),
        windows: Vec::new(),
        cameras: Vec::new(),
        whiteboard: Vec::new(),
        whiteboard_visible: false,
        source: info.source,
        audio: false,
        audio_sample_rate: 0,
        audio_channels: 0,
    };
    sink.send(Message::Text(serde_json::to_string(&hello)?.into()))
        .await?;
    while let Some(message) = incoming.next().await {
        let Ok(message) = message else { break };
        match message {
            Message::Text(text) => {
                up_bytes.fetch_add(text.len() as u64, Ordering::Relaxed);
                let parsed: ClientMessage = match serde_json::from_str(text.as_str()) {
                    Ok(value) => value,
                    Err(error) => {
                        let _ = sink
                            .send(Message::Text(
                                serde_json::to_string(&ServerMessage::Error {
                                    message: format!("请求格式错误: {error}"),
                                })?
                                .into(),
                            ))
                            .await;
                        continue;
                    }
                };
                match parsed {
                    ClientMessage::File { request } => {
                        let response = match file.lock().await.request(request).await {
                            Ok(response) => response,
                            Err(error) => FileResponse::Error {
                                message: format!("{error:#}"),
                            },
                        };
                        let text = serde_json::to_string(&ServerMessage::File { response })?;
                        down_bytes.fetch_add(text.len() as u64, Ordering::Relaxed);
                        if sink.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    ClientMessage::Ping => {
                        let _ = sink
                            .send(Message::Text(
                                serde_json::to_string(&ServerMessage::Pong)?.into(),
                            ))
                            .await;
                    }
                    ClientMessage::Control { .. } => {}
                }
            }
            Message::Close(_) => break,
            Message::Binary(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientMessage {
    Control { event: ControlEvent },
    File { request: FileRequest },
    Ping,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ServerMessage {
    Hello {
        width: u32,
        height: u32,
        codec: CodecId,
        fps: u32,
        codecs: Vec<CodecId>,
        displays: Vec<DisplayInfo>,
        windows: Vec<WindowInfo>,
        cameras: Vec<CameraInfo>,
        whiteboard: Vec<WhiteboardStroke>,
        whiteboard_visible: bool,
        source: CaptureSource,
        audio: bool,
        audio_sample_rate: u32,
        audio_channels: u16,
    },
    Control {
        event: ControlServerEvent,
    },
    File {
        response: FileResponse,
    },
    Pong,
    Error {
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(uri: &str) -> Option<(String, String, bool)> {
        let request = Request::builder().uri(uri).body(()).expect("构造测试请求");
        parse_route(&request)
    }

    #[test]
    fn parse_route_requires_session_token_and_accepts_file_flag() {
        assert_eq!(
            route("/rdp/abc123?token=t0k&file=1"),
            Some(("abc123".into(), "t0k".into(), true))
        );
        assert_eq!(
            route("/rdp/abc123?token=t0k"),
            Some(("abc123".into(), "t0k".into(), false))
        );
        assert_eq!(route("/rdp/abc123"), None, "缺 token 必须拒绝");
        assert_eq!(route("/other/abc?token=t"), None, "前缀不匹配");
        assert_eq!(route("/rdp/a/b?token=t"), None, "会话 id 不能带斜杠");
        assert_eq!(route("/rdp/?token=t"), None, "空会话 id");
    }
}
