//! WireGuard 虚拟组网（阶段三/四）。

pub mod allowips;
pub mod bootstrap;
pub mod device;
pub mod exinfo;
/// 宿主传入的 TUN fd（iOS / Android）；仅 Unix 平台可用。
#[cfg(unix)]
pub mod fd_tun;
pub mod firewall;
pub mod handshake;
pub mod ice_transport;
pub mod keys;
pub mod runtime;
pub mod system;
pub mod vpn_routes;

pub use allowips::{AllowIps, AllowIpsError};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use device::probe_system_tun;
pub use device::{create_device, TunBackend, TunCreateError, TunDevice};
pub use exinfo::{is_wireguard_service, WireGuardExInfo, WIREGUARD_SERVICE_NAME};
pub use keys::{Key, KeyError, KeyPair, KeyPairStorage};
pub use runtime::{WireGuardRuntime, WireGuardStatus};
