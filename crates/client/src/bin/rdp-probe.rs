//! Tiny direct-TCP RDP interoperability probe.

use std::{
    net::SocketAddr,
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use base64::Engine as _;
use rdp::{
    capture::CaptureConfig,
    client::{RdpClient, VideoEvent},
    host::{serve, HostConfig},
    protocol::{CaptureSource, ControlEvent, FileRequest, FileResponse, WhiteboardPoint},
    CodecId,
};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    let mut args = std::env::args().skip(1);
    let mode = args.next().context(
        "用法: rdp-probe host --bind 0.0.0.0:47123 --password <pw> [--source display:0|camera:0]\n\
         或者: rdp-probe client --addr <ip:port> --password <pw>",
    )?;
    match mode.as_str() {
        "host" => run_host(parse_options(args)).await,
        "client" => run_client(parse_options(args)).await,
        "file-bench" => run_file_bench(parse_options(args)).await,
        "codec-switch" => run_codec_switch(parse_options(args)).await,
        "-h" | "--help" | "help" => {
            println!(
                "rdp-probe host --bind 0.0.0.0:47123 --password <pw> \
                 [--source display:0|window:<id>|camera:<index>] [--codec h264] [--audio]\n\
                 rdp-probe client --addr <ip:port> --password <pw> [--timeout 15] \
                 [--expect-codec h264] [--verify-whiteboard] [--file-mb 64]\n\
                 rdp-probe file-bench --addr <ip:port> --password <pw> [--file-mb 64]\n\
                 rdp-probe codec-switch --addr <ip:port> --password <pw> [--timeout 15]"
            );
            Ok(())
        }
        other => anyhow::bail!("未知模式: {other}"),
    }
}

async fn run_host(options: std::collections::HashMap<String, String>) -> Result<()> {
    let bind = options
        .get("bind")
        .cloned()
        .unwrap_or_else(|| "127.0.0.1:47123".to_owned());
    let password = options
        .get("password")
        .cloned()
        .context("host 模式必须提供 --password")?;
    let shared_dir = options
        .get("shared-dir")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("taromesh-rdp-probe-shared"));
    std::fs::create_dir_all(&shared_dir)?;
    let listener = TcpListener::bind(&bind)
        .await
        .with_context(|| format!("监听 {bind} 失败"))?;
    let source = options
        .get("source")
        .map(|value| parse_source(value))
        .transpose()?
        .unwrap_or_default();
    let codec = options
        .get("codec")
        .map(|value| CodecId::parse(value).with_context(|| format!("未知编码: {value}")))
        .transpose()?
        .unwrap_or(CodecId::Jpeg);
    let capture = CaptureConfig {
        fps: 10,
        quality: 70,
        max_width: 1280,
        codec,
        source: Default::default(),
        geometry: Default::default(),
        ffmpeg_path: String::new(),
        ffmpeg_encoder: String::new(),
        vaapi_device: "/dev/dri/renderD128".to_owned(),
        audio_enabled: options.contains_key("audio"),
        audio_device: String::new(),
        whiteboard: Default::default(),
        ..Default::default()
    };
    capture.set_profile(rdp::capture::VideoProfile {
        max_width: capture.max_width,
        quality: capture.quality,
        fps: capture.fps,
    });
    capture.set_source(source);
    let config = HostConfig::new(password, &shared_dir, capture);
    println!(
        "RDP_HOST_READY addr={} source={:?} codec={:?} shared={}",
        listener.local_addr()?,
        source,
        codec,
        shared_dir.display()
    );
    serve(listener, config).await
}

async fn run_client(options: std::collections::HashMap<String, String>) -> Result<()> {
    let addr: SocketAddr = options
        .get("addr")
        .context("client 模式必须提供 --addr <ip:port>")?
        .parse()
        .context("--addr 不是合法的 ip:port")?;
    let password = options
        .get("password")
        .cloned()
        .context("client 模式必须提供 --password")?;
    let timeout = options
        .get("timeout")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(15);
    let expected_codec = options
        .get("expect-codec")
        .map(|value| CodecId::parse(value).with_context(|| format!("未知编码: {value}")))
        .transpose()?;
    let started = Instant::now();
    let mut client = RdpClient::connect(addr, &password)
        .await
        .with_context(|| format!("连接 {addr} 失败"))?;
    println!(
        "RDP_CONNECTED addr={addr} codec={:?} size={}x{} fps={} codecs={:?} displays={} windows={} cameras={} audio={} audio_rate={} whiteboard={}",
        client.info.codec,
        client.info.width,
        client.info.height,
        client.info.fps,
        client.info.codecs,
        client.info.displays.len(),
        client.info.windows.len(),
        client.info.cameras.len(),
        client.info.audio,
        client.info.audio_sample_rate,
        client.info.whiteboard.len()
    );

    let video_deadline = Instant::now() + Duration::from_secs(timeout);
    let mut frames = 0usize;
    let mut first_size = None;
    while Instant::now() < video_deadline && frames < 3 {
        let remaining = video_deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(remaining, client.video_rx.recv()).await {
            Ok(Some(VideoEvent::Packet(packet))) => {
                if packet.len() >= 24 && &packet[..4] == b"RFV1" {
                    let header = rdp::protocol::VideoHeader::decode(&packet[..24])?;
                    if let Some(expected) = expected_codec {
                        anyhow::ensure!(
                            header.codec == expected,
                            "期望编码 {expected:?}，实际收到 {:?}",
                            header.codec
                        );
                    }
                    first_size.get_or_insert((header.width, header.height));
                    frames += 1;
                    println!(
                        "RDP_VIDEO frame={} codec={:?} size={}x{} payload={}",
                        frames, header.codec, header.width, header.height, header.payload_len
                    );
                }
            }
            Ok(Some(VideoEvent::Error(message))) => anyhow::bail!("视频通道错误: {message}"),
            Ok(Some(VideoEvent::Closed)) | Ok(None) => break,
            Err(_) => break,
        }
    }
    anyhow::ensure!(frames > 0, "在 {timeout} 秒内没有收到视频帧");

    if let Some(audio) = client.audio_rx.as_mut() {
        match tokio::time::timeout(Duration::from_secs(3), audio.recv()).await {
            Ok(Some(packet)) if packet.len() >= 20 && &packet[..4] == b"RDA1" => {
                let header = rdp::AudioHeader::decode(&packet[..20])?;
                println!(
                    "RDP_AUDIO rate={} channels={} payload={}",
                    header.sample_rate, header.channels, header.payload_len
                );
            }
            _ => println!("RDP_AUDIO no packet (microphone may be silent/unavailable)"),
        }
    }

    let listing = client
        .file
        .request(FileRequest::List {
            path: String::new(),
        })
        .await
        .context("文件通道请求失败")?;
    match listing {
        FileResponse::Listing { entries, .. } => {
            println!("RDP_FILE entries={}", entries.len());
        }
        FileResponse::Error { message } => anyhow::bail!("文件通道错误: {message}"),
        other => anyhow::bail!("文件通道返回异常: {other:?}"),
    }

    if let Some(size_mb) = options
        .get("file-mb")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
    {
        let path = format!("probe-{}.bin", std::process::id());
        let total = size_mb.saturating_mul(1024 * 1024);
        let chunk = 2 * 1024 * 1024usize;
        let payload = vec![0x5au8; chunk];
        let started = Instant::now();
        let mut offset = 0u64;
        while offset < total {
            let len = usize::try_from((total - offset).min(chunk as u64)).unwrap_or(chunk);
            let data = base64::engine::general_purpose::STANDARD.encode(&payload[..len]);
            let response = client
                .file
                .request(FileRequest::Write {
                    path: path.clone(),
                    offset,
                    data,
                    truncate: offset == 0,
                })
                .await
                .context("文件上传失败")?;
            if let FileResponse::Error { message } = response {
                anyhow::bail!("文件上传错误: {message}");
            }
            offset += len as u64;
        }
        let upload_secs = started.elapsed().as_secs_f64().max(0.001);
        let started = Instant::now();
        let mut offset = 0u64;
        while offset < total {
            let response = client
                .file
                .request(FileRequest::Read {
                    path: path.clone(),
                    offset,
                    len: chunk as u32,
                })
                .await
                .context("文件下载失败")?;
            match response {
                FileResponse::Chunk { data, eof, .. } => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .context("下载块 base64 非法")?;
                    offset += bytes.len() as u64;
                    if eof || bytes.is_empty() {
                        break;
                    }
                }
                FileResponse::Error { message } => anyhow::bail!("文件下载错误: {message}"),
                other => anyhow::bail!("文件下载应答异常: {other:?}"),
            }
        }
        let download_secs = started.elapsed().as_secs_f64().max(0.001);
        let _ = client
            .file
            .request(FileRequest::Remove {
                path: path.clone(),
                recursive: false,
            })
            .await;
        println!(
            "RDP_FILE_TEST size_mb={size_mb} upload_mbps={:.2} download_mbps={:.2}",
            total as f64 / 1024.0 / 1024.0 / upload_secs,
            total as f64 / 1024.0 / 1024.0 / download_secs
        );
    }

    client.send(ControlEvent::WhiteboardVisible { visible: true })?;
    client.send(ControlEvent::WhiteboardStroke {
        color: 0xff3b30,
        width: 0.006,
        points: vec![
            WhiteboardPoint { x: 0.1, y: 0.5 },
            WhiteboardPoint { x: 0.9, y: 0.5 },
        ],
    })?;
    if options.contains_key("verify-whiteboard") {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let observer = RdpClient::connect(addr, &password)
            .await
            .context("白板校验连接失败")?;
        anyhow::ensure!(
            observer.info.whiteboard_visible && !observer.info.whiteboard.is_empty(),
            "新控制端没有恢复白板笔迹"
        );
        println!(
            "RDP_WHITEBOARD strokes={} visible={}",
            observer.info.whiteboard.len(),
            observer.info.whiteboard_visible
        );
    }
    client.send(ControlEvent::WhiteboardClear)?;
    client.send(ControlEvent::WhiteboardVisible { visible: false })?;
    println!(
        "RDP_INTEROP_OK elapsed_ms={} frames={} size={:?}",
        started.elapsed().as_millis(),
        frames,
        first_size
    );
    Ok(())
}

async fn run_file_bench(options: std::collections::HashMap<String, String>) -> Result<()> {
    use base64::Engine as _;
    use rdp::client::RdpClient;

    let addr: SocketAddr = options
        .get("addr")
        .context("file-bench 必须提供 --addr <ip:port>")?
        .parse()
        .context("--addr 不是合法的 ip:port")?;
    let password = options
        .get("password")
        .cloned()
        .context("file-bench 必须提供 --password")?;
    let size_mb = options
        .get("file-mb")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(64);
    let mut file = RdpClient::connect_file(addr, &password).await?;
    let path = format!("file-bench-{}.bin", std::process::id());
    let total = size_mb.saturating_mul(1024 * 1024);
    let chunk = rdp::file::MAX_FILE_CHUNK as usize;
    let payload = vec![0x5au8; chunk];
    let started = Instant::now();
    let mut offset = 0u64;
    while offset < total {
        let len = usize::try_from((total - offset).min(chunk as u64)).unwrap_or(chunk);
        let data = base64::engine::general_purpose::STANDARD.encode(&payload[..len]);
        let response = file
            .request(FileRequest::Write {
                path: path.clone(),
                offset,
                data,
                truncate: offset == 0,
            })
            .await
            .context("文件上传失败")?;
        if let FileResponse::Error { message } = response {
            anyhow::bail!("文件上传错误: {message}");
        }
        offset += len as u64;
    }
    let upload_secs = started.elapsed().as_secs_f64().max(0.001);
    let started = Instant::now();
    let mut offset = 0u64;
    while offset < total {
        let response = file
            .request(FileRequest::Read {
                path: path.clone(),
                offset,
                len: chunk as u32,
            })
            .await
            .context("文件下载失败")?;
        match response {
            FileResponse::Chunk { data, eof, .. } => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .context("下载块 base64 非法")?;
                offset += bytes.len() as u64;
                if eof || bytes.is_empty() {
                    break;
                }
            }
            FileResponse::Error { message } => anyhow::bail!("文件下载错误: {message}"),
            other => anyhow::bail!("文件下载应答异常: {other:?}"),
        }
    }
    let download_secs = started.elapsed().as_secs_f64().max(0.001);
    let _ = file
        .request(FileRequest::Remove {
            path,
            recursive: false,
        })
        .await;
    println!(
        "RDP_FILE_TEST size_mb={size_mb} upload_mbps={:.2} download_mbps={:.2} chunk_kb={}",
        total as f64 / 1024.0 / 1024.0 / upload_secs,
        total as f64 / 1024.0 / 1024.0 / download_secs,
        chunk / 1024
    );
    Ok(())
}

fn parse_options(args: impl Iterator<Item = String>) -> std::collections::HashMap<String, String> {
    let mut options = std::collections::HashMap::new();
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        if !arg.starts_with("--") {
            continue;
        }
        let name = arg.trim_start_matches("--").to_owned();
        if matches!(name.as_str(), "audio" | "verify-whiteboard") {
            options.insert(name, "1".to_owned());
            continue;
        }
        if let Some(value) = args.peek() {
            if !value.starts_with("--") {
                options.insert(name, args.next().unwrap_or_default());
                continue;
            }
        }
        eprintln!("警告: 参数 --{name} 没有值");
    }
    options
}

fn parse_source(value: &str) -> Result<CaptureSource> {
    if let Some(index) = value.strip_prefix("display:") {
        return Ok(CaptureSource::Display {
            index: index.parse().context("display 索引非法")?,
        });
    }
    if let Some(id) = value.strip_prefix("window:") {
        return Ok(CaptureSource::Window {
            id: id.parse().context("window id 非法")?,
        });
    }
    if let Some(index) = value.strip_prefix("camera:") {
        return Ok(CaptureSource::Camera {
            index: index.parse().context("camera 索引非法")?,
        });
    }
    anyhow::bail!("--source 必须是 display:N / window:ID / camera:N")
}

/// 在线验证「自动 / JPEG / H.264」三档手动切换：逐档发 `set_codec` 并观察
/// 被控端实际下发的编码是否随之改变（自动档要求回到被控端自己的选择）。
async fn run_codec_switch(options: std::collections::HashMap<String, String>) -> Result<()> {
    use rdp::client::RdpClient;

    let addr: SocketAddr = options
        .get("addr")
        .context("codec-switch 必须提供 --addr <ip:port>")?
        .parse()
        .context("--addr 不是合法的 ip:port")?;
    let password = options
        .get("password")
        .cloned()
        .context("codec-switch 必须提供 --password")?;
    let timeout = options
        .get("timeout")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(10);

    let mut client = RdpClient::connect(addr, &password).await?;
    println!(
        "RDP_CODEC_START addr={addr} codecs={:?} initial={:?}",
        client.info.codecs, client.info.codec
    );
    let supports_h264 = client
        .info
        .codecs
        .iter()
        .any(|codec| *codec == CodecId::H264);
    // 顺序即产品交互顺序：自动 → JPEG → H.264 → 自动。
    let mut steps: Vec<(&str, Option<CodecId>)> =
        vec![("auto", None), ("jpeg", Some(CodecId::Jpeg))];
    if supports_h264 {
        steps.push(("h264", Some(CodecId::H264)));
    } else {
        println!("RDP_CODEC_SKIP h264 (被控端未上报 H.264 编码能力)");
    }
    steps.push(("auto", None));

    let mut failures = Vec::new();
    for (name, expected) in steps {
        client.send(ControlEvent::SetCodec {
            codec: name.to_owned(),
        })?;
        let deadline = Instant::now() + Duration::from_secs(timeout);
        let mut observed = None;
        let mut seen: Vec<String> = Vec::new();
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(remaining, client.video_rx.recv()).await {
                Ok(Some(VideoEvent::Packet(packet))) => {
                    if packet.len() >= 24 && &packet[..4] == b"RFV1" {
                        let header = rdp::protocol::VideoHeader::decode(&packet[..24])?;
                        seen.push(format!("{:?}", header.codec));
                        // 自动档 = 被控端自选，只要求能出帧；锁定档必须命中。
                        if expected.is_none() || header.codec == expected.unwrap() {
                            observed = Some(header.codec);
                            break;
                        }
                    }
                }
                Ok(Some(VideoEvent::Error(message))) => anyhow::bail!("视频通道错误: {message}"),
                Ok(Some(VideoEvent::Closed)) | Ok(None) => break,
                Err(_) => break,
            }
        }
        match observed {
            Some(codec) => {
                let want = expected.map(|codec| format!("{codec:?}"));
                println!(
                    "RDP_CODEC_SWITCH want={name} expected={} observed={codec:?} ok=true seen={seen:?}",
                    want.unwrap_or_else(|| "auto".to_owned())
                );
                if let Some(expected) = expected {
                    if codec != expected {
                        failures.push(format!("{name}: 期望 {expected:?} 实际 {codec:?}"));
                    }
                }
            }
            None => {
                println!("RDP_CODEC_SWITCH want={name} observed=none ok=false seen={seen:?}");
                failures.push(format!("{name}: {timeout} 秒内没有收到匹配编码的视频帧"));
            }
        }
    }
    anyhow::ensure!(
        failures.is_empty(),
        "编码切换校验失败: {}",
        failures.join("；")
    );
    println!("RDP_CODEC_OK steps={}", if supports_h264 { 4 } else { 3 });
    Ok(())
}
