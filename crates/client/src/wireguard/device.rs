//! TUN 设备后端（阶段三）。

use std::sync::Arc;

use tokio::sync::Mutex;

/// TUN 后端类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunBackend {
    /// 真实系统 TUN 设备（需要管理员权限）。
    System,
    /// 内存设备：协议照跑，包不出网。用于测试与无权限环境。
    Memory,
    /// 宿主传入的 TUN fd（iOS / Android 沙箱与系统网络扩展）。
    TunFd,
}

impl TunBackend {
    /// 从环境变量读取后端选择。
    pub fn from_env() -> Self {
        match std::env::var("TAROMESH_WIREGUARD_BACKEND")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "memory" => TunBackend::Memory,
            "system" => TunBackend::System,
            _ => {
                // 未显式指定后端时，若给了 TUN fd 就走 fd 后端（移动端）。
                match std::env::var("TAROMESH_WIREGUARD_FD")
                    .ok()
                    .and_then(|value| value.trim().parse::<i32>().ok())
                {
                    Some(_) => TunBackend::TunFd,
                    None => TunBackend::System,
                }
            }
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TunBackend::System => "system",
            TunBackend::Memory => "memory",
            TunBackend::TunFd => "fd",
        }
    }
}

/// TUN 设备创建失败（带权限诊断）。
#[derive(Debug)]
pub enum TunCreateError {
    /// 系统拒绝创建设备——绝大多数情况是缺管理员权限。
    PermissionDenied { detail: String },
    /// 其它创建失败（驱动缺失、接口名冲突、MTU 不可读……）。
    Failed { detail: String },
    /// 选择了内存后端但调用方要求真实设备。
    BackendMismatch { detail: String },
}

impl std::fmt::Display for TunCreateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TunCreateError::PermissionDenied { detail } => write!(
                f,
                "创建 TUN 设备被系统拒绝（通常是缺少管理员权限）：{detail}\n\
                 提权后重试：以管理员身份运行，或在 Linux/macOS 上用 \
                 CAP_NET_ADMIN / TUN 权限"
            ),
            TunCreateError::Failed { detail } => write!(f, "创建 TUN 设备失败: {detail}"),
            TunCreateError::BackendMismatch { detail } => {
                write!(f, "TUN 后端不可用: {detail}")
            }
        }
    }
}

impl std::error::Error for TunCreateError {}

/// 一个已就绪的 TUN 设备。
pub trait TunDevice: Send + Sync {
    /// 人类可读的后端名（进日志/E2E 断言）。
    fn backend_name(&self) -> &'static str;

    /// 设备是否在收发（真实设备失联时会变 false）。
    fn is_alive(&self) -> bool;

    /// 主动关闭设备。
    fn shutdown(&self);
}

/// 真实系统 TUN 设备。
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub struct SystemTunDevice {
    alive: Arc<Mutex<bool>>,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl SystemTunDevice {
    /// 创建系统 TUN 设备。
    pub fn create(name: &str) -> Result<Self, TunCreateError> {
        use gotatun::tun::tun_async_device::TunDevice as GotatunTun;
        // macOS 的 utun 设备名必须形如 utun / utunN；配置里的 taromeshwg
        #[cfg(target_os = "macos")]
        let name = if name.starts_with("utun") {
            name
        } else {
            "utun"
        };
        match GotatunTun::from_name(name) {
            Ok(_device) => Ok(SystemTunDevice {
                alive: Arc::new(Mutex::new(true)),
            }),
            Err(error) => {
                let detail = format!("{error:?}");
                let text = error.to_string();
                // 权限不足的文案各平台不同：Windows 是 "Access is denied"，
                let denied = text.contains("Access is denied")
                    || text.contains("Operation not permitted")
                    || text.contains("Permission denied")
                    || text.contains("拒绝访问")
                    || text.contains("0x00000005")
                    || detail.contains("0x00000005");
                Err(if denied {
                    TunCreateError::PermissionDenied { detail: text }
                } else {
                    TunCreateError::Failed { detail: text }
                })
            }
        }
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl TunDevice for SystemTunDevice {
    fn backend_name(&self) -> &'static str {
        TunBackend::System.as_str()
    }

    fn is_alive(&self) -> bool {
        // alive 是普通 bool，锁只用于满足 trait 的 &self 可变性要求。
        self.alive.try_lock().map(|alive| *alive).unwrap_or(true)
    }

    fn shutdown(&self) {
        if let Ok(mut alive) = self.alive.try_lock() {
            *alive = false;
        }
    }
}

/// 内存 TUN 设备：不碰系统，但生命周期与真实设备一致。
pub struct MemoryTunDevice {
    alive: Arc<Mutex<bool>>,
}

impl Default for MemoryTunDevice {
    fn default() -> Self {
        Self {
            alive: Arc::new(Mutex::new(true)),
        }
    }
}

impl TunDevice for MemoryTunDevice {
    fn backend_name(&self) -> &'static str {
        TunBackend::Memory.as_str()
    }

    fn is_alive(&self) -> bool {
        self.alive.try_lock().map(|alive| *alive).unwrap_or(true)
    }

    fn shutdown(&self) {
        if let Ok(mut alive) = self.alive.try_lock() {
            *alive = false;
        }
    }
}

/// 按后端类型创建设备。
pub fn create_device(
    backend: TunBackend,
    name: &str,
) -> Result<Box<dyn TunDevice>, TunCreateError> {
    match backend {
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        TunBackend::System => {
            SystemTunDevice::create(name).map(|device| Box::new(device) as Box<dyn TunDevice>)
        }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        TunBackend::System => Err(TunCreateError::Failed {
            detail: format!("移动端不能自行创建 TUN（{name}）；请由宿主 App 传入 fd（TunFd 后端）"),
        }),
        TunBackend::Memory => Ok(Box::new(MemoryTunDevice::default())),
        // fd 后端不走这里：TUN 由宿主创建，设备在 SystemTunnel::create_from_fd 里建。
        TunBackend::TunFd => Err(TunCreateError::Failed {
            detail: "fd 后端由 SystemTunnel::create_from_fd 创建设备".to_owned(),
        }),
    }
}

/// 权限自检：能否创建系统 TUN 设备。
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn probe_system_tun(name: &str) -> Result<(), TunCreateError> {
    let device = SystemTunDevice::create(name)?;
    device.shutdown();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_backend_needs_no_privileges() {
        let device = create_device(TunBackend::Memory, "rb-test").expect("内存后端必须总能建");
        assert_eq!(device.backend_name(), "memory");
        assert!(device.is_alive());
        device.shutdown();
        assert!(!device.is_alive(), "关闭后应报告失活");
    }

    #[test]
    fn memory_device_is_independent_per_instance() {
        let first = create_device(TunBackend::Memory, "a").expect("建");
        let second = create_device(TunBackend::Memory, "b").expect("建");
        first.shutdown();
        assert!(second.is_alive(), "停一个不应影响另一个");
    }

    // gotatun 的系统 TUN 探测会构造异步设备（内部用 tokio 的 socket/定时器），
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[tokio::test]
    async fn system_probe_error_is_actionable() {
        // 本用例不假设环境有没有权限：有权限时成功，没权限时错误信息必须
        match probe_system_tun("rb-probe-test") {
            Ok(()) => {}
            Err(TunCreateError::PermissionDenied { .. }) => {
                let text = TunCreateError::PermissionDenied { detail: "x".into() }.to_string();
                assert!(text.contains("管理员"), "权限错误必须给出提权建议: {text}");
            }
            Err(other) => panic!("权限不足应归类为 PermissionDenied，实际: {other}"),
        }
    }

    #[test]
    fn backend_selection_defaults_to_system() {
        assert_eq!(
            TunBackend::from_env(),
            TunBackend::System,
            "未配置应要真实设备"
        );
        assert_eq!(TunBackend::System.as_str(), "system");
        assert_eq!(TunBackend::Memory.as_str(), "memory");
    }

    #[test]
    fn shutdown_is_idempotent() {
        let device = create_device(TunBackend::Memory, "rb").expect("建");
        device.shutdown();
        device.shutdown();
        assert!(!device.is_alive());
    }
}
