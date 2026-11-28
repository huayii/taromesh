//! Bootstrap the built-in `_rdp` passive service.

use std::{
    path::PathBuf,
    sync::{Arc, OnceLock, RwLock},
};

static ACTIVE_WORKER_DEMAND: OnceLock<Arc<rdp::host::WorkerDemand>> = OnceLock::new();
/// Password shared with the Windows user-session worker monitor. The worker
static ACTIVE_WORKER_PASSWORD: OnceLock<Arc<RwLock<String>>> = OnceLock::new();
static ACTIVE_HOST_TRAFFIC: OnceLock<Arc<rdp::host::HostTraffic>> = OnceLock::new();

/// Demand/traffic counters of the Windows user-session worker, if active.
pub fn worker_demand() -> Option<Arc<rdp::host::WorkerDemand>> {
    ACTIVE_WORKER_DEMAND.get().cloned()
}

/// Byte counters of the in-process Linux/macOS `_rdp` host.
pub fn host_traffic() -> Option<Arc<rdp::host::HostTraffic>> {
    ACTIVE_HOST_TRAFFIC.get().cloned()
}

use anyhow::{Context, Result};
use rdp::capture::CaptureConfig;
use rdp::host::HostConfig;
use tokio::net::TcpListener;
use tracing::{info, warn};

use crate::{
    rdp::{session_worker, worker::WorkerConfig},
    service_manager::ServiceManager,
    storage::{service_state, Database, PassiveService},
};

pub const RDP_SERVICE_NAME: &str = "_rdp";
const RDP_LOCAL_ID: &str = "_rdp-local";

/// Password handle of the currently running host listener.
static ACTIVE_PASSWORD: OnceLock<Arc<RwLock<String>>> = OnceLock::new();

pub fn is_rdp_service(name: &str) -> bool {
    name.trim() == RDP_SERVICE_NAME
}

#[derive(Debug, Clone)]
pub struct RdpHostOutcome {
    pub enabled: bool,
    pub service_id: String,
    pub local_port: u16,
    pub password: String,
    pub shared_dir: PathBuf,
    pub restored: bool,
    pub codec: rdp::CodecId,
    pub worker: bool,
}

/// Start the host listener and ensure the `_rdp` service row exists.
pub async fn bootstrap(
    db: &Database,
    service_manager: &ServiceManager,
    enabled: bool,
    password: String,
    requested_port: u16,
    shared_dir: PathBuf,
    capture: CaptureConfig,
) -> Result<RdpHostOutcome> {
    if !enabled {
        // Remove a previously published row so the GUI does not advertise a
        if let Some(service) = db
            .list_passive_services()
            .await?
            .into_iter()
            .find(|service| is_rdp_service(&service.name))
        {
            let _ = db.delete_passive_service(&service.id).await;
            service_manager.reload_passive_services().await;
            info!(service_id = %service.id, "远程桌面已关闭，已移除 _rdp 被动服务");
        }
        return Ok(RdpHostOutcome {
            enabled: false,
            service_id: String::new(),
            local_port: 0,
            password,
            shared_dir,
            restored: false,
            codec: capture.effective_codec(),
            worker: false,
        });
    }

    let existing = db
        .list_passive_services()
        .await?
        .into_iter()
        .find(|service| is_rdp_service(&service.name));
    let restored = existing.is_some();

    let password = existing
        .as_ref()
        .map(|service| service.password.trim().to_owned())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            let value = password.trim().to_owned();
            (!value.is_empty()).then_some(value)
        })
        .unwrap_or_else(common::generate_service_password);

    // In a Windows service (Session 0) the capture/input host must run in the
    let worker = session_worker::should_monitor();
    let worker_upstream = if worker {
        let worker_config = WorkerConfig {
            port: 0,
            password: password.clone(),
            shared_dir: shared_dir.clone(),
            fps: capture.fps,
            quality: capture.quality,
            max_width: capture.max_width,
            bitrate_kbps: capture.bitrate_kbps,
            codec: capture.codec.as_str().to_owned(),
            ffmpeg_path: capture.ffmpeg_path.clone(),
            ffmpeg_encoder: capture.ffmpeg_encoder.clone(),
            vaapi_device: capture.vaapi_device.clone(),
            audio_enabled: capture.audio_enabled,
            audio_device: capture.audio_device.clone(),
        };
        let upstream = Arc::new(RwLock::new(None));
        let demand = Arc::new(rdp::host::WorkerDemand::default());
        let worker_password = Arc::new(RwLock::new(password.clone()));
        let _ = ACTIVE_WORKER_DEMAND.set(Arc::clone(&demand));
        let _ = ACTIVE_WORKER_PASSWORD.set(Arc::clone(&worker_password));
        tokio::spawn(session_worker::monitor(
            Arc::clone(&upstream),
            worker_config,
            worker_password,
            Arc::clone(&demand),
        ));
        Some((upstream, demand))
    } else {
        None
    };

    let listener = bind_listener(requested_port).await?;
    let local_port = listener.local_addr()?.port();
    let codec = capture.effective_codec();
    let exinfo = serde_json::json!({
        "kind": "rdp",
        "codec": codec.as_str(),
        "fps": capture.fps,
        "quality": capture.quality,
        "max_width": capture.max_width,
    })
    .to_string();

    let service = match existing {
        Some(mut service) => {
            service.proto = "tcp".to_owned();
            service.localaddr = "127.0.0.1".to_owned();
            service.localport = i64::from(local_port);
            service.password = password.clone();
            service.state = service_state::LISTENING.to_owned();
            service.exinfo = exinfo;
            db.update_passive_service(&service)
                .await?
                .with_context(|| "更新 _rdp 被动服务失败")?;
            service
        }
        None => {
            let service = PassiveService {
                id: RDP_LOCAL_ID.to_owned(),
                name: RDP_SERVICE_NAME.to_owned(),
                proto: "tcp".to_owned(),
                localaddr: "127.0.0.1".to_owned(),
                localport: i64::from(local_port),
                password: password.clone(),
                is_published: false,
                state: service_state::LISTENING.to_owned(),
                exinfo,
            };
            db.add_passive_service(&service).await?;
            service
        }
    };
    service_manager.reload_passive_services().await;

    let password_handle = Arc::new(RwLock::new(password.clone()));
    let _ = ACTIVE_PASSWORD.set(Arc::clone(&password_handle));
    let mut host_config = HostConfig::new(password.clone(), shared_dir.clone(), capture.clone());
    host_config.capture.set_profile(rdp::capture::VideoProfile {
        max_width: capture.max_width,
        quality: capture.quality,
        fps: capture.fps,
    });
    host_config.password = password_handle;
    if let Some((upstream, demand)) = worker_upstream {
        tokio::spawn(async move {
            if let Err(error) = rdp::host::serve_proxy_dynamic(listener, upstream, demand).await {
                warn!(%error, "远程桌面 _rdp 转发服务退出");
            }
        });
    } else {
        let traffic = Arc::new(rdp::host::HostTraffic::default());
        let _ = ACTIVE_HOST_TRAFFIC.set(Arc::clone(&traffic));
        host_config.traffic = traffic;
        tokio::spawn(async move {
            if let Err(error) = rdp::host::serve(listener, host_config).await {
                warn!(%error, "远程桌面 _rdp 服务退出");
            }
        });
    }

    info!(
        service_id = %service.id,
        port = local_port,
        restored,
        codec = codec.as_str(),
        shared_dir = %shared_dir.display(),
        "远程桌面 _rdp 服务已就绪"
    );
    Ok(RdpHostOutcome {
        enabled: true,
        service_id: service.id,
        local_port,
        password,
        shared_dir,
        restored,
        codec,
        worker,
    })
}

async fn bind_listener(requested: u16) -> Result<TcpListener> {
    match TcpListener::bind(("127.0.0.1", requested)).await {
        Ok(listener) => Ok(listener),
        Err(error) if requested != 0 => {
            warn!(port = requested, %error, "远程桌面指定端口不可用，改用系统分配端口");
            TcpListener::bind(("127.0.0.1", 0))
                .await
                .context("分配远程桌面本地端口失败")
        }
        Err(error) => Err(error).context("绑定远程桌面本地端口失败"),
    }
}

/// Ask the running `_rdp` host/worker to apply a new capture profile without
pub async fn apply_live_profile(
    service_manager: &ServiceManager,
    max_width: u32,
    quality: u8,
    fps: u32,
) -> Result<bool> {
    let Some(service) = service_manager
        .passive_services()
        .await
        .into_iter()
        .find(|service| is_rdp_service(&service.name))
    else {
        return Ok(false);
    };
    let port = u16::try_from(service.localport).unwrap_or(0);
    if port == 0 {
        return Ok(false);
    }
    let mut stream = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        tokio::net::TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .map_err(|_| anyhow::anyhow!("连接远程桌面 host 超时"))??;
    let ack = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        rdp::protocol::write_json(
            &mut stream,
            &rdp::protocol::Hello::new(&service.password, rdp::protocol::Channel::Control),
        )
        .await?;
        rdp::protocol::read_json::<_, rdp::protocol::HelloAck>(&mut stream).await
    })
    .await
    .map_err(|_| anyhow::anyhow!("远程桌面 host 握手超时"))??;
    if !ack.ok {
        anyhow::bail!("远程桌面 host 拒绝参数更新: {}", ack.message);
    }
    rdp::protocol::write_json(
        &mut stream,
        &rdp::protocol::ControlEvent::SetVideoProfile {
            max_width,
            quality,
            fps,
        },
    )
    .await?;
    Ok(true)
}

/// Best-effort password update used by the GUI.
pub async fn update_password(
    db: &Database,
    service_manager: &ServiceManager,
    password: &str,
) -> Result<String> {
    let password = password.trim();
    if password.is_empty() {
        anyhow::bail!("密码不能为空");
    }
    let handle = ACTIVE_PASSWORD
        .get()
        .ok_or_else(|| anyhow::anyhow!("远程桌面服务未运行（_rdp 未初始化）"))?;
    let mut service = db
        .list_passive_services()
        .await?
        .into_iter()
        .find(|service| is_rdp_service(&service.name))
        .ok_or_else(|| anyhow::anyhow!("本端没有开启远程桌面（_rdp）服务"))?;
    service.password = password.to_owned();
    db.update_passive_service(&service).await?;
    service_manager
        .set_passive_password(&service.id, password)
        .await;
    *handle.write().expect("rdp password lock") = password.to_owned();
    // The Windows user-session worker is a separate process and keeps its
    if let Some(worker_password) = ACTIVE_WORKER_PASSWORD.get() {
        *worker_password
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = password.to_owned();
    }
    if let Some(demand) = ACTIVE_WORKER_DEMAND.get() {
        demand
            .restart
            .store(true, std::sync::atomic::Ordering::Release);
        demand.wake.notify_waiters();
    }
    Ok(password.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_only_the_builtin_service() {
        assert!(is_rdp_service("_rdp"));
        assert!(is_rdp_service(" _rdp "));
        assert!(!is_rdp_service("_rdp2"));
        assert!(!is_rdp_service("my-rdp"));
    }
}
