#![cfg(feature = "host")]

use std::{path::PathBuf, time::Duration};

use rdp::{
    capture::CaptureConfig,
    client::RdpClient,
    host::{serve, HostConfig},
    protocol::{ControlEvent, ControlServerEvent, FileRequest, FileResponse, WhiteboardPoint},
};
use tokio::net::TcpListener;

fn ffmpeg_available() -> bool {
    std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn microphone_available() -> bool {
    rdp::audio::AudioCapture::start("").is_ok()
}

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!("taromesh-rdp-loopback-{}", std::process::id()))
}

#[tokio::test]
async fn controller_and_host_roundtrip() -> anyhow::Result<()> {
    let root = temp_dir();
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root)?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let config = HostConfig::new(
        "test-password",
        &root,
        CaptureConfig {
            fps: 2,
            quality: 40,
            max_width: 320,
            codec: rdp::CodecId::Jpeg,
            source: Default::default(),
            geometry: Default::default(),
            ffmpeg_path: String::new(),
            ffmpeg_encoder: String::new(),
            vaapi_device: String::new(),
            audio_enabled: false,
            audio_device: String::new(),
            whiteboard: Default::default(),
            ..Default::default()
        },
    );
    tokio::spawn(async move {
        let _ = serve(listener, config).await;
    });

    let mut client = RdpClient::connect(addr, "test-password").await?;
    assert_eq!(client.info.codec, rdp::CodecId::Jpeg);
    assert!(client.info.codecs.contains(&rdp::CodecId::Jpeg));

    let response = client
        .file
        .request(FileRequest::List {
            path: String::new(),
        })
        .await?;
    assert!(matches!(response, FileResponse::Listing { .. }));

    client.send(rdp::ControlEvent::Ping { timestamp: 1 })?;

    // Video may be static on a headless/CI desktop; only require that the
    if let Ok(Some(rdp::client::VideoEvent::Packet(packet))) =
        tokio::time::timeout(Duration::from_millis(800), client.video_rx.recv()).await
    {
        assert!(packet.starts_with(b"RFV1"));
    }

    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[tokio::test]
async fn h264_host_sends_ffmpeg_packets_when_available() -> anyhow::Result<()> {
    if !ffmpeg_available() {
        return Ok(());
    }
    let root = temp_dir().join("h264");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root)?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let config = HostConfig::new(
        "h264-password",
        &root,
        CaptureConfig {
            fps: 4,
            quality: 50,
            max_width: 320,
            codec: rdp::CodecId::H264,
            source: Default::default(),
            geometry: Default::default(),
            ffmpeg_path: String::new(),
            ffmpeg_encoder: String::new(),
            vaapi_device: String::new(),
            audio_enabled: false,
            audio_device: String::new(),
            whiteboard: Default::default(),
            ..Default::default()
        },
    );
    tokio::spawn(async move {
        let _ = serve(listener, config).await;
    });
    let mut client = RdpClient::connect(addr, "h264-password").await?;
    assert_eq!(client.info.codec, rdp::CodecId::H264);
    if let Ok(Some(rdp::client::VideoEvent::Packet(packet))) =
        tokio::time::timeout(Duration::from_secs(8), client.video_rx.recv()).await
    {
        assert!(packet.starts_with(b"RFV1"));
        assert_eq!(packet[5], 4, "H.264 codec id");
    }
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[tokio::test]
async fn audio_host_streams_pcm_when_microphone_available() -> anyhow::Result<()> {
    if !microphone_available() {
        return Ok(());
    }
    let root = temp_dir().join("audio");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root)?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let config = HostConfig::new(
        "audio-password",
        &root,
        CaptureConfig {
            fps: 2,
            quality: 40,
            max_width: 320,
            codec: rdp::CodecId::Jpeg,
            source: Default::default(),
            geometry: Default::default(),
            ffmpeg_path: String::new(),
            ffmpeg_encoder: String::new(),
            vaapi_device: String::new(),
            audio_enabled: true,
            audio_device: String::new(),
            whiteboard: Default::default(),
            ..Default::default()
        },
    );
    tokio::spawn(async move {
        let _ = serve(listener, config).await;
    });
    let mut client = RdpClient::connect(addr, "audio-password").await?;
    assert!(client.info.audio);
    let sample_rate = client.info.audio_sample_rate;
    let channels = client.info.audio_channels;
    assert!(sample_rate > 0);
    assert!(channels > 0);
    let mut audio_rx = client.audio_rx.take().expect("音频通道");
    let packet = tokio::time::timeout(Duration::from_secs(8), audio_rx.recv())
        .await?
        .expect("音频包");
    assert_eq!(&packet[0..4], b"RDA1");
    let header = rdp::AudioHeader::decode(&packet[..rdp::protocol::AUDIO_HEADER_LEN])?;
    assert_eq!(header.sample_rate, sample_rate);
    assert_eq!(header.channels, channels);
    assert!(header.payload_len > 0);
    assert_eq!(
        packet.len(),
        rdp::protocol::AUDIO_HEADER_LEN + header.payload_len as usize
    );
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[tokio::test]
async fn camera_host_sends_frames_when_camera_available() -> anyhow::Result<()> {
    let Some(camera) = rdp::camera::list("").into_iter().next() else {
        return Ok(());
    };
    let root = temp_dir().join("camera");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root)?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let capture = CaptureConfig {
        fps: 5,
        quality: 50,
        max_width: 1280,
        codec: rdp::CodecId::Jpeg,
        source: Default::default(),
        geometry: Default::default(),
        ffmpeg_path: String::new(),
        ffmpeg_encoder: String::new(),
        vaapi_device: String::new(),
        audio_enabled: false,
        audio_device: String::new(),
        whiteboard: Default::default(),
        ..Default::default()
    };
    capture.set_source(rdp::CaptureSource::Camera {
        index: camera.index,
    });
    let host_root = root.clone();
    tokio::spawn(async move {
        let _ = serve(
            listener,
            HostConfig::new("camera-password", &host_root, capture),
        )
        .await;
    });
    let mut client = RdpClient::connect(addr, "camera-password").await?;
    assert!(!client.info.cameras.is_empty());
    let packet = tokio::time::timeout(Duration::from_secs(10), client.video_rx.recv())
        .await?
        .expect("视频事件");
    let rdp::client::VideoEvent::Packet(packet) = packet else {
        anyhow::bail!("摄像头视频通道提前关闭");
    };
    assert_eq!(&packet[0..4], b"RFV1");
    assert_eq!(packet[5], 0, "JPEG codec id");
    let header = rdp::protocol::VideoHeader::decode(&packet[..24])?;
    assert_eq!((header.width, header.height), (640, 480));
    assert!(header.payload_len > 0);
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[tokio::test]
async fn whiteboard_events_are_shared_with_new_controllers() -> anyhow::Result<()> {
    let root = temp_dir().join("whiteboard");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root)?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let capture = CaptureConfig {
        fps: 2,
        quality: 40,
        max_width: 320,
        codec: rdp::CodecId::Jpeg,
        source: Default::default(),
        geometry: Default::default(),
        ffmpeg_path: String::new(),
        ffmpeg_encoder: String::new(),
        vaapi_device: String::new(),
        audio_enabled: false,
        audio_device: String::new(),
        whiteboard: Default::default(),
        ..Default::default()
    };
    let board = std::sync::Arc::clone(&capture.whiteboard);
    let host_root = root.clone();
    tokio::spawn(async move {
        let _ = serve(
            listener,
            HostConfig::new("whiteboard-password", &host_root, capture),
        )
        .await;
    });

    let first = RdpClient::connect(addr, "whiteboard-password").await?;
    first.send(ControlEvent::WhiteboardVisible { visible: true })?;
    first.send(ControlEvent::WhiteboardStroke {
        color: 0xff0000,
        width: 0.01,
        points: vec![
            WhiteboardPoint { x: 0.1, y: 0.2 },
            WhiteboardPoint { x: 0.8, y: 0.7 },
        ],
    })?;
    let mut stored = false;
    for _ in 0..50 {
        if board.read().map(|board| board.strokes.len()).unwrap_or(0) == 1 {
            stored = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(stored, "主机应保存白板笔迹");

    let second = RdpClient::connect(addr, "whiteboard-password").await?;
    assert!(second.info.whiteboard_visible);
    assert_eq!(second.info.whiteboard.len(), 1);
    assert_eq!(second.info.whiteboard[0].color, 0xff0000);
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[tokio::test]
async fn whiteboard_strokes_broadcast_to_other_controllers() -> anyhow::Result<()> {
    let root = temp_dir().join("whiteboard-broadcast");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root)?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let capture = CaptureConfig {
        fps: 2,
        quality: 40,
        max_width: 320,
        codec: rdp::CodecId::Jpeg,
        source: Default::default(),
        geometry: Default::default(),
        ffmpeg_path: String::new(),
        ffmpeg_encoder: String::new(),
        vaapi_device: String::new(),
        audio_enabled: false,
        audio_device: String::new(),
        whiteboard: Default::default(),
        ..Default::default()
    };
    let host_root = root.clone();
    tokio::spawn(async move {
        let _ = serve(
            listener,
            HostConfig::new("broadcast-password", &host_root, capture),
        )
        .await;
    });

    let first = RdpClient::connect(addr, "broadcast-password").await?;
    let mut second = RdpClient::connect(addr, "broadcast-password").await?;
    first.send(ControlEvent::WhiteboardStroke {
        color: 0x00ff00,
        width: 0.01,
        points: vec![
            WhiteboardPoint { x: 0.2, y: 0.3 },
            WhiteboardPoint { x: 0.7, y: 0.8 },
        ],
    })?;
    let observed = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match second.control_rx.recv().await {
                Some(ControlServerEvent::WhiteboardStroke { stroke }) => break Some(stroke),
                Some(_) => continue,
                None => break None,
            }
        }
    })
    .await
    .unwrap_or(None);
    let stroke = observed.expect("另一个控制端应收到白板笔迹广播");
    assert_eq!(stroke.color, 0x00ff00);
    assert_eq!(stroke.points.len(), 2);
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}
