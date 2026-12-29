//! 客户端设备信息采集：随信令注册上报到 Web Server。
//!
//! 采集只在进程启动后首次注册时执行一次；全部字段均为 best-effort，
//! 采集失败返回空串，不影响注册或数据面。外部命令仅用于读取系统版本。

use common::ClientDeviceInfo;
use std::sync::OnceLock;

/// 当前进程的设备信息（缓存一次；重连复用同一份）。
pub fn current() -> ClientDeviceInfo {
    static INFO: OnceLock<ClientDeviceInfo> = OnceLock::new();
    INFO.get_or_init(collect).clone()
}

pub fn collect() -> ClientDeviceInfo {
    let app_version = std::env::var("TAROMESH_APP_VERSION")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    let os_version = std::env::var("TAROMESH_DEVICE_OS_VERSION")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| os_version());
    ClientDeviceInfo {
        app_version,
        os_name: os_name().to_owned(),
        os_version,
        mac_address: mac_address().unwrap_or_default(),
    }
}

fn os_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "ios") {
        "iOS"
    } else if cfg!(target_os = "android") {
        "Android"
    } else if cfg!(target_os = "linux") {
        linux_os_name()
    } else {
        std::env::consts::OS
    }
}

fn linux_os_name() -> &'static str {
    let has_openwrt_release = std::path::Path::new("/etc/openwrt_release").is_file();
    let os_release = std::fs::read_to_string("/etc/os-release").ok();
    classify_linux_os(has_openwrt_release, os_release.as_deref())
}

/// Linux 上区分 OpenWrt；否则管理端会把它和普通 Linux 设备混在一起。
fn classify_linux_os(has_openwrt_release: bool, os_release: Option<&str>) -> &'static str {
    let os_release_is_openwrt = os_release.is_some_and(|text| {
        text.lines().any(|line| {
            let Some((key, value)) = line.split_once('=') else {
                return false;
            };
            key.trim() == "ID"
                && value
                    .trim()
                    .trim_matches(|ch| ch == '\"' || ch == '\'')
                    .eq_ignore_ascii_case("openwrt")
        })
    });
    if has_openwrt_release || os_release_is_openwrt {
        "OpenWrt"
    } else {
        "Linux"
    }
}

#[cfg(windows)]
fn os_version() -> String {
    use std::ffi::c_void;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;

    type RtlGetVersionFn = unsafe extern "system" fn(*mut OSVERSIONINFOW) -> i32;
    let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
    unsafe {
        let module = LoadLibraryW(name.as_ptr());
        if module.is_null() {
            return String::new();
        }
        let Some(proc) = GetProcAddress(module, b"RtlGetVersion\0".as_ptr()) else {
            return String::new();
        };
        let proc: *const c_void = proc as *const c_void;
        let get_version: RtlGetVersionFn = std::mem::transmute(proc);
        let mut info: OSVERSIONINFOW = std::mem::zeroed();
        info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
        if get_version(&mut info) == 0 {
            format!(
                "{}.{}.{}",
                info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber
            )
        } else {
            String::new()
        }
    }
}

#[cfg(windows)]
fn mac_address() -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 0u32;
    unsafe {
        let ret = GetAdaptersAddresses(
            AF_UNSPEC as u32,
            flags,
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut size,
        );
        if ret != ERROR_BUFFER_OVERFLOW || size == 0 {
            return None;
        }
        let mut buffer = vec![0u8; size as usize];
        let head = buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        if GetAdaptersAddresses(AF_UNSPEC as u32, flags, std::ptr::null(), head, &mut size) != 0 {
            return None;
        }
        let mut current = head;
        let mut fallback = None;
        while !current.is_null() {
            let adapter = &*current;
            let len = adapter.PhysicalAddressLength as usize;
            if len == 6 && adapter.IfType != 24 && adapter.PhysicalAddress[..6] != [0; 6] {
                let text = adapter.PhysicalAddress[..6]
                    .iter()
                    .map(|byte| format!("{byte:02X}"))
                    .collect::<Vec<_>>()
                    .join(":");
                // 优先以太网/Wi-Fi；其他虚拟网卡作为兜底。
                if matches!(adapter.IfType, 6 | 71) {
                    return Some(text);
                }
                fallback.get_or_insert(text);
            }
            current = adapter.Next;
        }
        fallback
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn mac_address() -> Option<String> {
    let interfaces = if_addrs::get_if_addrs().ok()?;
    let mut fallback = None;
    for interface in interfaces {
        if interface.is_loopback() {
            continue;
        }
        let Ok(text) =
            std::fs::read_to_string(format!("/sys/class/net/{}/address", interface.name))
        else {
            continue;
        };
        let mac = normalize_mac(text.trim());
        let Some(mac) = mac else { continue };
        // 物理网卡名（eth*/wlan*/en*）优先；虚拟网桥兜底。
        if interface.name.starts_with("eth")
            || interface.name.starts_with("wlan")
            || interface.name.starts_with("en")
        {
            return Some(mac);
        }
        fallback.get_or_insert(mac);
    }
    fallback
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn mac_address() -> Option<String> {
    #[repr(C)]
    struct IfAddrs {
        ifa_next: *mut IfAddrs,
        ifa_name: *const std::ffi::c_char,
        ifa_flags: u32,
        ifa_addr: *const SockAddr,
        ifa_netmask: *const SockAddr,
        ifa_dstaddr: *const SockAddr,
        ifa_data: *mut std::ffi::c_void,
    }
    #[repr(C)]
    struct SockAddr {
        sa_len: u8,
        sa_family: u8,
        sa_data: [i8; 14],
    }
    #[repr(C)]
    struct SockAddrDl {
        sdl_len: u8,
        sdl_family: u8,
        sdl_index: u16,
        sdl_type: u8,
        sdl_nlen: u8,
        sdl_alen: u8,
        sdl_slen: u8,
        sdl_data: [i8; 12],
    }
    extern "C" {
        fn getifaddrs(ifap: *mut *mut IfAddrs) -> i32;
        fn freeifaddrs(ifa: *mut IfAddrs);
    }
    unsafe {
        let mut head: *mut IfAddrs = std::ptr::null_mut();
        if getifaddrs(&mut head) != 0 {
            return None;
        }
        let mut current = head;
        let mut fallback = None;
        let mut result = None;
        while !current.is_null() {
            let ifa = &*current;
            // Darwin AF_LINK = 18.
            if !ifa.ifa_addr.is_null() && (*ifa.ifa_addr).sa_family == 18 {
                let sdl = ifa.ifa_addr as *const SockAddrDl;
                let len = (*sdl).sdl_alen as usize;
                if len == 6 {
                    let name_len = ((*sdl).sdl_nlen as usize).min((*sdl).sdl_data.len());
                    let name =
                        std::slice::from_raw_parts((*sdl).sdl_data.as_ptr() as *const u8, name_len);
                    if !name.starts_with(b"lo") {
                        let bytes = std::slice::from_raw_parts(
                            ((*sdl).sdl_data.as_ptr() as *const u8).add((*sdl).sdl_nlen as usize),
                            6,
                        );
                        if bytes != [0; 6] {
                            let mac = bytes
                                .iter()
                                .map(|b| format!("{b:02X}"))
                                .collect::<Vec<_>>()
                                .join(":");
                            if name.starts_with(b"en") {
                                result = Some(mac);
                                break;
                            }
                            fallback.get_or_insert(mac);
                        }
                    }
                }
            }
            current = (*current).ifa_next;
        }
        freeifaddrs(head);
        result.or(fallback)
    }
}

#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios"
)))]
fn mac_address() -> Option<String> {
    None
}

#[allow(dead_code)]
fn normalize_mac(raw: &str) -> Option<String> {
    let compact: String = raw.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if compact.len() != 12 || compact.chars().all(|c| c == '0') {
        return None;
    }
    let upper = compact.to_ascii_uppercase();
    Some(
        (0..6)
            .map(|i| &upper[i * 2..i * 2 + 2])
            .collect::<Vec<_>>()
            .join(":"),
    )
}

#[cfg(not(any(windows, target_os = "macos", target_os = "ios")))]
fn os_version() -> String {
    #[cfg(target_os = "android")]
    {
        if let Ok(output) = std::process::Command::new("getprop")
            .arg("ro.build.version.release")
            .output()
        {
            let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if !version.is_empty() {
                return version;
            }
        }
    }
    kernel_release()
}

#[cfg(target_os = "macos")]
fn os_version() -> String {
    if let Ok(output) = std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .output()
    {
        let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if !version.is_empty() {
            return version;
        }
    }
    kernel_release()
}

#[cfg(target_os = "ios")]
fn os_version() -> String {
    kernel_release()
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn kernel_release() -> String {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|value| value.trim().to_owned())
        .unwrap_or_default()
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn kernel_release() -> String {
    #[repr(C)]
    struct Utsname {
        sysname: [u8; 256],
        nodename: [u8; 256],
        release: [u8; 256],
        version: [u8; 256],
        machine: [u8; 256],
    }
    extern "C" {
        fn uname(name: *mut Utsname) -> i32;
    }
    unsafe {
        let mut name: Utsname = std::mem::zeroed();
        if uname(&mut name) == 0 {
            let end = name
                .release
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(name.release.len());
            String::from_utf8_lossy(&name.release[..end])
                .trim()
                .to_owned()
        } else {
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_app_and_os_identity() {
        let info = collect();
        assert_eq!(info.app_version, env!("CARGO_PKG_VERSION"));
        assert!(!info.os_name.is_empty());
        assert!(!info.os_version.is_empty());
    }

    #[test]
    fn normalizes_mac_or_skips_placeholder() {
        assert_eq!(
            normalize_mac("aa-bb-cc-dd-ee-ff"),
            Some("AA:BB:CC:DD:EE:FF".into())
        );
        assert_eq!(normalize_mac("00:00:00:00:00:00"), None);
        assert_eq!(normalize_mac("not-a-mac"), None);
    }

    #[test]
    fn openwrt_is_reported_separately_from_plain_linux() {
        // 文件存在即 OpenWrt（OpenWrt 固件均有 /etc/openwrt_release）。
        for os_release in [None, Some(""), Some("ID=debian\n")] {
            assert_eq!(classify_linux_os(true, os_release), "OpenWrt");
        }
        // 没有该文件时也能从 os-release 的 ID 识别（兼容不同构建）。
        for os_release in [
            "ID=openwrt",
            "NAME=\"OpenWrt\"\nID=openwrt\n",
            "ID='OpenWrt'",
            "ID=\"OPENWRT\"",
            " # comment\n ID = openwrt \n",
        ] {
            assert_eq!(classify_linux_os(false, Some(os_release)), "OpenWrt");
        }
        // 其它发行版、以及只在 NAME/DESCRIPTION 里出现 OpenWrt 的文本都不能误判。
        for os_release in [
            "",
            "ID=debian\n",
            "ID=ubuntu\n",
            "NAME=OpenWrt\n",
            "ID=openwrt-like\n",
        ] {
            assert_eq!(classify_linux_os(false, Some(os_release)), "Linux");
        }
        assert_eq!(classify_linux_os(false, None), "Linux");
    }
}
