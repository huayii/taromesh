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
            // 客户端现在可以手动锁 H.264（自动/JPEG/H.264 三档）。锁定的编码
            // 本机编不出来时必须退回 JPEG，否则采集循环会一直出不了帧（黑屏）。
            if codec == CodecId::Jpeg || self.can_encode(codec) {
                return codec;
            }
            return CodecId::Jpeg;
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

    /// 本机是否能编出该编码（JPEG 由内置编码器处理，永远可用）。
    fn can_encode(&self, codec: CodecId) -> bool {
        if codec == CodecId::Jpeg {
            return true;
        }
        crate::ffmpeg::FfmpegEncoder::choose_encoder(
            codec,
            &self.ffmpeg_path,
            &self.ffmpeg_encoder,
            &self.vaapi_device,
        )
        .is_some()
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
        self.force_replace_codec_override(codec);
    }

    /// Like [`Self::replace_codec_override`], but always bumps the revision:
    /// an explicit `set_codec` is also a request for a fresh frame. Without
    /// this, locking H.264 on a host that already resolved to H.264 (or
    /// selecting "auto" while the host is already there) left the controller
    /// staring at the old picture, because the capture loop never re-encoded
    /// its cached frame for a static desktop.
    fn force_replace_codec_override(&self, codec: Option<CodecId>) {
        if !self.replace_codec_override(codec) {
            self.codec_revision.fetch_add(1, Ordering::Release);
        }
    }

    /// 释放客户端锁定，回到「被控端/配置自己决定」：客户端选「自动」时调用。
    /// 与 [`Self::set_codec_override`] 的区别是**取消**显式标记，`quality>=90`
    /// 自动 JPEG 等策略重新生效。
    pub fn release_codec_override(&self) {
        self.codec_explicit.store(false, Ordering::Release);
        self.force_replace_codec_override(None);
    }

    /// Quality-driven codec choice: `quality >= 90` uses RGB JPEG to avoid
    pub fn set_auto_codec_override(&self, codec: Option<CodecId>) {
        if self.codec_explicit.load(Ordering::Acquire) {
            return;
        }
        self.replace_codec_override(codec);
    }

    /// Returns whether the override actually changed. The revision is bumped
    /// on change, so the capture loop notices it and re-encodes its cached
    /// frame with the new codec.
    fn replace_codec_override(&self, codec: Option<CodecId>) -> bool {
        let mut current = self
            .codec_override
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if *current == codec {
            return false;
        }
        *current = codec;
        drop(current);
        self.codec_revision.fetch_add(1, Ordering::Release);
        true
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
    /// Windows 上 DXGI 桌面复制不可用时的 GDI 兜底（见 [crate::display_gdi]）。
    #[cfg(target_os = "windows")]
    DisplayGdi {
        capturer: crate::display_gdi::DisplayCapturer,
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
                #[cfg(target_os = "windows")]
                {
                    // DXGI 桌面复制并非总是可用（复制名额被占、虚拟机显示驱动不支持、
                    // 设备被驱动重置打断等）。此时退回 GDI BitBlt，保证连线后有画面，
                    // 而不是让采集循环无限重试一个永远不会成功的后端。
                    let (width, height) = (display.width(), display.height());
                    // 诊断开关：TAROMESH_RDP_CAPTURE=gdi 强制走 GDI 兜底，用来在
                    // DXGI 正常的环境里验证兜底路径本身（画面/帧率/CPU）。
                    if force_gdi_backend() {
                        tracing::info!("TAROMESH_RDP_CAPTURE=gdi，强制使用 GDI 抓屏");
                        drop(display);
                        let (gdi_x, gdi_y, gdi_width, gdi_height) =
                            crate::display_gdi::monitor_bounds(origin)
                                .unwrap_or((origin.0, origin.1, width, height));
                        let capturer = crate::display_gdi::DisplayCapturer::new(
                            (gdi_x, gdi_y),
                            gdi_width,
                            gdi_height,
                        )?;
                        return Ok(Self::DisplayGdi { capturer });
                    }
                    match scrap::Capturer::new(display) {
                        Ok(capturer) => Ok(Self::Display { capturer, origin }),
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                "DXGI 桌面复制不可用，改用 GDI 抓屏"
                            );
                            // GDI 抓的是物理像素：高 DPI 下 `scrap` 报的尺寸可能
                            // 已被系统缩放，优先用监视器真实矩形，避免画面被拉伸。
                            let (gdi_x, gdi_y, gdi_width, gdi_height) =
                                crate::display_gdi::monitor_bounds(origin)
                                    .unwrap_or((origin.0, origin.1, width, height));
                            let capturer = crate::display_gdi::DisplayCapturer::new(
                                (gdi_x, gdi_y),
                                gdi_width,
                                gdi_height,
                            )
                            .map_err(|fallback| {
                                io::Error::new(
                                    fallback.kind(),
                                    format!(
                                        "DXGI 与 GDI 抓屏均不可用: dxgi={error}; gdi={fallback}"
                                    ),
                                )
                            })?;
                            tracing::info!("远程桌面 GDI 抓屏已启动（无脏矩形，CPU 高于 DXGI）");
                            Ok(Self::DisplayGdi { capturer })
                        }
                    }
                }
                #[cfg(not(target_os = "windows"))]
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
            #[cfg(target_os = "windows")]
            Self::DisplayGdi { capturer } => CaptureGeometry {
                x: capturer.origin().0,
                y: capturer.origin().1,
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
            #[cfg(target_os = "windows")]
            Self::DisplayGdi { capturer } => {
                // GDI 没有脏矩形/超时语义：每次都是整屏拷贝，按目标帧率限速即可。
                let (width, height) = (capturer.width(), capturer.height());
                if width == 0 || height == 0 {
                    return Ok(None);
                }
                let frame = capturer.capture()?;
                let stride = frame.len() / height;
                if stride < width * 4 {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "帧 stride 非法"));
                }
                let (out_width, out_height) = to_rgb_scaled_into(
                    frame,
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

/// 切换编码 / 白板改动后，用缓存帧补发新画面的最长时限。
///
/// FFmpeg 编码器是异步出包的：写进去一帧不保证立刻吐出视频包（硬件编码器
/// 首帧初始化、B 帧缓存都可能延后），所以按帧数补发不可靠。这里以「真的发出去
/// 一个新包」为准，并用时限兜底：编码器彻底不出包时不能无限重编码静止画面
/// （CPU 空转）。
const REFRESH_TIMEOUT: Duration = Duration::from_millis(2000);

/// 视频编码补发要真的写出多少帧才算完成：H.264/H.265 的 Annex-B 按下一个 AUD
/// 切分，最后一帧的尾部要等下一帧写进去才会吐出来，所以至少写两帧才能保证有
/// 完整的一帧发出。JPEG 是同步编码，写一帧就立刻有包。
const REFRESH_FRAMES: u32 = 2;

/// 捕获源初始化连续失败多少次后判定为「永久不可用」并结束视频通道。
///
/// 旧实现会一秒一次无限重试：控制端一直是黑屏，而每一轮重连都会在宿主上多
/// 泄漏一条视频线程 / 一个 ffmpeg 子进程 / 一条 socket（`video_loop` 永远等不到
/// 帧通道关闭）。现在按「连续失败 + 最短持续时间」双条件判定，判定后立刻关掉
/// 帧通道，让 `video_loop` 正常退出并回收全部资源。
const CAPTURE_RETRY_LIMIT: u32 = 5;

/// 从第一次失败起至少持续这么久才放弃（覆盖显示器正在唤醒 / 驱动重置等
/// 一两秒内能自愈的情况）。
const CAPTURE_RETRY_GRACE: Duration = Duration::from_secs(8);

/// 诊断开关：`TAROMESH_RDP_CAPTURE=gdi` 时强制使用 GDI 抓屏。
///
/// 只在 DXGI 正常工作的机器上验证兜底路径时才需要，默认行为不变。
#[cfg(target_os = "windows")]
fn force_gdi_backend() -> bool {
    std::env::var("TAROMESH_RDP_CAPTURE")
        .map(|value| value.eq_ignore_ascii_case("gdi"))
        .unwrap_or(false)
}

/// 捕获源初始化连续失败时，是否判定为「永久不可用」。
///
/// 必须同时满足「连续失败次数够多」和「持续时间够久」：只看次数会在
/// 显示器唤醒这类瞬时抖动上误杀，只看时间会拖慢真正失败的回收速度。
fn capture_source_gave_up(failures: u32, elapsed: Duration) -> bool {
    failures >= CAPTURE_RETRY_LIMIT && elapsed >= CAPTURE_RETRY_GRACE
}

/// 一次编码尝试的结果：是否真的产出了视频包。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SendOutcome {
    /// 至少有一个视频包已经交给视频通道。
    Sent,
    /// 编码器暂时没有吐包（异步流水线），调用方应稍后重试。
    Pending,
    /// 视频通道已关闭，捕获循环必须停止。
    Closed,
}

/// 「需要把当前画面重新发一帧出去」的请求（编码切换 / 白板改动）。
///
/// 静态桌面下捕获源不再产出新帧，必须由控制面事件触发重编码；重编码要一直
/// 重试到真的发出包（SendOutcome::Sent）或超时，避免控制端停在旧画面上。
struct RefreshRequest {
    deadline: Option<Instant>,
    delivered: u32,
}

impl RefreshRequest {
    fn new() -> Self {
        Self {
            deadline: None,
            delivered: 0,
        }
    }

    /// 发起请求；已在等待中时不重置时限（否则持续的白板改动会一直续期）。
    fn request(&mut self, timeout: Duration) {
        if self.deadline.is_none() {
            self.restart(timeout);
        }
    }

    /// 无条件重新起算：编码切换会重建 FFmpeg 编码器，之前写进去的帧已经作废。
    fn restart(&mut self, timeout: Duration) {
        self.deadline = Some(Instant::now() + timeout);
        self.delivered = 0;
    }

    fn pending(&self) -> bool {
        self.deadline.is_some()
    }

    fn expired(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// 记录一次写帧尝试是否真的产出了视频包。
    fn record(&mut self, sent: bool) {
        if sent {
            self.delivered += 1;
        }
    }

    fn done(&self, codec: CodecId) -> bool {
        let needed = if codec == CodecId::Jpeg {
            1
        } else {
            REFRESH_FRAMES
        };
        self.delivered >= needed
    }

    /// 新画面已发出（或已放弃），清除请求。
    fn settle(&mut self) {
        self.deadline = None;
        self.delivered = 0;
    }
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
    // 切换编码 / 白板改动后必须用缓存的最后一帧重新编码：桌面静止时捕获源不再
    // 产出新帧，否则控制端会一直停留在旧画面（表现为「手动切换编码没有反应」）。
    // 补发以「真的发出视频包」为完成条件，见 [RefreshRequest]。
    let mut refresh = RefreshRequest::new();
    // 捕获源初始化失败的连续计数与起始时刻（成功一次即清零），见
    let mut open_failures = 0u32;
    let mut open_failed_since: Option<Instant> = None;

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
            tracing::info!(?desired, "远程桌面编码已切换");
            codec = desired;
            ffmpeg = None;
            ffmpeg_dims = (0, 0);
            ffmpeg_bitrate = 0;
            refresh.restart(REFRESH_TIMEOUT);
            last_codec_revision = config.codec_revision();
        }
        if backend.is_none() {
            match CaptureBackend::open(current_source, config) {
                Ok(value) => {
                    config.set_geometry(value.geometry());
                    tracing::info!(?current_source, "远程桌面捕获源已启动");
                    open_failures = 0;
                    open_failed_since = None;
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
                    let first = *open_failed_since.get_or_insert_with(Instant::now);
                    open_failures = open_failures.saturating_add(1);
                    if capture_source_gave_up(open_failures, first.elapsed()) {
                        // 永久失败：报告给上层并结束视频通道。必须让 tx 随
                        // capture_loop 返回被 drop，video_loop 才会退出并回收
                        // ffmpeg 子进程与 socket（旧实现永远不会）。
                        tracing::error!(
                            attempts = open_failures,
                            elapsed_ms = first.elapsed().as_millis() as u64,
                            ?current_source,
                            "远程桌面捕获源持续不可用，结束视频通道"
                        );
                        return Err(anyhow::anyhow!(
                            "捕获源持续不可用({open_failures} 次): {error:#}"
                        ));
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
            let sent_packets = matches!(sent, Ok(SendOutcome::Sent));
            match sent {
                Ok(SendOutcome::Sent) | Ok(SendOutcome::Pending) => {}
                Ok(SendOutcome::Closed) => break,
                Err(error) => {
                    tracing::warn!(%error, "远程桌面帧编码失败");
                    backend = None;
                    continue;
                }
            }
            // 新帧本身就是新画面：它已经在推进补发请求，不必再补一次缓存帧。
            if refresh.pending() {
                refresh.record(sent_packets);
                if refresh.done(codec) {
                    refresh.settle();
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
                if matches!(duplicated, Ok(SendOutcome::Closed)) {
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

        // 桌面没有变化。白板改动或编码切换时，用缓存的最后一帧重新编码。
        let revision = config.whiteboard_revision();
        if revision != last_whiteboard_revision {
            refresh.request(REFRESH_TIMEOUT);
        }
        if refresh.pending() {
            if refresh.expired() {
                tracing::warn!(?codec, "远程桌面补发新画面超时，放弃本次刷新");
                refresh.settle();
                last_whiteboard_revision = revision;
            } else {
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
                    Ok(SendOutcome::Closed) => break,
                    Ok(outcome) => refresh.record(outcome == SendOutcome::Sent),
                    Err(error) => {
                        tracing::warn!(%error, "远程桌面缓存帧重编码失败");
                        continue;
                    }
                }
                last_whiteboard_revision = revision;
                if refresh.done(codec) {
                    refresh.settle();
                }
                next_frame =
                    Instant::now() + Duration::from_millis(1000 / profile.fps.clamp(1, 60) as u64);
                continue;
            }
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
) -> Result<SendOutcome> {
    if *codec == CodecId::Jpeg {
        let encoded = encode_frame(rgb, width, height, profile.quality)?;
        return Ok(
            if send_frame(tx, *codec, sequence, width, height, true, &encoded) {
                SendOutcome::Sent
            } else {
                SendOutcome::Closed
            },
        );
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
            return Ok(SendOutcome::Pending);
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
                return Ok(SendOutcome::Pending);
            }
        }
    }
    let Some(encoder) = ffmpeg.as_mut() else {
        return Ok(SendOutcome::Pending);
    };
    if let Err(error) = encoder.write_frame(rgb) {
        tracing::warn!(%error, "写入 FFmpeg 失败，回退 JPEG");
        *ffmpeg = None;
        *codec = CodecId::Jpeg;
        return Ok(SendOutcome::Pending);
    }
    Ok(send_packets(tx, *codec, sequence, width, height, encoder))
}

/// Drain whatever the encoder has produced. FFmpeg 编码是异步的：刚写进去的帧
/// 可能要下一次写入才吐包，所以「没吐包」是正常状态而不是错误。
fn send_packets(
    tx: &mpsc::Sender<Vec<u8>>,
    codec: CodecId,
    sequence: &mut u32,
    width: u32,
    height: u32,
    encoder: &mut crate::ffmpeg::FfmpegEncoder,
) -> SendOutcome {
    let mut outcome = SendOutcome::Pending;
    for packet in encoder.packets() {
        if !send_frame(
            tx,
            codec,
            sequence,
            width,
            height,
            packet.keyframe,
            &packet.data,
        ) {
            return SendOutcome::Closed;
        }
        outcome = SendOutcome::Sent;
    }
    outcome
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
    fn codec_lock_survives_quality_and_releases_on_auto() {
        // 需求：远程桌面要能手选 自动 / JPEG / H.264。锁定必须盖住
        // 「quality>=90 自动转 RGB JPEG」策略，选「自动」时必须能交回去。
        let config = CaptureConfig {
            ffmpeg_path: "definitely-not-an-ffmpeg-binary".to_owned(),
            ..Default::default()
        };
        config.set_profile(VideoProfile {
            quality: 95,
            ..config.profile()
        });
        // 未锁定时高画质走 JPEG（原策略不变）。
        assert_eq!(config.effective_codec(), CodecId::Jpeg);

        // 锁定 H.264：本机没有 ffmpeg 编不出来，必须退回 JPEG 而不是黑屏。
        config.set_codec_override(Some(CodecId::H264));
        assert_eq!(config.effective_codec(), CodecId::Jpeg);
        assert!(config.codec_explicit.load(Ordering::Acquire));

        // 锁定 JPEG：即使画质低也必须保持 JPEG，不被自动策略改写。
        config.set_profile(VideoProfile {
            quality: 40,
            ..config.profile()
        });
        config.set_codec_override(Some(CodecId::Jpeg));
        assert_eq!(config.effective_codec(), CodecId::Jpeg);

        // 选「自动」释放锁定：quality>=90 的策略重新生效，explicit 归零。
        config.set_profile(VideoProfile {
            quality: 95,
            ..config.profile()
        });
        config.release_codec_override();
        assert!(!config.codec_explicit.load(Ordering::Acquire));
        assert_eq!(config.effective_codec(), CodecId::Jpeg);
    }

    #[test]
    fn codec_switch_marks_the_cached_frame_dirty() {
        // Bug 回归：桌面静止时捕获源不会产出新帧，切换编码后若不主动重编码
        // 缓存帧，控制端会一直停在旧编码画面上（H.264 切 JPEG/H.264 都「没反应」）。
        let config = CaptureConfig::default();
        config.set_codec_override(Some(CodecId::Jpeg));
        let revision = config.codec_revision();
        // 真正的切换必须让修订号前进，捕获循环据此重编码缓存帧。
        config.set_codec_override(Some(CodecId::H264));
        assert!(config.codec_revision() > revision);
        let after_h264 = config.codec_revision();
        // 选「自动」也要前进：客户端从锁定档切回自动时同样需要刷新画面。
        config.release_codec_override();
        assert!(config.codec_revision() > after_h264);
    }

    #[test]
    fn explicit_set_codec_always_requests_a_refresh() {
        // Bug 回归：客户端把编码锁到「当前已经生效」的那一档时（例如被控端本来
        // 就自动选到了 H.264，客户端再点一次 H.264），值没变但控制端仍然需要一张
        // 新画面；旧实现在 `*current == codec` 处直接返回，修订号不动，捕获循环
        // 永远不补发，静止桌面下表现为「手动切换编码没有反应」。
        let config = CaptureConfig::default();
        config.set_codec_override(Some(CodecId::H264));
        let revision = config.codec_revision();
        config.set_codec_override(Some(CodecId::H264));
        assert!(
            config.codec_revision() > revision,
            "重复锁定同一编码也必须请求刷新"
        );

        // 「自动」同理：被控端本来就没有覆盖值时，选自动仍要刷新一次。
        config.release_codec_override();
        let revision = config.codec_revision();
        config.release_codec_override();
        assert!(
            config.codec_revision() > revision,
            "重复选自动也必须请求刷新"
        );
    }

    #[test]
    fn automatic_codec_override_stays_quiet_when_unchanged() {
        // 自动路径（画质策略驱动）每次参数变化都会调一次，值没变时不能反复
        // 让捕获循环重编码静止画面。
        let config = CaptureConfig::default();
        config.set_auto_codec_override(None);
        let revision = config.codec_revision();
        config.set_auto_codec_override(None);
        assert_eq!(config.codec_revision(), revision);
        config.set_auto_codec_override(Some(CodecId::Jpeg));
        assert!(config.codec_revision() > revision);
    }

    #[test]
    fn refresh_request_needs_real_packets_before_settling() {
        // Bug 回归：按帧数重编码静止画面时，FFmpeg 异步流水线可能一包都没吐就
        // 把补发次数耗光（控制端仍停在旧画面）。补发必须以「真的发出包」为准。
        let timeout = Duration::from_millis(50);
        let mut refresh = RefreshRequest::new();
        assert!(!refresh.pending());

        refresh.request(timeout);
        assert!(refresh.pending());
        // 没吐出包时不能算完成。
        refresh.record(false);
        assert!(!refresh.done(CodecId::H264));
        assert!(!refresh.done(CodecId::Jpeg));

        // JPEG 同步编码：一个包就够了。
        refresh.record(true);
        assert!(refresh.done(CodecId::Jpeg));
        assert!(!refresh.done(CodecId::H264));

        // 视频编码要两帧才能切出完整的 Annex-B 帧。
        refresh.record(true);
        assert!(refresh.done(CodecId::H264));

        // 已在等待中的请求不会被续期，否则持续的改动会让它永不超时。
        refresh.request(timeout);
        thread::sleep(Duration::from_millis(80));
        assert!(refresh.expired());

        refresh.settle();
        assert!(!refresh.pending());
        assert!(!refresh.done(CodecId::Jpeg));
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
    fn capture_source_gives_up_only_after_count_and_grace() {
        // 需求：捕获源永久不可用时视频通道必须结束（否则控制端黑屏、宿主每轮
        // 重连都泄漏线程/ffmpeg/socket）；但瞬时抖动（显示器唤醒、驱动重置）
        // 不能误杀。因此判定必须同时看「连续失败次数」和「持续时间」。
        assert!(!capture_source_gave_up(0, Duration::from_secs(0)));
        assert!(!capture_source_gave_up(1, Duration::from_secs(60)));
        assert!(!capture_source_gave_up(
            CAPTURE_RETRY_LIMIT,
            CAPTURE_RETRY_GRACE - Duration::from_millis(1)
        ));
        assert!(!capture_source_gave_up(
            CAPTURE_RETRY_LIMIT - 1,
            CAPTURE_RETRY_GRACE
        ));
        assert!(capture_source_gave_up(
            CAPTURE_RETRY_LIMIT,
            CAPTURE_RETRY_GRACE
        ));
        assert!(capture_source_gave_up(
            CAPTURE_RETRY_LIMIT + 10,
            CAPTURE_RETRY_GRACE
        ));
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
