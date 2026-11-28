//! Camera discovery and capture through the external FFmpeg sidecar.

use std::{
    io::{self, Read},
    process::{Child, ChildStdout, Command, Stdio},
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

use crate::protocol::CameraInfo;

/// Normalized camera frame size. FFmpeg preserves aspect ratio and pads.
pub const CAMERA_WIDTH: u32 = 640;
pub const CAMERA_HEIGHT: u32 = 480;

#[derive(Debug, Clone)]
struct CameraDevice {
    info: CameraInfo,
    input: CameraInput,
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // one variant is only constructed on its target platform
enum CameraInput {
    Dshow(String),
    V4l2(String),
    Avfoundation(u32),
}

struct CacheEntry {
    key: String,
    at: Instant,
    devices: Vec<CameraDevice>,
}

static CACHE: OnceLock<Mutex<Option<CacheEntry>>> = OnceLock::new();

fn configured_path(configured: &str) -> String {
    crate::ffmpeg::FfmpegEncoder::ffmpeg_path(configured)
}

/// Advertised cameras for the GUI. The list is cached briefly because the
pub fn list(ffmpeg_path: &str) -> Vec<CameraInfo> {
    devices(ffmpeg_path)
        .into_iter()
        .map(|device| device.info)
        .collect()
}

fn devices(ffmpeg_path: &str) -> Vec<CameraDevice> {
    let key = configured_path(ffmpeg_path);
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(cache) = cache.lock() {
        if let Some(entry) = cache.as_ref() {
            if entry.key == key && entry.at.elapsed() < Duration::from_secs(15) {
                return entry.devices.clone();
            }
        }
    }
    let found = probe(&key);
    if let Ok(mut cache) = cache.lock() {
        *cache = Some(CacheEntry {
            key,
            at: Instant::now(),
            devices: found.clone(),
        });
    }
    found
}

fn find(ffmpeg_path: &str, index: usize) -> Option<CameraDevice> {
    devices(ffmpeg_path)
        .into_iter()
        .find(|device| device.info.index == index)
}

/// A running FFmpeg camera reader. Frames are `CAMERA_WIDTH * CAMERA_HEIGHT * 4`
pub struct CameraCapturer {
    child: Child,
    stdout: ChildStdout,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl CameraCapturer {
    pub fn new(index: usize, ffmpeg_path: &str, fps: u32) -> io::Result<Self> {
        let device = find(ffmpeg_path, index).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("摄像头 {index} 不存在"))
        })?;
        let path = configured_path(ffmpeg_path);
        let mut command = Command::new(&path);
        command.arg("-hide_banner").arg("-loglevel").arg("warning");
        match device.input {
            CameraInput::Dshow(input) => {
                command
                    .args(["-f", "dshow", "-rtbufsize", "16M", "-i"])
                    .arg(format!("video={input}"));
            }
            CameraInput::V4l2(path) => {
                command.args(["-f", "v4l2", "-i"]).arg(path);
            }
            CameraInput::Avfoundation(index) => {
                command
                    .args(["-f", "avfoundation", "-i"])
                    .arg(index.to_string());
            }
        }
        Self::spawn_command(command, CAMERA_WIDTH, CAMERA_HEIGHT, fps)
    }

    /// Add the common rawvideo output options and start reading.
    fn spawn_command(mut command: Command, width: u32, height: u32, fps: u32) -> io::Result<Self> {
        let filter = format!(
            "scale={width}:{height}:force_original_aspect_ratio=decrease,\
             pad={width}:{height}:(ow-iw)/2:(oh-ih)/2"
        );
        command
            .args(["-an", "-vf"])
            .arg(filter)
            .args(["-r", &fps.clamp(1, 30).to_string()])
            .args(["-pix_fmt", pixel_format()])
            .args(["-f", "rawvideo", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("FFmpeg 摄像头 stdout 不可用"))?;
        if let Some(stderr) = child.stderr.take() {
            thread::spawn(move || {
                use std::io::{BufRead, BufReader};
                for line in BufReader::new(stderr).lines().map_while(|line| line.ok()) {
                    tracing::debug!(target: "rdp::camera", %line, "FFmpeg camera");
                }
            });
        }
        let pixels = vec![0u8; width as usize * height as usize * 4];
        Ok(Self {
            child,
            stdout,
            width,
            height,
            pixels,
        })
    }

    pub fn width(&self) -> usize {
        self.width as usize
    }

    pub fn height(&self) -> usize {
        self.height as usize
    }

    pub fn origin(&self) -> (i32, i32) {
        (0, 0)
    }

    pub fn capture(&mut self) -> io::Result<Vec<u8>> {
        self.stdout.read_exact(&mut self.pixels).map_err(|error| {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("读取摄像头帧失败: {error}"),
            )
        })?;
        Ok(self.pixels.clone())
    }
}

impl Drop for CameraCapturer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// macOS expects ARGB bytes in the display pipeline; other platforms BGRA.
#[cfg(target_os = "macos")]
fn pixel_format() -> &'static str {
    "argb"
}

#[cfg(not(target_os = "macos"))]
fn pixel_format() -> &'static str {
    "bgra"
}

#[cfg(windows)]
fn probe(path: &str) -> Vec<CameraDevice> {
    let output = Command::new(path)
        .args([
            "-hide_banner",
            "-loglevel",
            "info",
            "-list_devices",
            "true",
            "-f",
            "dshow",
            "-i",
            "dummy",
        ])
        .stdin(Stdio::null())
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    parse_dshow_devices(&String::from_utf8_lossy(&output.stderr))
}

#[cfg(target_os = "linux")]
fn probe(_path: &str) -> Vec<CameraDevice> {
    let mut nodes = std::fs::read_dir("/dev")
        .map(|entries| {
            entries
                .filter_map(|entry| {
                    let entry = entry.ok()?;
                    let name = entry.file_name();
                    let number = name.to_str()?.strip_prefix("video")?.parse::<u32>().ok()?;
                    Some((number, entry.path().to_string_lossy().into_owned()))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    nodes.sort_by_key(|(number, _)| *number);
    let mut out = Vec::new();
    for (number, path) in nodes {
        let name = std::fs::read_to_string(format!("/sys/class/video4linux/video{number}/name"))
            .ok()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("Camera {number}"));
        if name.to_ascii_lowercase().contains("metadata") {
            continue;
        }
        let index = out.len();
        out.push(CameraDevice {
            info: CameraInfo {
                index,
                name: format!("{name} (/dev/video{number})"),
            },
            input: CameraInput::V4l2(path),
        });
    }
    out
}

#[cfg(target_os = "macos")]
fn probe(path: &str) -> Vec<CameraDevice> {
    let output = Command::new(path)
        .args([
            "-hide_banner",
            "-f",
            "avfoundation",
            "-list_devices",
            "true",
            "-i",
            "",
        ])
        .stdin(Stdio::null())
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    parse_avfoundation_devices(&String::from_utf8_lossy(&output.stderr))
}

#[cfg(windows)]
fn parse_dshow_devices(text: &str) -> Vec<CameraDevice> {
    use std::collections::HashSet;

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut pending_name: Option<String> = None;
    let mut pending_alt: Option<String> = None;
    for line in text.lines() {
        if line.contains("(video)") {
            if let Some(name) = pending_name.take() {
                push_dshow(&mut out, &mut seen, name, pending_alt.take());
            }
            pending_name = quoted(line);
        } else if line.contains("Alternative name") && pending_name.is_some() {
            pending_alt = quoted(line);
        }
    }
    if let Some(name) = pending_name.take() {
        push_dshow(&mut out, &mut seen, name, pending_alt.take());
    }
    out
}

#[cfg(windows)]
fn push_dshow(
    out: &mut Vec<CameraDevice>,
    seen: &mut std::collections::HashSet<String>,
    name: String,
    _alternative: Option<String>,
) {
    // Friendly names are what FFmpeg's DirectShow input expects for
    let name = name.trim().to_owned();
    if name.is_empty() || !seen.insert(name.clone()) {
        return;
    }
    let index = out.len();
    out.push(CameraDevice {
        info: CameraInfo {
            index,
            name: name.clone(),
        },
        input: CameraInput::Dshow(name),
    });
}

#[cfg(windows)]
fn quoted(line: &str) -> Option<String> {
    let start = line.find('"')?;
    let rest = &line[start + 1..];
    let end = rest.find('"')?;
    let value = rest[..end].trim();
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(target_os = "macos")]
fn parse_avfoundation_devices(text: &str) -> Vec<CameraDevice> {
    let mut in_video = false;
    let mut out = Vec::new();
    for line in text.lines() {
        if line.contains("AVFoundation video devices:") {
            in_video = true;
            continue;
        }
        if line.contains("AVFoundation audio devices:") {
            break;
        }
        if !in_video {
            continue;
        }
        let Some(open) = line.rfind('[') else {
            continue;
        };
        let Some(close) = line[open..].find(']').map(|offset| open + offset) else {
            continue;
        };
        let Ok(device_index) = line[open + 1..close].trim().parse::<u32>() else {
            continue;
        };
        let name = line[close + 1..].trim();
        if name.is_empty() || name.to_ascii_lowercase().starts_with("capture screen") {
            continue;
        }
        let index = out.len();
        out.push(CameraDevice {
            info: CameraInfo {
                index,
                name: name.to_owned(),
            },
            input: CameraInput::Avfoundation(device_index),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ffmpeg_available() -> bool {
        Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    #[test]
    fn captures_a_normalized_bgra_frame_from_lavfi() {
        if !ffmpeg_available() {
            return;
        }
        let mut command = Command::new("ffmpeg");
        command.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=64x48:rate=10",
        ]);
        let mut capturer =
            CameraCapturer::spawn_command(command, 64, 48, 10).expect("start fake camera");
        let frame = capturer.capture().expect("read frame");
        assert_eq!(frame.len(), 64 * 48 * 4);
    }

    #[cfg(windows)]
    #[test]
    fn parses_dshow_video_devices() {
        let text = r#"
[dshow @ 000] DirectShow video devices (some may be both video and audio devices)
[dshow @ 000]  "Integrated Camera" (video)
[dshow @ 000]    Alternative name "@device_pnp_\\?\usb#vid_1234"
[dshow @ 000]  "OBS Virtual Camera" (video)
[dshow @ 000] DirectShow audio devices
[dshow @ 000]  "Microphone" (audio)
"#;
        let devices = parse_dshow_devices(text);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].info.name, "Integrated Camera");
        assert!(matches!(
            &devices[0].input,
            CameraInput::Dshow(value) if value == "Integrated Camera"
        ));
        assert_eq!(devices[1].info.name, "OBS Virtual Camera");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn parses_avfoundation_video_devices() {
        let text = r#"
[AVFoundation indev @ 0x1] AVFoundation video devices:
[AVFoundation indev @ 0x1] [0] FaceTime HD Camera
[AVFoundation indev @ 0x1] [1] Capture screen 0
[AVFoundation indev @ 0x1] AVFoundation audio devices:
[AVFoundation indev @ 0x1] [0] MacBook Microphone
"#;
        let devices = parse_avfoundation_devices(text);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].info.name, "FaceTime HD Camera");
        assert!(matches!(devices[0].input, CameraInput::Avfoundation(0)));
    }
}
