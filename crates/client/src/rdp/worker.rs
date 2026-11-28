//! Lightweight `_rdp` worker entry point.

use std::{net::SocketAddr, path::PathBuf};

use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use rdp::{
    capture::CaptureConfig,
    host::{serve, HostConfig},
};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub port: u16,
    pub password: String,
    pub shared_dir: PathBuf,
    pub fps: u32,
    pub quality: u8,
    pub max_width: u32,
    pub bitrate_kbps: u32,
    pub codec: String,
    pub ffmpeg_path: String,
    pub ffmpeg_encoder: String,
    pub vaapi_device: String,
    pub audio_enabled: bool,
    pub audio_device: String,
}

impl WorkerConfig {
    /// Parse the hidden worker command line. Returns `None` for a normal
    pub fn from_args() -> Option<Self> {
        let mut args = std::env::args().skip(1);
        if args.next().as_deref() != Some("--rdp-worker") {
            return None;
        }
        let mut port = 0u16;
        let mut password = String::new();
        let mut shared_dir = PathBuf::new();
        let mut fps = 12u32;
        let mut quality = 70u8;
        let mut max_width = 1280u32;
        let mut bitrate_kbps = 2500u32;
        let mut codec = "jpeg".to_owned();
        let mut ffmpeg_path = String::new();
        let mut ffmpeg_encoder = String::new();
        let mut vaapi_device = "/dev/dri/renderD128".to_owned();
        let mut audio_enabled = false;
        let mut audio_device = String::new();
        while let Some(key) = args.next() {
            let value = args.next().unwrap_or_default();
            match key.as_str() {
                "--port" => port = value.parse().unwrap_or(0),
                "--password-b64" => password = decode(&value).unwrap_or_default(),
                "--shared-dir-b64" => {
                    shared_dir = PathBuf::from(decode(&value).unwrap_or_default())
                }
                "--fps" => fps = value.parse().unwrap_or(12),
                "--quality" => quality = value.parse().unwrap_or(70),
                "--max-width" => max_width = value.parse().unwrap_or(1280),
                "--bitrate" => bitrate_kbps = value.parse().unwrap_or(2500),
                "--codec" => codec = value,
                "--ffmpeg-path-b64" => ffmpeg_path = decode(&value).unwrap_or_default(),
                "--ffmpeg-encoder" => ffmpeg_encoder = value,
                "--vaapi-device" => vaapi_device = value,
                "--audio-enabled" => audio_enabled = value == "1",
                "--audio-device-b64" => audio_device = decode(&value).unwrap_or_default(),
                _ => {}
            }
        }
        Some(Self {
            port,
            password,
            shared_dir,
            fps,
            quality,
            max_width,
            bitrate_kbps,
            codec,
            ffmpeg_path,
            ffmpeg_encoder,
            vaapi_device,
            audio_enabled,
            audio_device,
        })
    }
}

pub async fn run(config: WorkerConfig) -> Result<()> {
    // The worker is created with CREATE_NO_WINDOW and no inherited console
    let log_path = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("rdp-worker.log")));
    let initialized = log_path
        .and_then(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        })
        .is_some_and(|file| {
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
                .try_init()
                .is_ok()
        });
    if !initialized {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .try_init();
    }
    // Keep the interactive desktop awake while a controller is attached.
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Power::{
            SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
        };
        let _ = unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED)
        };
    }
    let listener = TcpListener::bind(("127.0.0.1", config.port))
        .await
        .with_context(|| format!("远程桌面 Worker 绑定端口 {} 失败", config.port))?;
    let address = listener.local_addr()?;
    tracing::info!(%address, "远程桌面 Worker 已启动（用户会话）");
    let capture = CaptureConfig {
        fps: config.fps,
        quality: config.quality,
        max_width: config.max_width,
        bitrate_kbps: config.bitrate_kbps,
        codec: rdp::CodecId::parse(&config.codec).unwrap_or(rdp::CodecId::Jpeg),
        source: Default::default(),
        geometry: Default::default(),
        ffmpeg_path: config.ffmpeg_path,
        ffmpeg_encoder: config.ffmpeg_encoder,
        vaapi_device: config.vaapi_device,
        audio_enabled: config.audio_enabled,
        audio_device: config.audio_device,
        whiteboard: Default::default(),
        ..Default::default()
    };
    capture.set_profile(rdp::capture::VideoProfile {
        max_width: config.max_width,
        quality: config.quality,
        fps: config.fps,
    });
    serve(
        listener,
        HostConfig::new(config.password, config.shared_dir, capture),
    )
    .await
}

pub fn worker_addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

fn decode(value: &str) -> Option<String> {
    String::from_utf8(B64.decode(value).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_addr_is_loopback() {
        assert_eq!(worker_addr(1234).to_string(), "127.0.0.1:1234");
    }
}
