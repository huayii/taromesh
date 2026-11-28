//! Screen capture and software frame encoding for the `_rdp` host.

use std::{
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, RwLock,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use jpeg_encoder::{ColorType, Encoder as JpegEncoder};
use tokio::sync::mpsc;

use crate::{
    platform,
    protocol::{
        CameraInfo, CaptureSource, CodecId, DisplayInfo, VideoHeader, WhiteboardStroke, WindowInfo,
    },
    window_capture,
};

#[cfg(target_os = "linux")]
use crate::{platform::SessionKind, wayland};

/// Information shared by the capture and control connections on Wayland.
#[derive(Debug, Default)]
pub struct WaylandShared {
    /// RemoteDesktop + linked ScreenCast session. Both channels must use the
    #[cfg(target_os = "linux")]
    pub session: std::sync::Mutex<Option<wayland::WaylandSession>>,
    pub stream: std::sync::Mutex<Option<WaylandStreamInfo>>,
    /// Last complete desktop frame (target size, packed RGB). Shared across
    pub last_frame: Arc<std::sync::Mutex<Option<(Vec<u8>, u32, u32)>>>,
}

#[derive(Debug, Clone)]
pub struct WaylandStreamInfo {
    pub stream_path: String,
    pub width: u32,
    pub height: u32,
}

/// Runtime-adjustable video profile (toolbar resolution/quality).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoProfile {
    pub max_width: u32,
    pub quality: u8,
    pub fps: u32,
}

impl VideoProfile {
    pub fn normalized(self) -> Self {
        Self {
            max_width: self.max_width.min(7680),
            quality: self.quality.clamp(1, 100),
            fps: self.fps.clamp(1, 60),
        }
    }
}

/// Absolute desktop geometry of the captured surface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CaptureGeometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Capture/encode settings shared by the host and the advertised HelloAck.
#[derive(Debug, Clone)]
pub struct CaptureConfig {
    pub fps: u32,
    pub quality: u8,
    /// Downscale the long edge to this width before encoding. 0 disables
    pub max_width: u32,
    /// FFmpeg target bitrate (kbps, CBR). The adaptive controller only moves
    pub bitrate_kbps: u32,
    pub codec: CodecId,
    /// Mutable selection shared with the control channel.
    pub source: Arc<RwLock<CaptureSource>>,
    /// Geometry updated by the capture thread; input is mapped through it.
    pub geometry: Arc<RwLock<CaptureGeometry>>,
    /// FFmpeg executable path; empty = PATH.
    pub ffmpeg_path: String,
    /// Forced FFmpeg encoder (empty = hardware-first auto selection).
    pub ffmpeg_encoder: String,
    /// VAAPI render device (Linux hardware encoding).
    pub vaapi_device: String,
    /// Enable microphone capture on the host audio channel.
    pub audio_enabled: bool,
    /// Audio input device name; empty = system default.
    pub audio_device: String,
    /// Shared annotation strokes, composited into every encoded frame.
    pub whiteboard: Arc<RwLock<crate::whiteboard::WhiteboardState>>,
    /// Set by the control channel whenever the annotation state changes.
    pub whiteboard_revision: Arc<std::sync::atomic::AtomicU64>,
    /// Wayland ScreenCast state shared with the control channel.
    pub wayland: Arc<WaylandShared>,
    /// Runtime-adjustable profile; the capture loop re-reads it every frame.
    pub profile: Arc<RwLock<VideoProfile>>,
    /// Per-session codec override. `None` = follow `codec`/`auto`; `Some(Jpeg)`
    pub codec_override: Arc<RwLock<Option<CodecId>>>,
    /// Bumped whenever `codec_override` changes so the capture loop restarts
    pub codec_revision: Arc<std::sync::atomic::AtomicU64>,
    /// True after an explicit `set_codec` (including `auto`); quality-driven
    pub codec_explicit: Arc<std::sync::atomic::AtomicBool>,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            fps: 30,
            quality: 70,
            max_width: 1920,
            bitrate_kbps: 2500,
            codec: CodecId::Jpeg,
            source: Arc::new(RwLock::new(CaptureSource::default())),
            geometry: Arc::new(RwLock::new(CaptureGeometry::default())),
            ffmpeg_path: String::new(),
            ffmpeg_encoder: String::new(),
            vaapi_device: "/dev/dri/renderD128".to_owned(),
            audio_enabled: false,
            audio_device: String::new(),
            whiteboard: Arc::new(RwLock::new(Default::default())),
            whiteboard_revision: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            wayland: Arc::new(WaylandShared::default()),
            profile: Arc::new(RwLock::new(VideoProfile {
                max_width: 1920,
                quality: 70,
                fps: 30,
            })),
            codec_override: Arc::new(RwLock::new(None)),
            codec_revision: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            codec_explicit: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

impl CaptureConfig {
    /// Pick a codec we can actually encode. The protocol advertises the same
    pub fn effective_codec(&self) -> CodecId {
        if let Some(codec) = *self
            .codec_override
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
        {
            return codec;
        }
        // 超清档位从启动起就用 RGB JPEG，避免先出一段 H.264 再切换。
        if !self.codec_explicit.load(Ordering::Acquire)
            && self
                .profile
                .read()
                .map(|profile| profile.quality >= 90)
                .unwrap_or(false)
        {
            return CodecId::Jpeg;
        }
        if self.codec == CodecId::Auto {
            // Prefer codecs with broad browser/WebCodecs support and cheap
            for codec in [
                CodecId::H264,
                CodecId::Vp9,
                CodecId::Vp8,
                CodecId::Av1,
                CodecId::H265,
            ] {
                if crate::ffmpeg::FfmpegEncoder::choose_encoder(
                    codec,
                    &self.ffmpeg_path,
                    &self.ffmpeg_encoder,
                    &self.vaapi_device,
                )
                .is_some()
                {
                    return codec;
                }
            }
            return CodecId::Jpeg;
        }
        if self.codec == CodecId::Jpeg {
            return CodecId::Jpeg;
        }
        if crate::ffmpeg::FfmpegEncoder::choose_encoder(
            self.codec,
            &self.ffmpeg_path,
            &self.ffmpeg_encoder,
            &self.vaapi_device,
        )
        .is_some()
        {
            self.codec
        } else {
            CodecId::Jpeg
        }
    }

    pub fn available_codecs(&self) -> Vec<CodecId> {
        // Report what the host can actually produce, not just the codec picked
        let mut codecs = vec![CodecId::Jpeg];
        let mut candidates = vec![self.codec, CodecId::H264];
        candidates.retain(|codec| *codec != CodecId::Jpeg && *codec != CodecId::Auto);
        for codec in candidates {
            if codecs.contains(&codec) {
                continue;
            }
            if crate::ffmpeg::FfmpegEncoder::choose_encoder(
                codec,
                &self.ffmpeg_path,
                &self.ffmpeg_encoder,
                &self.vaapi_device,
            )
            .is_some()
            {
                codecs.push(codec);
            }
        }
        codecs
    }

    /// Current annotation snapshot for new controllers.
    pub fn whiteboard_snapshot(&self) -> (Vec<WhiteboardStroke>, bool) {
        self.whiteboard
            .read()
            .map(|board| (board.strokes.clone(), board.visible))
            .unwrap_or_default()
    }

    /// Force a codec for the current session (`None` = config/auto).
    pub fn set_codec_override(&self, codec: Option<CodecId>) {
        self.codec_explicit.store(true, Ordering::Release);
        self.replace_codec_override(codec);
    }

    /// Quality-driven codec choice: `quality >= 90` uses RGB JPEG to avoid
    pub fn set_auto_codec_override(&self, codec: Option<CodecId>) {
        if self.codec_explicit.load(Ordering::Acquire) {
            return;
        }
        self.replace_codec_override(codec);
    }

    fn replace_codec_override(&self, codec: Option<CodecId>) {
        let mut current = self
            .codec_override
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if *current == codec {
            return;
        }
        *current = codec;
        drop(current);
        self.codec_revision.fetch_add(1, Ordering::Release);
    }

    fn codec_revision(&self) -> u64 {
        self.codec_revision.load(Ordering::Acquire)
    }

    /// Ask the capture loop to re-encode the most recent desktop frame.
    pub fn mark_whiteboard_dirty(&self) {
        self.whiteboard_revision.fetch_add(1, Ordering::Release);
    }

    fn whiteboard_revision(&self) -> u64 {
        self.whiteboard_revision.load(Ordering::Acquire)
    }

    /// True when the overlay would actually change pixels.
    fn whiteboard_composited(&self) -> bool {
        self.whiteboard
            .read()
            .map(|board| board.visible && !board.strokes.is_empty())
            .unwrap_or(false)
    }

    pub fn source(&self) -> CaptureSource {
        *self
            .source
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn set_source(&self, source: CaptureSource) {
        *self
            .source
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = source;
    }

    pub fn geometry(&self) -> CaptureGeometry {
        *self
            .geometry
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn profile(&self) -> VideoProfile {
        *self
            .profile
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn set_profile(&self, profile: VideoProfile) {
        *self
            .profile
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = profile.normalized();
    }

    fn set_geometry(&self, geometry: CaptureGeometry) {
        *self
            .geometry
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = geometry;
    }
}

/// macOS 屏幕录制授权预检（10.15+）。`None` = 当前系统没有该 API。
#[cfg(target_os = "macos")]
fn macos_screen_recording_granted() -> Option<bool> {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
    }
    // SAFETY: CoreGraphics 的只读预检，无参数、无所有权。
    Some(unsafe { CGPreflightScreenCaptureAccess() })
}

#[cfg(target_os = "macos")]
fn warn_macos_screen_recording_once() {
    use std::sync::Once;
    static WARNED: Once = Once::new();
    if macos_screen_recording_granted() == Some(false) {
        WARNED.call_once(|| {
            let exe = std::env::current_exe()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| "本可执行文件".to_owned());
            tracing::warn!(
                exe = %exe,
                "macOS 未授予「屏幕录制」权限：远程桌面被控端只能完成握手与文件传输。请到 系统设置 → 隐私与安全性 → 屏幕录制 添加并勾选该可执行文件，然后重启后台服务（launchctl kickstart -k system/<服务名>）。"
            );
        });
    }
}

/// Advertised monitors.
pub fn displays() -> Vec<DisplayInfo> {
    let kind = platform::ensure_graphical_session();
    #[cfg(target_os = "linux")]
    if kind == SessionKind::Wayland {
        let list = wayland::displays();
        if !list.is_empty() {
            return list
                .into_iter()
                .enumerate()
                .map(|(index, display)| DisplayInfo {
                    index,
                    name: display.name,
                    x: display.x,
                    y: display.y,
                    width: display.width,
                    height: display.height,
                    primary: display.primary,
                })
                .collect();
        }
    }
    let _ = kind;
    let Ok(list) = scrap::Display::all() else {
        #[cfg(target_os = "macos")]
        warn_macos_screen_recording_once();
        return Vec::new();
    };
    if list.is_empty() {
        #[cfg(target_os = "macos")]
        warn_macos_screen_recording_once();
    }
    list.into_iter()
        .enumerate()
        .map(|(index, display)| {
            let (x, y) = display.origin();
            DisplayInfo {
                index,
                name: format!("显示器 {}", index + 1),
                x,
                y,
                width: display.width() as u32,
                height: display.height() as u32,
                primary: index == 0,
            }
        })
        .collect()
}

/// Advertised top-level windows (empty when the platform has no window backend).
pub fn windows() -> Vec<WindowInfo> {
    window_capture::list_windows()
}

/// Advertised cameras (FFmpeg device discovery).
pub fn cameras(ffmpeg_path: &str) -> Vec<CameraInfo> {
    crate::camera::list(ffmpeg_path)
}

/// Primary display geometry, used by the GUI to map normalized mouse coords.
pub fn primary_display_size() -> io::Result<(u32, u32)> {
    if let Some(display) = displays().into_iter().next() {
        return Ok((display.width, display.height));
    }
    let display = scrap::Display::primary()?;
    Ok((display.width() as u32, display.height() as u32))
}

enum CaptureBackend {
    Display {
        capturer: scrap::Capturer,
        origin: (i32, i32),
    },
    #[cfg(target_os = "linux")]
    Wayland {
        capture: wayland::WaylandCapture,
        origin: (i32, i32),
        /// A new video channel reuses the last frame until the compositor
        first_frame: bool,
        last_frame: Arc<std::sync::Mutex<Option<(Vec<u8>, u32, u32)>>>,
    },
    Window(window_capture::WindowCapturer),
    Camera(crate::camera::CameraCapturer),
}

impl CaptureBackend {
    fn open(source: CaptureSource, config: &CaptureConfig) -> io::Result<Self> {
        match source {
            CaptureSource::Display { index } => {
                let kind = platform::ensure_graphical_session();
                #[cfg(target_os = "linux")]
                if kind == SessionKind::Wayland {
                    return open_wayland_display(index, config);
                }
                let _ = kind;
                let mut list = scrap::Display::all()?;
                if index >= list.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("显示器 {index} 不存在"),
                    ));
                }
                let display = list.remove(index);
                let origin = display.origin();
                Ok(Self::Display {
                    capturer: scrap::Capturer::new(display)?,
                    origin,
                })
            }
            CaptureSource::Window { id } => {
                Ok(Self::Window(window_capture::WindowCapturer::new(id)?))
            }
            CaptureSource::Camera { index } => Ok(Self::Camera(
                crate::camera::CameraCapturer::new(index, &config.ffmpeg_path, config.fps)?,
            )),
        }
    }

    fn geometry(&self) -> CaptureGeometry {
        match self {
            Self::Display { capturer, origin } => CaptureGeometry {
                x: origin.0,
                y: origin.1,
                width: capturer.width() as u32,
                height: capturer.height() as u32,
            },
            #[cfg(target_os = "linux")]
            Self::Wayland {
                capture, origin, ..
            } => CaptureGeometry {
                x: origin.0,
                y: origin.1,
                width: capture.width(),
                height: capture.height(),
            },
            Self::Window(capturer) => CaptureGeometry {
                x: capturer.origin().0,
                y: capturer.origin().1,
                width: capturer.width() as u32,
                height: capturer.height() as u32,
            },
            Self::Camera(capturer) => CaptureGeometry {
                x: capturer.origin().0,
                y: capturer.origin().1,
                width: capturer.width() as u32,
                height: capturer.height() as u32,
            },
        }
    }

    fn capture_rgb(
        &mut self,
        max_width: u32,
        scratch: &mut Vec<u8>,
    ) -> io::Result<Option<(Vec<u8>, u32, u32)>> {
        match self {
            Self::Display { capturer, .. } => {
                let width = capturer.width();
                let height = capturer.height();
                if width == 0 || height == 0 {
                    return Ok(None);
                }
                let frame = match capturer.frame() {
                    Ok(frame) => frame,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                    Err(error) => return Err(error),
                };
                let stride = frame.len() / height;
                if stride < width * 4 {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "帧 stride 非法"));
                }
                let (out_width, out_height) = to_rgb_scaled_into(
                    &frame,
                    width,
                    height,
                    stride,
                    max_width,
                    DISPLAY_ORDER,
                    scratch,
                );
                Ok(Some((std::mem::take(scratch), out_width, out_height)))
            }
            #[cfg(target_os = "linux")]
            Self::Wayland {
                capture,
                first_frame,
                last_frame,
                ..
            } => {
                let width = capture.width();
                let height = capture.height();
                match capture.read_frame()? {
                    Some(rgb) => {
                        *first_frame = false;
                        if let Ok(mut cached) = last_frame.lock() {
                            *cached = Some((rgb.clone(), width, height));
                        }
                        Ok(Some((rgb, width, height)))
                    }
                    None if *first_frame => {
                        *first_frame = false;
                        let cached = last_frame
                            .lock()
                            .unwrap_or_else(|poison| poison.into_inner())
                            .clone();
                        Ok(cached)
                    }
                    None => Ok(None),
                }
            }
            Self::Window(capture) => {
                let width = capture.width();
                let height = capture.height();
                if width == 0 || height == 0 {
                    return Ok(None);
                }
                let pixels = capture.capture()?;
                let (out_width, out_height) = to_rgb_scaled_into(
                    &pixels,
                    width,
                    height,
                    width * 4,
                    max_width,
                    WINDOW_ORDER,
                    scratch,
                );
                Ok(Some((std::mem::take(scratch), out_width, out_height)))
            }
            Self::Camera(capture) => {
                let width = capture.width();
                let height = capture.height();
                if width == 0 || height == 0 {
                    return Ok(None);
                }
                let pixels = capture.capture()?;
                let (out_width, out_height) = to_rgb_scaled_into(
                    &pixels,
                    width,
                    height,
                    width * 4,
                    max_width,
                    CAMERA_ORDER,
                    scratch,
                );
                Ok(Some((std::mem::take(scratch), out_width, out_height)))
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn open_wayland_display(index: usize, config: &CaptureConfig) -> io::Result<CaptureBackend> {
    let displays = wayland::displays();
    let display = displays
        .get(index)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("显示器 {index} 不存在")))?;
    let profile = config.profile();
    let (target_width, target_height) =
        scaled_size(display.width, display.height, profile.max_width);
    let (stream_path, capture) = wayland::with_session(&config.wayland, |session| {
        session.start_screen_cast(&display.connector, display.width, display.height)?;
        let stream_path = session
            .stream_path()
            .context("Wayland ScreenCast 没有流路径")?;
        let capture = session.spawn_pipeline(target_width, target_height)?;
        Ok((stream_path, capture))
    })
    .map_err(io_error)?;
    *config
        .wayland
        .stream
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(WaylandStreamInfo {
        stream_path,
        width: target_width,
        height: target_height,
    });
    Ok(CaptureBackend::Wayland {
        capture,
        origin: (display.x, display.y),
        first_frame: true,
        last_frame: Arc::clone(&config.wayland.last_frame),
    })
}

#[cfg(target_os = "linux")]
fn scaled_size(width: u32, height: u32, max_width: u32) -> (u32, u32) {
    if max_width == 0 || width <= max_width {
        return (width.max(2), height.max(2));
    }
    let height = (u64::from(height) * u64::from(max_width) / u64::from(width.max(1))) as u32;
    (max_width.max(2), height.max(2))
}

#[cfg(target_os = "linux")]
fn io_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{error:#}"))
}

/// Start the blocking capture loop.
pub fn spawn_capture(
    config: CaptureConfig,
    stop: Arc<AtomicBool>,
) -> (CodecId, mpsc::Receiver<Vec<u8>>) {
    let (tx, rx) = mpsc::channel::<Vec<u8>>(2);
    let codec = config.effective_codec();
    let _ = thread::Builder::new()
        .name("taromesh-rdp-capture".to_owned())
        .spawn(move || {
            if let Err(error) = capture_loop(&config, codec, &tx, &stop) {
                tracing::warn!(%error, "远程桌面屏幕捕获循环结束");
            }
        });
    (codec, rx)
}

fn capture_loop(
    config: &CaptureConfig,
    mut codec: CodecId,
    tx: &mpsc::Sender<Vec<u8>>,
    stop: &AtomicBool,
) -> Result<()> {
    let mut backend: Option<CaptureBackend> = None;
    let mut current_source = config.source();
    let mut profile = config.profile();
    let mut ffmpeg: Option<crate::ffmpeg::FfmpegEncoder> = None;
    let mut ffmpeg_dims = (0u32, 0u32);
    let mut ffmpeg_bitrate = 0u32;
    let mut bitrate = BitrateController::new(config.bitrate_kbps);
    let mut sequence = 0u32;
    let mut next_frame = Instant::now();
    let mut last_error_log = Instant::now() - Duration::from_secs(10);
    // Last desktop frame *before* the whiteboard composite. A static desktop
    let mut last_frame: Option<(Vec<u8>, u32, u32)> = None;
    // 上一帧的 RGB 缓冲在下一帧捕获时复用；last_frame 被替换后归还，
    let mut rgb_scratch: Vec<u8> = Vec::new();
    let mut last_frame_at: Option<Instant> = None;
    let mut last_whiteboard_revision = config.whiteboard_revision();
    let mut last_codec_revision = config.codec_revision();

    while !stop.load(Ordering::Relaxed) {
        let desired = config.source();
        if desired != current_source {
            tracing::info!(?desired, "远程桌面切换捕获源");
            backend = None;
            ffmpeg = None;
            ffmpeg_dims = (0, 0);
            ffmpeg_bitrate = 0;
            current_source = desired;
        }
        let desired_profile = config.profile();
        if desired_profile != profile {
            if desired_profile.max_width != profile.max_width {
                backend = None;
            }
            if desired_profile.fps != profile.fps || desired_profile.quality != profile.quality {
                ffmpeg = None;
                ffmpeg_dims = (0, 0);
                ffmpeg_bitrate = 0;
            }
            profile = desired_profile;
            tracing::info!(
                max_width = profile.max_width,
                quality = profile.quality,
                fps = profile.fps,
                "远程桌面视频参数已更新"
            );
        }
        if config.codec_revision() != last_codec_revision {
            let desired = config.effective_codec();
            if desired != codec {
                tracing::info!(?desired, "远程桌面编码已切换");
                codec = desired;
                ffmpeg = None;
                ffmpeg_dims = (0, 0);
                ffmpeg_bitrate = 0;
            }
            last_codec_revision = config.codec_revision();
        }
        if backend.is_none() {
            match CaptureBackend::open(current_source, config) {
                Ok(value) => {
                    config.set_geometry(value.geometry());
                    tracing::info!(?current_source, "远程桌面捕获源已启动");
                    backend = Some(value);
                }
                Err(error) => {
                    if last_error_log.elapsed() > Duration::from_secs(2) {
                        tracing::warn!(
                            error = %format!("{error:#}"),
                            ?current_source,
                            "远程桌面捕获源初始化失败"
                        );
                        last_error_log = Instant::now();
                    }
                    thread::sleep(Duration::from_secs(1));
                    continue;
                }
            }
        }

        let now = Instant::now();
        if now < next_frame {
            thread::sleep((next_frame - now).min(Duration::from_millis(20)));
            continue;
        }

        let Some(capture) = backend.as_mut() else {
            continue;
        };
        config.set_geometry(capture.geometry());
        let captured = match capture.capture_rgb(profile.max_width, &mut rgb_scratch) {
            Ok(Some(frame)) => Some(frame),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, "远程桌面读取帧失败，重建捕获源");
                backend = None;
                thread::sleep(Duration::from_millis(500));
                continue;
            }
        };

        if let Some((rgb, width, height)) = captured {
            // `revision` is read before compositing: if another control event
            let revision = config.whiteboard_revision();
            let composed = config.whiteboard_composited();
            let encode_started = Instant::now();
            let bitrate_kbps = bitrate.current();
            let sent = if composed {
                // Keep the raw frame pristine so a later clear/undo/visible
                let mut out = Vec::with_capacity(rgb.len());
                out.extend_from_slice(&rgb);
                crate::whiteboard::composite(&mut out, width, height, &config.whiteboard);
                encode_and_send(
                    config,
                    profile,
                    &mut codec,
                    &mut ffmpeg,
                    &mut ffmpeg_dims,
                    &mut ffmpeg_bitrate,
                    &mut sequence,
                    tx,
                    &out,
                    width,
                    height,
                    bitrate_kbps,
                )
            } else {
                encode_and_send(
                    config,
                    profile,
                    &mut codec,
                    &mut ffmpeg,
                    &mut ffmpeg_dims,
                    &mut ffmpeg_bitrate,
                    &mut sequence,
                    tx,
                    &rgb,
                    width,
                    height,
                    bitrate_kbps,
                )
            };
            // 自适应只针对 FFmpeg CBR；JPEG 的质量由 quality 决定，不受码率影响。
            if codec != CodecId::Jpeg {
                let frame_interval = Duration::from_millis(1000 / profile.fps.clamp(1, 60) as u64);
                let elapsed = encode_started.elapsed();
                if let Some(next) = bitrate.observe(elapsed, frame_interval) {
                    tracing::info!(
                        from = bitrate_kbps,
                        to = next,
                        elapsed_ms = elapsed.as_millis() as u64,
                        "RDP 自适应码率调整"
                    );
                    ffmpeg = None;
                    ffmpeg_dims = (0, 0);
                    ffmpeg_bitrate = 0;
                }
            }
            match sent {
                Ok(true) => {}
                Ok(false) => break,
                Err(error) => {
                    tracing::warn!(%error, "远程桌面帧编码失败");
                    backend = None;
                    continue;
                }
            }
            // H.264/H.265 Annex-B is split on the *next* AUD. An isolated
            let isolated = last_frame_at
                .map(|at| at.elapsed() > Duration::from_millis(200))
                .unwrap_or(true);
            if isolated && matches!(codec, CodecId::H264 | CodecId::H265) {
                tracing::debug!(?codec, "远程桌面孤立帧：发送重复帧刷新 Annex-B 解析器");
                let duplicated = if composed {
                    let mut copy = Vec::with_capacity(rgb.len());
                    copy.extend_from_slice(&rgb);
                    crate::whiteboard::composite(&mut copy, width, height, &config.whiteboard);
                    encode_and_send(
                        config,
                        profile,
                        &mut codec,
                        &mut ffmpeg,
                        &mut ffmpeg_dims,
                        &mut ffmpeg_bitrate,
                        &mut sequence,
                        tx,
                        &copy,
                        width,
                        height,
                        bitrate.current(),
                    )
                } else {
                    encode_and_send(
                        config,
                        profile,
                        &mut codec,
                        &mut ffmpeg,
                        &mut ffmpeg_dims,
                        &mut ffmpeg_bitrate,
                        &mut sequence,
                        tx,
                        &rgb,
                        width,
                        height,
                        bitrate.current(),
                    )
                };
                if matches!(duplicated, Ok(false)) {
                    break;
                }
            }
            // 旧帧的 Vec 归还给下一帧做捕获缓冲（新帧本身留在 last_frame
            if let Some((old, _, _)) = last_frame.replace((rgb, width, height)) {
                rgb_scratch = old;
            }
            last_frame_at = Some(Instant::now());
            last_whiteboard_revision = revision;
            next_frame =
                Instant::now() + Duration::from_millis(1000 / profile.fps.clamp(1, 60) as u64);
            continue;
        }

        // No desktop change. Re-encode the cached frame when the shared
        let revision = config.whiteboard_revision();
        let whiteboard_dirty = revision != last_whiteboard_revision;
        if whiteboard_dirty {
            let Some((rgb, width, height)) = last_frame.as_ref() else {
                thread::sleep(Duration::from_millis(10));
                continue;
            };
            let mut out = Vec::with_capacity(rgb.len());
            out.extend_from_slice(rgb);
            crate::whiteboard::composite(&mut out, *width, *height, &config.whiteboard);
            match encode_and_send(
                config,
                profile,
                &mut codec,
                &mut ffmpeg,
                &mut ffmpeg_dims,
                &mut ffmpeg_bitrate,
                &mut sequence,
                tx,
                &out,
                *width,
                *height,
                bitrate.current(),
            ) {
                Ok(true) => {}
                Ok(false) => break,
                Err(error) => {
                    tracing::warn!(%error, "远程桌面白板帧编码失败");
                    continue;
                }
            }
            if matches!(codec, CodecId::H264 | CodecId::H265) {
                if let Err(error) = encode_and_send(
                    config,
                    profile,
                    &mut codec,
                    &mut ffmpeg,
                    &mut ffmpeg_dims,
                    &mut ffmpeg_bitrate,
                    &mut sequence,
                    tx,
                    &out,
                    *width,
                    *height,
                    bitrate.current(),
                ) {
                    tracing::warn!(%error, "远程桌面白板尾帧刷新失败");
                }
            }
            last_whiteboard_revision = revision;
            next_frame =
                Instant::now() + Duration::from_millis(1000 / profile.fps.clamp(1, 60) as u64);
            continue;
        }
        // FFmpeg packets are produced asynchronously by the reader thread.
        if matches!(codec, CodecId::H264 | CodecId::H265) {
            if let (Some(encoder), Some((_, width, height))) =
                (ffmpeg.as_mut(), last_frame.as_ref())
            {
                for packet in encoder.packets() {
                    if !send_frame(
                        tx,
                        codec,
                        &mut sequence,
                        *width,
                        *height,
                        packet.keyframe,
                        &packet.data,
                    ) {
                        return Ok(());
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// 自适应码率控制器（纯逻辑，单测覆盖）。
#[derive(Debug, Clone)]
pub struct BitrateController {
    current: u32,
    ceiling: u32,
    slow: u32,
    fast: u32,
}

impl BitrateController {
    pub fn new(ceiling_kbps: u32) -> Self {
        let ceiling = ceiling_kbps.clamp(300, 50_000);
        Self {
            current: ceiling,
            ceiling,
            slow: 0,
            fast: 0,
        }
    }

    pub fn current(&self) -> u32 {
        self.current
    }

    pub fn ceiling(&self) -> u32 {
        self.ceiling
    }

    /// 观察一帧耗时；返回新的码率（若发生变化）。
    pub fn observe(&mut self, elapsed: Duration, frame_interval: Duration) -> Option<u32> {
        if frame_interval.is_zero() {
            return None;
        }
        if elapsed > frame_interval.mul_f32(1.5) {
            self.slow = self.slow.saturating_add(1);
            self.fast = 0;
        } else if elapsed < frame_interval.mul_f32(0.5) {
            self.fast = self.fast.saturating_add(1);
            self.slow = 0;
        } else {
            self.slow = 0;
            self.fast = 0;
        }
        if self.slow >= 3 {
            self.slow = 0;
            let next = (self.current * 3 / 4).max(300);
            if next < self.current {
                self.current = next;
                return Some(next);
            }
        }
        if self.fast >= 30 {
            self.fast = 0;
            let next = (self.current * 5 / 4).min(self.ceiling);
            if next > self.current {
                self.current = next;
                return Some(next);
            }
        }
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_and_send(
    config: &CaptureConfig,
    profile: VideoProfile,
    codec: &mut CodecId,
    ffmpeg: &mut Option<crate::ffmpeg::FfmpegEncoder>,
    ffmpeg_dims: &mut (u32, u32),
    ffmpeg_bitrate: &mut u32,
    sequence: &mut u32,
    tx: &mpsc::Sender<Vec<u8>>,
    rgb: &[u8],
    width: u32,
    height: u32,
    bitrate_kbps: u32,
) -> Result<bool> {
    if *codec == CodecId::Jpeg {
        let encoded = encode_frame(rgb, width, height, profile.quality)?;
        return Ok(send_frame(
            tx, *codec, sequence, width, height, true, &encoded,
        ));
    }
    if ffmpeg.is_none() || *ffmpeg_dims != (width, height) || *ffmpeg_bitrate != bitrate_kbps {
        *ffmpeg = None;
        *ffmpeg_dims = (0, 0);
        *ffmpeg_bitrate = 0;
        let Some(encoder_name) = crate::ffmpeg::FfmpegEncoder::choose_encoder(
            *codec,
            &config.ffmpeg_path,
            &config.ffmpeg_encoder,
            &config.vaapi_device,
        ) else {
            tracing::warn!(codec = ?*codec, "没有可用的 FFmpeg 编码器，回退 JPEG");
            *codec = CodecId::Jpeg;
            return Ok(true);
        };
        match crate::ffmpeg::FfmpegEncoder::spawn(
            *codec,
            &config.ffmpeg_path,
            &encoder_name,
            width,
            height,
            profile.fps,
            bitrate_kbps,
            &config.vaapi_device,
        ) {
            Ok(encoder) => {
                tracing::info!(
                    codec = ?*codec,
                    %encoder_name,
                    width,
                    height,
                    bitrate_kbps,
                    "FFmpeg 编码器已启动"
                );
                *ffmpeg = Some(encoder);
                *ffmpeg_dims = (width, height);
                *ffmpeg_bitrate = bitrate_kbps;
            }
            Err(error) => {
                tracing::warn!(%error, "FFmpeg 编码器启动失败，回退 JPEG");
                *codec = CodecId::Jpeg;
                return Ok(true);
            }
        }
    }
    let Some(encoder) = ffmpeg.as_mut() else {
        return Ok(true);
    };
    if let Err(error) = encoder.write_frame(rgb) {
        tracing::warn!(%error, "写入 FFmpeg 失败，回退 JPEG");
        *ffmpeg = None;
        *codec = CodecId::Jpeg;
        return Ok(true);
    }
    for packet in encoder.packets() {
        if !send_frame(
            tx,
            *codec,
            sequence,
            width,
            height,
            packet.keyframe,
            &packet.data,
        ) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn send_frame(
    tx: &mpsc::Sender<Vec<u8>>,
    codec: CodecId,
    sequence: &mut u32,
    width: u32,
    height: u32,
    keyframe: bool,
    payload: &[u8],
) -> bool {
    let header = VideoHeader {
        codec,
        keyframe,
        sequence: *sequence,
        width,
        height,
        payload_len: payload.len() as u32,
    };
    *sequence = sequence.wrapping_add(1);
    let mut packet = Vec::with_capacity(crate::protocol::VIDEO_HEADER_LEN + payload.len());
    packet.extend_from_slice(&header.encode());
    packet.extend_from_slice(payload);
    tx.blocking_send(packet).is_ok()
}

fn encode_frame(rgb: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>> {
    let width = u16::try_from(width).context("画面宽度超出 JPEG 限制")?;
    let height = u16::try_from(height).context("画面高度超出 JPEG 限制")?;
    let mut out = Vec::new();
    let encoder = JpegEncoder::new(&mut out, quality.clamp(1, 100));
    encoder
        .encode(rgb, width, height, ColorType::Rgb)
        .context("JPEG 编码失败")?;
    Ok(out)
}

/// 4 字节像素在内存里的通道顺序（转换到 RGB 时需要）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum PixelOrder {
    /// 内存 B,G,R,A：DXGI / X11 / Quartz `CGDisplayStream`(/BGRA/)。
    Bgra,
    /// 内存 A,R,G,B：Quartz 窗口捕获、macOS ffmpeg `argb` 摄像头。
    #[cfg(target_os = "macos")]
    Argb,
}

/// 桌面/显示器捕获的像素顺序：三个平台都是 BGRA。
const DISPLAY_ORDER: PixelOrder = PixelOrder::Bgra;

/// 窗口捕获：macOS 的 xcap 输出已转换成 ARGB，其它平台是 BGRA。
#[cfg(target_os = "macos")]
const WINDOW_ORDER: PixelOrder = PixelOrder::Argb;
#[cfg(not(target_os = "macos"))]
const WINDOW_ORDER: PixelOrder = PixelOrder::Bgra;

/// 摄像头捕获：与 `camera::pixel_format()` 保持一致。
#[cfg(target_os = "macos")]
const CAMERA_ORDER: PixelOrder = PixelOrder::Argb;
#[cfg(not(target_os = "macos"))]
const CAMERA_ORDER: PixelOrder = PixelOrder::Bgra;

/// Convert the platform pixel buffer to tightly packed RGB while optionally
fn to_rgb_scaled_into(
    frame: &[u8],
    src_width: usize,
    src_height: usize,
    stride: usize,
    max_width: u32,
    order: PixelOrder,
    out: &mut Vec<u8>,
) -> (u32, u32) {
    let (dst_width, dst_height) = if max_width > 0 && src_width > max_width as usize {
        let dst_width = max_width as usize;
        let dst_height =
            ((src_height as u64 * dst_width as u64) / src_width as u64).max(1) as usize;
        (dst_width, dst_height)
    } else {
        (src_width, src_height)
    };

    out.clear();
    out.resize(dst_width * dst_height * 3, 0);
    for y in 0..dst_height {
        let src_y = y * src_height / dst_height;
        let row = &frame[src_y * stride..];
        let out_row = &mut out[y * dst_width * 3..(y + 1) * dst_width * 3];
        for x in 0..dst_width {
            let src_x = x * src_width / dst_width;
            let pixel = &row[src_x * 4..src_x * 4 + 4];
            // 通道顺序由调用方显式给出：macOS 的显示捕获是 BGRA
            let (r, g, b) = match order {
                #[cfg(target_os = "macos")]
                PixelOrder::Argb => (pixel[1], pixel[2], pixel[3]),
                PixelOrder::Bgra => (pixel[2], pixel[1], pixel[0]),
            };
            out_row[x * 3] = r;
            out_row[x * 3 + 1] = g;
            out_row[x * 3 + 2] = b;
        }
    }
    (dst_width as u32, dst_height as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_preserves_aspect_ratio() {
        let src_w = 4;
        let src_h = 2;
        let mut frame = vec![0u8; src_w * src_h * 4];
        for (index, byte) in frame.iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        let mut rgb = Vec::new();
        let (width, height) = to_rgb_scaled_into(
            &frame,
            src_w,
            src_h,
            src_w * 4,
            2,
            PixelOrder::Bgra,
            &mut rgb,
        );
        assert_eq!((width, height), (2, 1));
        assert_eq!(rgb.len(), 2 * 1 * 3);
    }

    #[test]
    fn rgb_scratch_is_reused_when_capacity_fits() {
        let src_w = 4;
        let src_h = 2;
        let frame = vec![7u8; src_w * src_h * 4];
        let mut out = Vec::with_capacity(4096);
        let first_ptr = out.as_ptr();
        let (width, height) = to_rgb_scaled_into(
            &frame,
            src_w,
            src_h,
            src_w * 4,
            2,
            PixelOrder::Bgra,
            &mut out,
        );
        assert_eq!((width, height), (2, 1));
        assert_eq!(out.len(), 2 * 1 * 3);
        assert_eq!(out.as_ptr(), first_ptr, "容量足够时不应重新分配");
    }

    #[test]
    fn unsupported_codec_does_not_panic() {
        let config = CaptureConfig {
            codec: CodecId::Vp9,
            ffmpeg_path: "definitely-not-an-ffmpeg-binary".to_owned(),
            ..Default::default()
        };
        assert_eq!(config.effective_codec(), CodecId::Jpeg);
    }

    #[test]
    fn source_switch_is_shared() {
        let config = CaptureConfig::default();
        assert_eq!(config.source(), CaptureSource::Display { index: 0 });
        config.set_source(CaptureSource::Display { index: 2 });
        assert_eq!(config.source(), CaptureSource::Display { index: 2 });
    }

    #[test]
    fn whiteboard_changes_bump_the_capture_revision() {
        let config = CaptureConfig::default();
        let before = config.whiteboard_revision();
        config.mark_whiteboard_dirty();
        assert!(config.whiteboard_revision() > before);
    }

    #[test]
    fn bitrate_controller_keeps_default_when_healthy() {
        let interval = Duration::from_millis(33);
        let mut controller = BitrateController::new(2500);
        for _ in 0..120 {
            assert_eq!(
                controller.observe(Duration::from_millis(12), interval),
                None
            );
        }
        assert_eq!(controller.current(), 2500);
    }

    #[test]
    fn bitrate_controller_drops_after_sustained_pressure() {
        let interval = Duration::from_millis(33);
        let mut controller = BitrateController::new(2500);
        assert_eq!(
            controller.observe(Duration::from_millis(80), interval),
            None
        );
        assert_eq!(
            controller.observe(Duration::from_millis(80), interval),
            None
        );
        assert_eq!(
            controller.observe(Duration::from_millis(80), interval),
            Some(1875)
        );
        // 继续慢：每连续 3 帧再降 25%，到 300 底线为止。
        for _ in 0..40 {
            let _ = controller.observe(Duration::from_millis(80), interval);
        }
        assert_eq!(controller.current(), 300);
    }

    #[test]
    fn bitrate_controller_recovers_slowly_and_caps_at_ceiling() {
        let interval = Duration::from_millis(33);
        let mut controller = BitrateController::new(2500);
        for _ in 0..3 {
            controller.observe(Duration::from_millis(80), interval);
        }
        assert_eq!(controller.current(), 1875);
        for _ in 0..29 {
            assert_eq!(controller.observe(Duration::from_millis(5), interval), None);
        }
        assert_eq!(
            controller.observe(Duration::from_millis(5), interval),
            Some(2343)
        );
        for _ in 0..29 {
            let _ = controller.observe(Duration::from_millis(5), interval);
        }
        assert_eq!(
            controller.observe(Duration::from_millis(5), interval),
            Some(2500)
        );
        assert_eq!(controller.ceiling(), 2500);
    }
}
