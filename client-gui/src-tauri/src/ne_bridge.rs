//! macOS System Extension / Network Extension 桥接（dlopen 加载 Swift 辅助库）。
#![cfg(target_os = "macos")]

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const NE_BUNDLE_ID: &str = "com.taromesh.client.ne";
pub const APP_GROUP_ID: &str = "group.com.taromesh";

const RTLD_NOW: c_int = 0x2;
const RTLD_LOCAL: c_int = 0x4;

extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}

type EnsureFn = unsafe extern "C" fn(*const c_char, i32) -> i32;
type StartFn = unsafe extern "C" fn(*const c_char, *const c_char, i32) -> i32;
type StopFn = unsafe extern "C" fn(*const c_char, i32) -> i32;
type StatusFn = unsafe extern "C" fn(*const c_char, i32) -> i32;
type SetIpFn = unsafe extern "C" fn(*const c_char, *const c_char, i32) -> i32;
type StopRemoveSyncFn = unsafe extern "C" fn(*const c_char, i32) -> i32;
type GroupDirFn = unsafe extern "C" fn(*mut c_char, i32) -> i32;

struct Helper {
    /// dlopen 句柄：保持到进程结束，避免 Swift 库被卸载。
    _handle: *mut c_void,
    ensure: EnsureFn,
    start: StartFn,
    stop: StopFn,
    remove_config: StopFn,
    deactivate: StopFn,
    status: StatusFn,
    set_virtual_ip: SetIpFn,
    stop_remove_sync: StopRemoveSyncFn,
    stop_sync: StopRemoveSyncFn,
    group_dir: GroupDirFn,
}

// dlopen 返回的句柄在进程生命周期内保持有效；函数指针本身是 Send/Sync。
unsafe impl Send for Helper {}
unsafe impl Sync for Helper {}

static HELPER: OnceLock<Option<Helper>> = OnceLock::new();

fn helper_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let path = exe.parent()?.join("../Frameworks/libTaroMeshNEHelper.dylib");
    std::fs::canonicalize(path).ok()
}

fn load_symbol(handle: *mut c_void, name: &str) -> Option<*mut c_void> {
    let name = CString::new(name).ok()?;
    let symbol = unsafe { dlsym(handle, name.as_ptr()) };
    (!symbol.is_null()).then_some(symbol)
}

fn load() -> Option<Helper> {
    let path = helper_path()?;
    let path = CString::new(path.to_string_lossy().as_bytes()).ok()?;
    let handle = unsafe { dlopen(path.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
    if handle.is_null() {
        return None;
    }
    macro_rules! symbol {
        ($name:literal) => {
            match load_symbol(handle, $name) {
                Some(symbol) => symbol,
                None => {
                    unsafe { dlclose(handle) };
                    return None;
                }
            }
        };
    }
    // 逐个解析；任一缺失说明 dylib 版本不匹配，直接放弃。
    let ensure = symbol!("taromesh_ne_helper_ensure");
    let start = symbol!("taromesh_ne_helper_start");
    let stop = symbol!("taromesh_ne_helper_stop");
    let remove_config = symbol!("taromesh_ne_helper_remove_config");
    let deactivate = symbol!("taromesh_ne_helper_deactivate");
    let status = symbol!("taromesh_ne_helper_status");
    let set_virtual_ip = symbol!("taromesh_ne_helper_set_virtual_ip");
    let stop_remove_sync = symbol!("taromesh_ne_helper_stop_and_remove_sync");
    let stop_sync = symbol!("taromesh_ne_helper_stop_sync");
    let group_dir = symbol!("taromesh_ne_helper_group_dir");
    Some(Helper {
        _handle: handle,
        ensure: unsafe { std::mem::transmute::<*mut c_void, EnsureFn>(ensure) },
        start: unsafe { std::mem::transmute::<*mut c_void, StartFn>(start) },
        stop: unsafe { std::mem::transmute::<*mut c_void, StopFn>(stop) },
        remove_config: unsafe { std::mem::transmute::<*mut c_void, StopFn>(remove_config) },
        deactivate: unsafe { std::mem::transmute::<*mut c_void, StopFn>(deactivate) },
        status: unsafe { std::mem::transmute::<*mut c_void, StatusFn>(status) },
        set_virtual_ip: unsafe { std::mem::transmute::<*mut c_void, SetIpFn>(set_virtual_ip) },
        stop_remove_sync: unsafe {
            std::mem::transmute::<*mut c_void, StopRemoveSyncFn>(stop_remove_sync)
        },
        stop_sync: unsafe { std::mem::transmute::<*mut c_void, StopRemoveSyncFn>(stop_sync) },
        group_dir: unsafe { std::mem::transmute::<*mut c_void, GroupDirFn>(group_dir) },
    })
}

fn helper() -> Option<&'static Helper> {
    HELPER.get_or_init(|| load()).as_ref()
}

/// 辅助库是否可用（GUI 用它判断“这是带 NE 的 macOS 构建”）。
pub fn available() -> bool {
    helper().is_some()
}

/// App Group 容器路径。优先问系统（`containerURL`），失败再按惯例拼接。
pub fn group_dir() -> Option<PathBuf> {
    if let Some(helper) = helper() {
        let mut buffer = vec![0i8; 4096];
        let length = unsafe { (helper.group_dir)(buffer.as_mut_ptr(), buffer.len() as i32) };
        if length > 0 {
            let path = unsafe { CStr::from_ptr(buffer.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Some(PathBuf::from(path));
        }
    }
    std::env::var_os("HOME").map(|home| {
        PathBuf::from(home)
            .join("Library/Group Containers")
            .join(APP_GROUP_ID)
    })
}

fn c_bundle_id() -> Result<CString, String> {
    CString::new(NE_BUNDLE_ID).map_err(|error| format!("bundle id 非法: {error}"))
}

fn describe(code: i32, action: &str) -> String {
    match code {
        -2 => format!("{action}：参数非法"),
        -3 => format!("{action}：超时"),
        -4 => format!("{action}：保存 VPN 配置失败"),
        -5 => format!("{action}：重新加载 VPN 配置失败"),
        -6 => format!("{action}：startVPNTunnel 失败"),
        other => format!("{action} 失败（code={other}）"),
    }
}

/// 提交 System Extension 激活请求。
pub fn ensure_activated(timeout_ms: i32) -> Result<i32, String> {
    let helper = helper()
        .ok_or_else(|| "NE 辅助库未加载（当前不是带 System Extension 的构建）".to_owned())?;
    let bundle = c_bundle_id()?;
    let code = unsafe { (helper.ensure)(bundle.as_ptr(), timeout_ms) };
    match code {
        0 | 1 | 2 => Ok(code),
        other => Err(describe(other, "激活 System Extension")),
    }
}

pub fn start_tunnel(config: &Path, timeout_ms: i32) -> Result<(), String> {
    let helper = helper().ok_or_else(|| "NE 辅助库未加载".to_owned())?;
    let bundle = c_bundle_id()?;
    let config = CString::new(config.to_string_lossy().as_bytes())
        .map_err(|error| format!("配置路径非法: {error}"))?;
    let code = unsafe { (helper.start)(bundle.as_ptr(), config.as_ptr(), timeout_ms) };
    if code == 0 {
        Ok(())
    } else {
        Err(describe(code, "启动 NE 隧道"))
    }
}

pub fn stop_tunnel(timeout_ms: i32) -> Result<(), String> {
    let helper = helper().ok_or_else(|| "NE 辅助库未加载".to_owned())?;
    let bundle = c_bundle_id()?;
    let code = unsafe { (helper.stop)(bundle.as_ptr(), timeout_ms) };
    if code == 0 {
        Ok(())
    } else {
        Err(describe(code, "停止 NE 隧道"))
    }
}

pub fn deactivate(timeout_ms: i32) -> Result<(), String> {
    let helper = helper().ok_or_else(|| "NE 辅助库未加载".to_owned())?;
    let bundle = c_bundle_id()?;
    let code = unsafe { (helper.deactivate)(bundle.as_ptr(), timeout_ms) };
    if code == 0 {
        Ok(())
    } else {
        Err(describe(code, "停用 System Extension"))
    }
}

pub fn remove_config(timeout_ms: i32) -> Result<(), String> {
    let helper = helper().ok_or_else(|| "NE 辅助库未加载".to_owned())?;
    let bundle = c_bundle_id()?;
    let code = unsafe { (helper.remove_config)(bundle.as_ptr(), timeout_ms) };
    if code == 0 {
        Ok(())
    } else {
        Err(describe(code, "删除 VPN 配置"))
    }
}

/// 把真实虚拟 IP 下发给 NE（切换 utun 地址/路由）。
pub fn set_virtual_ip(ip: &str) -> Result<(), String> {
    let helper = helper().ok_or_else(|| "NE 辅助库未加载".to_owned())?;
    let bundle = c_bundle_id()?;
    let ip = CString::new(ip.trim()).map_err(|error| format!("虚拟 IP 非法: {error}"))?;
    if ip.as_bytes().is_empty() {
        return Err("虚拟 IP 为空".to_owned());
    }
    let code = unsafe { (helper.set_virtual_ip)(ip.as_ptr(), bundle.as_ptr(), 5_000) };
    if code == 0 {
        Ok(())
    } else {
        Err(describe(code, "下发虚拟 IP"))
    }
}

/// NEVPNStatus：0 invalid / 1 disconnected / 2 connecting / 3 connected /
pub fn status(timeout_ms: i32) -> i32 {
    let Some(helper) = helper() else { return -1 };
    let Ok(bundle) = c_bundle_id() else { return -1 };
    unsafe { (helper.status)(bundle.as_ptr(), timeout_ms) }
}

/// 停止并清理（应用内“卸载系统扩展”用）。
pub fn shutdown() {
    let _ = stop_tunnel(5_000);
    let _ = deactivate(30_000);
    let _ = remove_config(10_000);
}

/// CLI 专用（`--ne-stop`）：在主线程泵 main run loop，同步停止隧道（保留配置）。
pub fn stop_tunnel_sync(timeout_ms: i32) -> Result<(), String> {
    let helper = helper().ok_or_else(|| "NE 辅助库未加载".to_owned())?;
    let bundle = c_bundle_id()?;
    let code = unsafe { (helper.stop_sync)(bundle.as_ptr(), timeout_ms) };
    if code == 0 {
        Ok(())
    } else {
        Err(describe(code, "停止 NE 隧道"))
    }
}

/// CLI 专用：在主线程泵 main run loop，同步停止并删除 VPN 配置。
pub fn stop_and_remove_sync(timeout_ms: i32) -> Result<(), String> {
    let helper = helper().ok_or_else(|| "NE 辅助库未加载".to_owned())?;
    let bundle = c_bundle_id()?;
    let code = unsafe { (helper.stop_remove_sync)(bundle.as_ptr(), timeout_ms) };
    if code == 0 {
        Ok(())
    } else {
        Err(describe(code, "停止并删除 NE 配置"))
    }
}
