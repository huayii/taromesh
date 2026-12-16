//! Remote-desktop wire protocol.

use std::io;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Bump when the framing or message shape changes.
pub const PROTOCOL_VERSION: u16 = 1;

/// Largest JSON control/file message accepted.
pub const MAX_JSON_MESSAGE: usize = 4 * 1024 * 1024;

/// Largest encoded video packet accepted.
pub const MAX_VIDEO_PACKET: usize = 16 * 1024 * 1024;

/// Magic carried by every binary video packet.
pub const VIDEO_MAGIC: [u8; 4] = *b"RFV1";

/// Fixed video packet header size.
pub const VIDEO_HEADER_LEN: usize = 24;

/// One logical stream opened by the controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Control,
    Video,
    Audio,
    File,
}

/// First message on every channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub version: u16,
    /// The 9-digit passive-service password. The service manager already
    pub password: String,
    pub channel: Channel,
    /// Free-form client label, shown in host logs.
    #[serde(default)]
    pub client: String,
}

impl Hello {
    pub fn new(password: impl Into<String>, channel: Channel) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            password: password.into(),
            channel,
            client: format!("taromesh-rdp/{}", env!("CARGO_PKG_VERSION")),
        }
    }
}

/// Host reply to [`Hello`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloAck {
    pub ok: bool,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub codec: CodecId,
    #[serde(default)]
    pub fps: u32,
    /// Codecs the host can actually produce right now.
    #[serde(default)]
    pub codecs: Vec<CodecId>,
    /// Selectable monitors, in `scrap::Display::all()` order.
    #[serde(default)]
    pub displays: Vec<DisplayInfo>,
    /// Selectable top-level windows.
    #[serde(default)]
    pub windows: Vec<WindowInfo>,
    /// Selectable camera devices discovered by the FFmpeg sidecar.
    #[serde(default)]
    pub cameras: Vec<CameraInfo>,
    /// Existing annotation strokes for a new controller.
    #[serde(default)]
    pub whiteboard: Vec<WhiteboardStroke>,
    /// Whether the annotation overlay is currently visible.
    #[serde(default)]
    pub whiteboard_visible: bool,
    /// Capture source currently active on the host.
    #[serde(default)]
    pub source: CaptureSource,
    /// Audio channel available on this connection.
    #[serde(default)]
    pub audio: bool,
    #[serde(default)]
    pub audio_sample_rate: u32,
    #[serde(default)]
    pub audio_channels: u16,
    /// Current JPEG quality (1-100) so the toolbar can reflect the host state.
    #[serde(default)]
    pub quality: u8,
    /// Current downscale target (0 = original size).
    #[serde(default)]
    pub max_width: u32,
}

impl HelloAck {
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
            width: 0,
            height: 0,
            codec: CodecId::Jpeg,
            fps: 0,
            codecs: Vec::new(),
            displays: Vec::new(),
            windows: Vec::new(),
            cameras: Vec::new(),
            whiteboard: Vec::new(),
            whiteboard_visible: false,
            source: CaptureSource::default(),
            audio: false,
            audio_sample_rate: 0,
            audio_channels: 0,
            quality: 70,
            max_width: 1280,
        }
    }
}

/// One selectable monitor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub index: usize,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

/// One selectable camera device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraInfo {
    /// Stable index within the host's current camera list.
    pub index: usize,
    pub name: String,
}

/// One point on the shared annotation overlay, normalized to 0..=1.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WhiteboardPoint {
    pub x: f32,
    pub y: f32,
}

/// One freehand annotation stroke.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WhiteboardStroke {
    /// `0xRRGGBB` pen color.
    pub color: u32,
    /// Pen width as a fraction of the shorter frame side.
    pub width: f32,
    pub points: Vec<WhiteboardPoint>,
}

/// One selectable top-level window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    /// Native window handle as an integer (Windows `HWND`).
    pub id: u64,
    pub title: String,
    pub width: u32,
    pub height: u32,
}

/// What the host captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CaptureSource {
    Display { index: usize },
    Window { id: u64 },
    Camera { index: usize },
}

impl Default for CaptureSource {
    fn default() -> Self {
        Self::Display { index: 0 }
    }
}

/// Video codec identifiers shared by the host, daemon gateway and browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CodecId {
    #[default]
    Jpeg,
    /// Auto-select the most efficient codec FFmpeg can actually encode.
    Auto,
    Vp8,
    Vp9,
    Av1,
    H264,
    H265,
}

impl CodecId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Jpeg => "jpeg",
            Self::Auto => "auto",
            Self::Vp8 => "vp8",
            Self::Vp9 => "vp9",
            Self::Av1 => "av1",
            Self::H264 => "h264",
            Self::H265 => "h265",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "jpeg" | "jpg" | "mjpeg" => Some(Self::Jpeg),
            "" | "auto" | "default" => Some(Self::Auto),
            "vp8" => Some(Self::Vp8),
            "vp9" => Some(Self::Vp9),
            "av1" => Some(Self::Av1),
            "h264" | "avc" => Some(Self::H264),
            "h265" | "hevc" => Some(Self::H265),
            _ => None,
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Auto => "application/octet-stream",
            Self::Vp8 => "video/vp8",
            Self::Vp9 => "video/vp9",
            Self::Av1 => "video/av01",
            Self::H264 => "video/avc",
            Self::H265 => "video/hevc",
        }
    }
}

/// Fixed binary video packet header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoHeader {
    pub codec: CodecId,
    pub keyframe: bool,
    pub sequence: u32,
    pub width: u32,
    pub height: u32,
    pub payload_len: u32,
}

impl VideoHeader {
    pub fn encode(&self) -> [u8; VIDEO_HEADER_LEN] {
        let mut out = [0u8; VIDEO_HEADER_LEN];
        out[0..4].copy_from_slice(&VIDEO_MAGIC);
        out[4] = 1; // packet version
        out[5] = match self.codec {
            CodecId::Jpeg | CodecId::Auto => 0,
            CodecId::Vp8 => 1,
            CodecId::Vp9 => 2,
            CodecId::Av1 => 3,
            CodecId::H264 => 4,
            CodecId::H265 => 5,
        };
        out[6] = u8::from(self.keyframe);
        out[8..12].copy_from_slice(&self.sequence.to_le_bytes());
        out[12..16].copy_from_slice(&self.width.to_le_bytes());
        out[16..20].copy_from_slice(&self.height.to_le_bytes());
        out[20..24].copy_from_slice(&self.payload_len.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < VIDEO_HEADER_LEN {
            anyhow::bail!("视频帧头不完整");
        }
        if bytes[0..4] != VIDEO_MAGIC {
            anyhow::bail!("视频帧 magic 不匹配");
        }
        if bytes[4] != 1 {
            anyhow::bail!("不支持的视频帧版本 {}", bytes[4]);
        }
        let codec = match bytes[5] {
            0 => CodecId::Jpeg,
            1 => CodecId::Vp8,
            2 => CodecId::Vp9,
            3 => CodecId::Av1,
            4 => CodecId::H264,
            5 => CodecId::H265,
            other => anyhow::bail!("未知视频编码 {other}"),
        };
        let payload_len = u32::from_le_bytes(bytes[20..24].try_into().expect("4 bytes"));
        if payload_len as usize > MAX_VIDEO_PACKET - VIDEO_HEADER_LEN {
            anyhow::bail!("视频帧过大: {payload_len}");
        }
        Ok(Self {
            codec,
            keyframe: bytes[6] != 0,
            sequence: u32::from_le_bytes(bytes[8..12].try_into().expect("4 bytes")),
            width: u32::from_le_bytes(bytes[12..16].try_into().expect("4 bytes")),
            height: u32::from_le_bytes(bytes[16..20].try_into().expect("4 bytes")),
            payload_len,
        })
    }
}

/// Small PCM audio packet header.
pub const AUDIO_MAGIC: [u8; 4] = *b"RDA1";
pub const AUDIO_HEADER_LEN: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioHeader {
    pub sample_rate: u32,
    pub channels: u16,
    pub sequence: u32,
    pub payload_len: u32,
}

impl AudioHeader {
    pub fn encode(&self) -> [u8; AUDIO_HEADER_LEN] {
        let mut out = [0u8; AUDIO_HEADER_LEN];
        out[0..4].copy_from_slice(&AUDIO_MAGIC);
        out[4] = 1;
        out[5] = 1; // s16le interleaved
        out[6] = self.channels.min(255) as u8;
        out[8..12].copy_from_slice(&self.sample_rate.to_le_bytes());
        out[12..16].copy_from_slice(&self.sequence.to_le_bytes());
        out[16..20].copy_from_slice(&self.payload_len.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < AUDIO_HEADER_LEN || bytes[0..4] != AUDIO_MAGIC {
            anyhow::bail!("音频帧头非法");
        }
        let payload_len = u32::from_le_bytes(bytes[16..20].try_into().expect("4 bytes"));
        if payload_len as usize > MAX_VIDEO_PACKET {
            anyhow::bail!("音频帧过大");
        }
        let sample_rate = u32::from_le_bytes(bytes[8..12].try_into().expect("4 bytes"));
        let channels = u16::from(bytes[6]);
        if sample_rate == 0 || sample_rate > 384_000 {
            anyhow::bail!("音频采样率非法: {sample_rate}");
        }
        if channels == 0 || channels > 8 {
            anyhow::bail!("音频声道数非法: {channels}");
        }
        Ok(Self {
            sample_rate,
            channels,
            sequence: u32::from_le_bytes(bytes[12..16].try_into().expect("4 bytes")),
            payload_len,
        })
    }
}

/// Write one complete audio packet (header + PCM payload).
pub async fn write_audio<W: AsyncWrite + Unpin>(
    writer: &mut W,
    header: &AudioHeader,
    payload: &[u8],
) -> io::Result<()> {
    let mut head = header.encode();
    head[16..20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    writer.write_all(&head).await?;
    writer.write_all(payload).await?;
    writer.flush().await
}

/// Read one complete audio packet.
pub async fn read_audio<R: AsyncRead + Unpin>(reader: &mut R) -> Result<(AudioHeader, Vec<u8>)> {
    let mut head = [0u8; AUDIO_HEADER_LEN];
    reader
        .read_exact(&mut head)
        .await
        .context("读取音频帧头失败")?;
    let header = AudioHeader::decode(&head)?;
    let mut payload = vec![0u8; header.payload_len as usize];
    reader
        .read_exact(&mut payload)
        .await
        .context("读取音频正文失败")?;
    Ok((header, payload))
}

/// Budget/quality changes sent over the control channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlEvent {
    MouseMove {
        /// Normalized `0..=1` relative to the captured display.
        x: f32,
        y: f32,
    },
    MouseButton {
        button: MouseButton,
        down: bool,
    },
    MouseWheel {
        dx: f32,
        dy: f32,
    },
    /// Browser key event. `key` is `KeyboardEvent.key`; `code` is
    Key {
        key: String,
        #[serde(default)]
        code: String,
        down: bool,
    },
    Text {
        text: String,
    },
    /// Release every currently held key/button.
    ReleaseAll,
    /// Switch the host capture source without reconnecting.
    SetCaptureSource {
        source: CaptureSource,
    },
    /// Set the host clipboard text.
    ClipboardSet {
        text: String,
    },
    /// Ask the host to send its current clipboard text back over the control
    ClipboardGet,
    /// Ask for the current clipboard file/folder list (absolute host paths).
    ClipboardFilesGet,
    /// Replace the host clipboard with files/folders. `paste` additionally
    ClipboardFilesSet {
        paths: Vec<String>,
        #[serde(default)]
        paste: bool,
    },
    /// Copy the host's current clipboard files into the shared directory and
    ClipboardFilesStage,
    /// Append a freehand annotation stroke to the shared whiteboard.
    WhiteboardStroke {
        color: u32,
        width: f32,
        points: Vec<WhiteboardPoint>,
    },
    WhiteboardClear,
    WhiteboardUndo,
    WhiteboardVisible {
        visible: bool,
    },
    /// Change the host's encode profile without reconnecting.
    SetVideoProfile {
        /// Downscale target width; 0 = native size.
        max_width: u32,
        /// JPEG/FFmpeg quality 1-100.
        quality: u8,
        /// Capture frame rate 1-60.
        fps: u32,
    },
    /// Force the current session's codec (`auto`/`jpeg`/`h264`/...).
    SetCodec {
        codec: String,
    },
    Ping {
        #[serde(default)]
        timestamp: u64,
    },
}

/// A cursor image sent from the host. `rgba` is base64-encoded raw RGBA
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CursorImage {
    pub width: u32,
    pub height: u32,
    pub hotspot_x: i32,
    pub hotspot_y: i32,
    pub rgba: String,
}

/// Host -> controller events on the control stream.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlServerEvent {
    ClipboardText {
        text: String,
    },
    /// Current clipboard file/folder list (absolute host paths).
    ClipboardFiles {
        paths: Vec<String>,
    },
    /// Clipboard files copied into the shared directory (relative paths).
    ClipboardFilesStaged {
        paths: Vec<String>,
    },
    /// The host clipboard now holds files/folders copied on the host itself.
    ClipboardFilesChanged {
        count: u32,
        total_bytes: u64,
        names: Vec<String>,
    },
    /// Reply to `ControlEvent::Ping`; the controller derives the round trip.
    Pong {
        timestamp: u64,
    },
    Error {
        message: String,
    },
    /// Current host cursor. `cursor` is a CSS cursor name (`text`, `pointer`,
    CursorShape {
        #[serde(default)]
        cursor: Option<String>,
        #[serde(default)]
        image: Option<CursorImage>,
    },
    /// A whiteboard stroke drawn by another controller of the same host.
    WhiteboardStroke {
        stroke: WhiteboardStroke,
    },
    WhiteboardClear,
    WhiteboardUndo,
    WhiteboardVisible {
        visible: bool,
    },
}

/// 控制事件的丢弃优先级。
///
/// Host 侧出站队列与 Controller 侧读取循环共用同一套分类：下游慢时
/// 按同一优先级决定丢/等，避免控制 TCP 通道被反压堵死。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlPriority {
    /// 最新值有效或可重发：光标、Pong、剪贴板"变化通知"、白板笔迹。
    Lossy,
    /// 丢了会让 UI 挂起或白板状态错位：剪贴板响应、错误、白板状态事件。
    Critical,
}

/// 分类穷尽全部变体：以后新增事件时编译器会强制作者先想清楚能不能丢。
pub fn control_priority(event: &ControlServerEvent) -> ControlPriority {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// File RPC request. Data is chunked and base64-encoded so a single control
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FileRequest {
    List {
        path: String,
    },
    Stat {
        path: String,
    },
    Mkdir {
        path: String,
    },
    Remove {
        path: String,
        recursive: bool,
    },
    Rename {
        from: String,
        to: String,
    },
    Read {
        path: String,
        offset: u64,
        len: u32,
    },
    Write {
        path: String,
        offset: u64,
        data: String,
        truncate: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FileResponse {
    Listing {
        path: String,
        entries: Vec<FileEntry>,
    },
    Stat {
        entry: FileEntry,
    },
    Chunk {
        offset: u64,
        data: String,
        eof: bool,
    },
    Ok {
        message: String,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    /// Path relative to the shared directory, using `/` separators.
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Unix seconds, 0 when unavailable.
    pub modified: i64,
}

/// Write one length-prefixed JSON message.
pub async fn write_json<W, T>(writer: &mut W, value: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    if bytes.len() > MAX_JSON_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "RDP JSON 消息过大",
        ));
    }
    writer.write_u32(bytes.len() as u32).await?;
    writer.write_all(&bytes).await?;
    writer.flush().await
}

/// Read one length-prefixed JSON message.
pub async fn read_json<R, T>(reader: &mut R) -> Result<T>
where
    R: AsyncRead + Unpin,
    T: serde::de::DeserializeOwned,
{
    let len = reader.read_u32().await.context("读取 RDP 消息长度失败")?;
    if len as usize > MAX_JSON_MESSAGE {
        anyhow::bail!("RDP JSON 消息长度非法: {len}");
    }
    let mut bytes = vec![0u8; len as usize];
    reader
        .read_exact(&mut bytes)
        .await
        .context("读取 RDP 消息正文失败")?;
    serde_json::from_slice(&bytes).context("解析 RDP JSON 消息失败")
}

/// Write a complete video packet (header + payload).
pub async fn write_video<W: AsyncWrite + Unpin>(
    writer: &mut W,
    header: &VideoHeader,
    payload: &[u8],
) -> io::Result<()> {
    let mut head = header.encode();
    head[20..24].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    writer.write_all(&head).await?;
    writer.write_all(payload).await?;
    writer.flush().await
}

/// Read a complete video packet.
pub async fn read_video<R: AsyncRead + Unpin>(reader: &mut R) -> Result<(VideoHeader, Vec<u8>)> {
    let mut head = [0u8; VIDEO_HEADER_LEN];
    reader
        .read_exact(&mut head)
        .await
        .context("读取视频帧头失败")?;
    let header = VideoHeader::decode(&head)?;
    let mut payload = vec![0u8; header.payload_len as usize];
    reader
        .read_exact(&mut payload)
        .await
        .context("读取视频帧正文失败")?;
    Ok((header, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_header_roundtrip() {
        let header = VideoHeader {
            codec: CodecId::Vp9,
            keyframe: true,
            sequence: 42,
            width: 1920,
            height: 1080,
            payload_len: 1234,
        };
        let encoded = header.encode();
        assert_eq!(encoded.len(), VIDEO_HEADER_LEN);
        let decoded = VideoHeader::decode(&encoded).expect("decode");
        assert_eq!(decoded, header);
        assert_eq!(CodecId::parse("HEVC"), Some(CodecId::H265));
        assert_eq!(CodecId::Vp9.mime(), "video/vp9");
    }

    #[test]
    fn audio_header_roundtrip() {
        let header = AudioHeader {
            sample_rate: 48_000,
            channels: 2,
            sequence: 7,
            payload_len: 3840,
        };
        let encoded = header.encode();
        assert_eq!(encoded.len(), AUDIO_HEADER_LEN);
        let decoded = AudioHeader::decode(&encoded).expect("decode");
        assert_eq!(decoded, header);
    }

    #[test]
    fn file_rpc_roundtrip() {
        let request = FileRequest::Read {
            path: "docs/readme.txt".into(),
            offset: 10,
            len: 4096,
        };
        let json = serde_json::to_string(&request).expect("serialize");
        let back: FileRequest = serde_json::from_str(&json).expect("deserialize");
        assert!(matches!(back, FileRequest::Read { offset: 10, .. }));
    }
}
