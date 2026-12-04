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
#[cfg(feature = "host")]
pub mod cursor;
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
