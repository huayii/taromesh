//! OpenWrt（关闭 `rdp` feature）下的远程桌面空实现。

use std::sync::Arc;

pub const RDP_SERVICE_NAME: &str = "_rdp";

/// 恒为 false：OpenWrt 不注册 `_rdp` 服务。
pub fn is_rdp_service(name: &str) -> bool {
    let _ = name;
    false
}

pub mod active {
    //! 被动会话快照：OpenWrt 永远为空。

    #[derive(Debug, Clone, Default)]
    pub struct PassiveSession {
        pub service_id: String,
        pub peer_id: String,
        pub connected_at: i64,
        pub up_bytes: u64,
        pub down_bytes: u64,
    }

    pub fn set(_service_id: &str, _peer_id: &str) {}
    pub fn clear() {}
    pub fn set_traffic(_up_bytes: u64, _down_bytes: u64) {}
    pub fn get() -> Option<PassiveSession> {
        None
    }
}

pub mod links {
    //! RDP 链路元数据：OpenWrt 永远为空。

    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct RdpLinkInfo {
        pub peer_id: String,
        pub remote_ip: String,
        pub transport: String,
    }

    pub fn set(_peer_id: &str, _transport: &str, _remote_ip: &str) {}
    pub fn get(_peer_id: &str) -> Option<RdpLinkInfo> {
        None
    }
    pub fn remove(_peer_id: &str) {}
}

/// 回环 WebSocket 网关的空壳。`ensure_gateway` 恒返回错误，调用方据此
pub struct RdpGateway {
    port: u16,
}

impl RdpGateway {
    pub fn port(&self) -> u16 {
        self.port
    }

    /// 没有会话。
    pub fn sessions(&self) -> Vec<serde_json::Value> {
        Vec::new()
    }

    pub async fn disconnect(&self, _session_id: &str) -> Option<(i64, String, String)> {
        None
    }
}

/// OpenWrt 不提供远程桌面网关。
pub async fn ensure_gateway() -> anyhow::Result<Arc<RdpGateway>> {
    anyhow::bail!("OpenWrt 不提供远程桌面功能")
}

pub mod bootstrap {
    //! host 侧启动/调参：OpenWrt 全部为空操作。

    use portable_atomic::AtomicU64;
    use std::sync::Arc;

    use crate::{service_manager::ServiceManager, storage::Database};

    /// 流量计数器（与真实实现字段一致，供状态轮询读取）。
    pub struct TrafficCounter {
        pub up_bytes: AtomicU64,
        pub down_bytes: AtomicU64,
    }

    pub fn worker_demand() -> Option<Arc<TrafficCounter>> {
        None
    }

    pub fn host_traffic() -> Option<Arc<TrafficCounter>> {
        None
    }

    pub async fn update_password(
        _db: &Database,
        _service_manager: &ServiceManager,
        _password: &str,
    ) -> anyhow::Result<String> {
        anyhow::bail!("OpenWrt 不提供远程桌面功能")
    }

    pub async fn apply_live_profile(
        _service_manager: &ServiceManager,
        _max_width: u32,
        _quality: u8,
        _fps: u32,
    ) -> anyhow::Result<bool> {
        Ok(false)
    }
}

pub mod worker {
    //! 隐藏 Worker 入口：OpenWrt 没有该入口，`from_args` 恒返回 None。

    use std::path::PathBuf;

    pub struct WorkerConfig {
        pub port: u16,
        pub password: String,
        pub shared_dir: PathBuf,
    }

    impl WorkerConfig {
        pub fn from_args() -> Option<Self> {
            None
        }
    }

    pub async fn run(_config: WorkerConfig) -> anyhow::Result<()> {
        Ok(())
    }
}
