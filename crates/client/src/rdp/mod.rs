//! TaroMesh remote desktop integration.

pub mod active;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod bootstrap;
pub mod gateway;
pub mod links;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod session_worker;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod worker;

/// 本机 RDP 被动服务名。host 与 controller 共用；iOS 没有 host，但仍用它
pub const RDP_SERVICE_NAME: &str = "_rdp";

/// 判断服务名是否为本机远程桌面服务（host 注册的行名）。
pub fn is_rdp_service(name: &str) -> bool {
    name.trim() == RDP_SERVICE_NAME
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use bootstrap::{bootstrap, RdpHostOutcome};
pub use gateway::{ensure_gateway, GatewaySession, RdpGateway};
