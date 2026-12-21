//! TaroMesh remote desktop (`_rdp`) core.

pub mod client;
pub mod clipboard;
pub mod file;
pub mod platform;
pub mod protocol;
pub mod transfer;
pub mod window_capture;

#[cfg(all(feature = "host", target_os = "linux"))]
pub mod wayland;

#[cfg(feature = "host")]
pub mod audio;
#[cfg(feature = "host")]
pub mod camera;
#[cfg(feature = "host")]
pub mod capture;
// Windows 上 DXGI 桌面复制不可用时的 GDI 兜底（见 display_gdi 模块文档）。
#[cfg(feature = "host")]
pub mod cursor;
#[cfg(all(feature = "host", target_os = "windows"))]
pub mod display_gdi;
#[cfg(feature = "host")]
pub mod ffmpeg;
#[cfg(feature = "host")]
pub mod host;
#[cfg(feature = "host")]
pub mod input;
#[cfg(feature = "host")]
pub mod whiteboard;

pub use protocol::{
    AudioHeader, CameraInfo, CaptureSource, Channel, CodecId, ControlEvent, ControlServerEvent,
    DisplayInfo, FileRequest, FileResponse, Hello, HelloAck, WhiteboardPoint, WhiteboardStroke,
    WindowInfo,
};
