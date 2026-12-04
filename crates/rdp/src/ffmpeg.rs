//! FFmpeg sidecar encoder.

use std::{
    collections::HashMap,
    io::{Read, Write},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        mpsc::{self, Receiver, TryRecvError},
        Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

use crate::protocol::CodecId;

/// Resolved `ffmpeg` executable when the config leaves `ffmpeg_path` empty.
static FFMPEG_DEFAULT: OnceLock<String> = OnceLock::new();

fn discover_ffmpeg() -> String {
    if command_works("ffmpeg") {
        return "ffmpeg".to_owned();
    }
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        for root in [
            std::env::var_os("ProgramFiles").map(std::path::PathBuf::from),
            std::env::var_os("ProgramFiles(x86)").map(std::path::PathBuf::from),
            Some(std::path::PathBuf::from(r"C:\ffmpeg")),
            Some(std::path::PathBuf::from(r"C:\ProgramData\chocolatey\bin")),
        ]
        .into_iter()
        .flatten()
        {
            candidates.push(root.join("bin").join("ffmpeg.exe"));
            candidates.push(root.join("ffmpeg.exe"));
        }
        if let Ok(users) = std::fs::read_dir(r"C:\Users") {
            for user in users.flatten() {
                let home = user.path();
                candidates.push(home.join(r"scoop\shims\ffmpeg.exe"));
                let packages = home.join(r"AppData\Local\Microsoft\WinGet\Packages");
                if let Ok(packages) = std::fs::read_dir(packages) {
                    for package in packages.flatten() {
                        if !package
                            .file_name()
                            .to_string_lossy()
                            .starts_with("Gyan.FFmpeg")
                        {
                            continue;
                        }
                        if let Ok(versions) = std::fs::read_dir(package.path()) {
                            for version in versions.flatten() {
                                candidates.push(version.path().join(r"bin\ffmpeg.exe"));
                            }
                        }
                    }
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        for path in [
            "/usr/bin/ffmpeg",
            "/usr/local/bin/ffmpeg",
            "/snap/bin/ffmpeg",
            "/opt/homebrew/bin/ffmpeg",
        ] {
            candidates.push(std::path::PathBuf::from(path));
        }
    }
    for candidate in candidates {
        if candidate.is_file() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    "ffmpeg".to_owned()
}

fn command_works(program: &str) -> bool {
    Command::new(program)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[derive(Debug, Clone)]
pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub keyframe: bool,
}

pub struct FfmpegEncoder {
    child: Child,
    stdin: ChildStdin,
    packets: Receiver<EncodedFrame>,
    pub codec: CodecId,
}

impl FfmpegEncoder {
    /// Resolve the executable from `[Rdp] ffmpeg_path`; empty means PATH.
    pub fn ffmpeg_path(configured: &str) -> String {
        let value = configured.trim();
        if value.is_empty() {
            FFMPEG_DEFAULT.get_or_init(discover_ffmpeg).clone()
        } else {
            value.to_owned()
        }
    }

    /// Pick the first encoder that can actually initialize on this machine.
    pub fn choose_encoder(
        codec: CodecId,
        ffmpeg_path: &str,
        hint: &str,
        vaapi_device: &str,
    ) -> Option<String> {
        let path = Self::ffmpeg_path(ffmpeg_path);
        let hint = hint.trim();
        let mut candidates = Vec::new();
        if !hint.is_empty() {
            candidates.push(hint.to_owned());
        }
        candidates.extend(encoders_for(codec));
        candidates.dedup();
        for encoder in candidates {
            if encoder_works(&path, &encoder, codec, vaapi_device) {
                tracing::info!(%encoder, ?codec, "FFmpeg 编码器已选择");
                return Some(encoder);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        codec: CodecId,
        ffmpeg_path: &str,
        encoder: &str,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        vaapi_device: &str,
    ) -> Result<Self> {
        let path = Self::ffmpeg_path(ffmpeg_path);
        let mut command = Command::new(&path);
        command
            .arg("-hide_banner")
            .arg("-loglevel")
            .arg("warning")
            .arg("-f")
            .arg("rawvideo")
            .arg("-pix_fmt")
            .arg("rgb24")
            .arg("-s")
            .arg(format!("{width}x{height}"))
            .arg("-r")
            .arg(fps.clamp(1, 60).to_string())
            .arg("-i")
            .arg("pipe:0")
            .arg("-an")
            .arg("-g")
            .arg("1")
            .arg("-bf")
            .arg("0");
        if encoder.ends_with("_vaapi") {
            command
                .arg("-vaapi_device")
                .arg(vaapi_device)
                .arg("-vf")
                .arg("format=nv12,hwupload");
        }
        command.arg("-c:v").arg(encoder);
        apply_encoder_options(&mut command, encoder, bitrate_kbps);
        // RGB input makes libx264 default to High 4:4:4, which WebCodecs
        if !encoder.ends_with("_vaapi") {
            command.args(["-pix_fmt", "yuv420p"]);
        }
        match codec {
            CodecId::H264 => {
                command
                    .arg("-f")
                    .arg("h264")
                    .arg("-bsf:v")
                    .arg("h264_metadata=aud=insert");
            }
            CodecId::H265 => {
                command
                    .arg("-f")
                    .arg("hevc")
                    .arg("-bsf:v")
                    .arg("hevc_metadata=aud=insert");
            }
            CodecId::Vp8 | CodecId::Vp9 | CodecId::Av1 => {
                command.arg("-f").arg("ivf");
            }
            CodecId::Jpeg | CodecId::Auto => anyhow::bail!("JPEG 由内置编码器处理"),
        }
        command
            .arg("-flush_packets")
            .arg("1")
            .arg("pipe:1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .with_context(|| format!("启动 FFmpeg 失败: {path}"))?;
        let stdin = child.stdin.take().context("FFmpeg stdin 不可用")?;
        let stdout = child.stdout.take().context("FFmpeg stdout 不可用")?;
        let stderr = child.stderr.take();
        if let Some(stderr) = stderr {
            thread::spawn(move || {
                use std::io::{BufRead, BufReader};
                for line in BufReader::new(stderr).lines().map_while(|line| line.ok()) {
                    tracing::debug!(target: "rdp::ffmpeg", %line, "FFmpeg");
                }
            });
        }
        let (tx, packets) = mpsc::channel();
        thread::Builder::new()
            .name("taromesh-rdp-ffmpeg-read".to_owned())
            .spawn(move || {
                if let Err(error) = read_packets(codec, stdout, tx) {
                    tracing::debug!(%error, "FFmpeg 输出读取结束");
                }
            })?;
        Ok(Self {
            child,
            stdin,
            packets,
            codec,
        })
    }

    pub fn write_frame(&mut self, rgb: &[u8]) -> Result<()> {
        self.stdin
            .write_all(rgb)
            .context("写入 FFmpeg 原始帧失败")?;
        self.stdin.flush().ok();
        Ok(())
    }

    pub fn packets(&self) -> impl Iterator<Item = EncodedFrame> + '_ {
        std::iter::from_fn(|| match self.packets.try_recv() {
            Ok(packet) => Some(packet),
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => None,
        })
    }
}

impl Drop for FfmpegEncoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn encoders_for(codec: CodecId) -> Vec<String> {
    match codec {
        CodecId::H264 => [
            "h264_nvenc",
            "h264_qsv",
            "h264_amf",
            "h264_vaapi",
            "libx264",
            // Media Foundation last: some builds emit access units without
            "h264_mf",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        CodecId::H265 => [
            "hevc_nvenc",
            "hevc_qsv",
            "hevc_amf",
            "hevc_vaapi",
            "libx265",
            "hevc_mf",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        CodecId::Vp8 => ["vp8_vaapi", "libvpx"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        CodecId::Vp9 => ["vp9_qsv", "vp9_vaapi", "libvpx-vp9"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        CodecId::Av1 => [
            "av1_nvenc",
            "av1_qsv",
            "av1_amf",
            "av1_vaapi",
            "libaom-av1",
            "libsvtav1",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        CodecId::Jpeg | CodecId::Auto => Vec::new(),
    }
}

fn apply_encoder_options(command: &mut Command, encoder: &str, bitrate_kbps: u32) {
    let kbps = bitrate_kbps.clamp(300, 50_000);
    let bitrate = format!("{kbps}k");
    let maxrate = bitrate.clone();
    let bufsize = format!("{}k", kbps.saturating_mul(2));
    if encoder.contains("nvenc") {
        command.args([
            "-preset",
            "p1",
            "-tune",
            "ull",
            "-rc",
            "cbr",
            "-b:v",
            bitrate.as_str(),
            "-maxrate",
            maxrate.as_str(),
            "-bufsize",
            bufsize.as_str(),
        ]);
    } else if encoder.contains("qsv") {
        command.args([
            "-preset",
            "veryfast",
            "-b:v",
            bitrate.as_str(),
            "-maxrate",
            maxrate.as_str(),
        ]);
    } else if encoder.contains("amf") {
        command.args(["-quality", "speed", "-b:v", bitrate.as_str()]);
    } else if encoder.contains("mf") {
        command.args(["-b:v", bitrate.as_str()]);
    } else if encoder == "libx264" || encoder == "libx265" {
        command.args([
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-b:v",
            bitrate.as_str(),
        ]);
        if encoder == "libx265" {
            command.args(["-x265-params", "log-level=error"]);
        }
    } else if encoder == "libvpx" {
        command.args([
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
            "-b:v",
            bitrate.as_str(),
            "-qmin",
            "10",
            "-qmax",
            "42",
        ]);
    } else if encoder == "libvpx-vp9" {
        command.args([
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
            "-row-mt",
            "1",
            "-lag-in-frames",
            "0",
            "-auto-alt-ref",
            "0",
            "-frame-parallel",
            "1",
            "-b:v",
            bitrate.as_str(),
        ]);
    } else if encoder == "libsvtav1" {
        command.args(["-preset", "12", "-crf", "42", "-g", "1", "-b:v", "0"]);
    } else if encoder == "libaom-av1" {
        command.args([
            "-usage",
            "realtime",
            "-cpu-used",
            "8",
            "-row-mt",
            "1",
            "-lag-in-frames",
            "0",
            "-b:v",
            bitrate.as_str(),
        ]);
    } else if encoder.contains("av1") {
        command.args(["-b:v", bitrate.as_str()]);
    }
}

fn encoder_works(path: &str, encoder: &str, codec: CodecId, vaapi_device: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let key = format!("{path}|{encoder}|{codec:?}|{vaapi_device}");
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(value) = cache.lock().ok().and_then(|cache| cache.get(&key).copied()) {
        return value;
    }
    let mut command = Command::new(path);
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=c=black:s=64x64:r=1",
        "-frames:v",
        "1",
    ]);
    if encoder.ends_with("_vaapi") {
        command
            .arg("-vaapi_device")
            .arg(vaapi_device)
            .arg("-vf")
            .arg("format=nv12,hwupload");
    }
    command.args(["-c:v", encoder, "-f", "null", "-"]);
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let ok = command
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if let Ok(mut cache) = cache.lock() {
        cache.insert(key, ok);
    }
    ok
}

fn read_packets(
    codec: CodecId,
    mut stdout: impl Read,
    tx: mpsc::Sender<EncodedFrame>,
) -> Result<()> {
    match codec {
        CodecId::H264 => read_annexb(&mut stdout, &tx, false),
        CodecId::H265 => read_annexb(&mut stdout, &tx, true),
        CodecId::Vp8 | CodecId::Vp9 | CodecId::Av1 => read_ivf(&mut stdout, &tx),
        CodecId::Jpeg | CodecId::Auto => Ok(()),
    }
}

fn read_ivf(mut reader: impl Read, tx: &mpsc::Sender<EncodedFrame>) -> Result<()> {
    let mut header = [0u8; 32];
    reader.read_exact(&mut header).context("读取 IVF 头失败")?;
    loop {
        let mut frame_header = [0u8; 12];
        if reader.read_exact(&mut frame_header).is_err() {
            break;
        }
        let size = u32::from_le_bytes(frame_header[0..4].try_into().expect("4 bytes")) as usize;
        if size == 0 || size > crate::protocol::MAX_VIDEO_PACKET {
            break;
        }
        let mut data = vec![0u8; size];
        if reader.read_exact(&mut data).is_err() {
            break;
        }
        if tx
            .send(EncodedFrame {
                data,
                keyframe: true,
            })
            .is_err()
        {
            break;
        }
    }
    Ok(())
}

fn read_annexb(mut reader: impl Read, tx: &mpsc::Sender<EncodedFrame>, hevc: bool) -> Result<()> {
    let mut buffer = Vec::with_capacity(256 * 1024);
    let mut chunk = [0u8; 64 * 1024];
    let mut announced = false;
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => break,
        };
        buffer.extend_from_slice(&chunk[..read]);
        while let Some(cut) = next_access_unit(&buffer, hevc) {
            let data: Vec<u8> = buffer.drain(..cut).collect();
            if !announced {
                tracing::info!(bytes = data.len(), hevc, "FFmpeg 首个访问单元已输出");
                announced = true;
            }
            if !data.is_empty()
                && tx
                    .send(EncodedFrame {
                        data,
                        keyframe: true,
                    })
                    .is_err()
            {
                return Ok(());
            }
        }
        if buffer.len() > crate::protocol::MAX_VIDEO_PACKET {
            buffer.clear();
        }
    }
    if !buffer.is_empty() {
        let _ = tx.send(EncodedFrame {
            data: buffer,
            keyframe: true,
        });
    }
    Ok(())
}

/// Find the byte offset where the **second** AUD begins. Everything before it
fn next_access_unit(buffer: &[u8], hevc: bool) -> Option<usize> {
    let auds: Vec<usize> = start_codes(buffer)
        .into_iter()
        .filter(|(_, header)| {
            let Some(&byte) = buffer.get(*header) else {
                return false;
            };
            if hevc {
                (byte >> 1) & 0x3f == 35
            } else {
                byte & 0x1f == 9
            }
        })
        .map(|(start, _)| start)
        .collect();
    auds.get(1).copied()
}

fn start_codes(buffer: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut index = 0;
    while index + 3 <= buffer.len() {
        if buffer[index] == 0 && buffer[index + 1] == 0 {
            if buffer[index + 2] == 1 {
                out.push((index, index + 3));
                index += 3;
                continue;
            }
            if index + 4 <= buffer.len() && buffer[index + 2] == 0 && buffer[index + 3] == 1 {
                out.push((index, index + 4));
                index += 4;
                continue;
            }
        }
        index += 1;
    }
    out
}

/// Wait for the first packet, mainly for tests/diagnostics.
pub fn wait_first_packet(encoder: &FfmpegEncoder, timeout: Duration) -> Option<EncodedFrame> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(packet) = encoder.packets().next() {
            return Some(packet);
        }
        thread::sleep(Duration::from_millis(10));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ffmpeg_installed() -> bool {
        Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    #[test]
    fn selects_a_working_h264_encoder_when_ffmpeg_exists() {
        if !ffmpeg_installed() {
            return;
        }
        let encoder = FfmpegEncoder::choose_encoder(CodecId::H264, "", "", "");
        assert!(encoder.is_some(), "FFmpeg 应至少有一个可用的 H.264 编码器");
    }

    #[test]
    fn encodes_vp8_ivf_packet_when_ffmpeg_exists() {
        if !ffmpeg_installed() {
            return;
        }
        let Some(encoder) = FfmpegEncoder::choose_encoder(CodecId::Vp8, "", "", "") else {
            return;
        };
        let mut encoder =
            FfmpegEncoder::spawn(CodecId::Vp8, "", &encoder, 64, 64, 5, 2500, "").expect("spawn");
        encoder.write_frame(&vec![0u8; 64 * 64 * 3]).expect("write");
        assert!(
            wait_first_packet(&encoder, Duration::from_secs(5)).is_some(),
            "应产生一个 VP8 帧"
        );
    }
}
