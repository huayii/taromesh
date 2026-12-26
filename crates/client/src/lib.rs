// 迁移自 main.rs 的 bin 私有模块（cli/commands/config/coordination/frames/
extern crate self as client;

#[cfg(target_os = "android")]
pub mod android_ffi;
pub mod audit;
pub mod bandwidth;
pub mod branding;
pub mod cli;
pub mod commands;
pub mod config;
pub mod coordination;
pub mod daemon;
pub mod device_info;
pub mod engine;
pub mod frames;
pub mod friendly_error;
pub mod install_layout;
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub mod ios_ffi;
pub mod ipc_service;
pub mod mesh_routes;
pub mod mesh_state;
pub mod mesh_transit;
pub mod netem;
pub mod policy;
pub mod proxy;
pub mod quic;
// 远程桌面：桌面/移动端编译真实实现；OpenWrt（关闭 `rdp` feature）换成
#[cfg(feature = "rdp")]
pub mod rdp;
#[cfg(not(feature = "rdp"))]
#[path = "rdp_stub.rs"]
pub mod rdp;
pub mod runtime;
/// 发布到本机（目标 == 本端 Peer ID）：本地端口转发，不经过 P2P 通道。
pub mod self_publish;
#[cfg(feature = "server")]
pub mod server;
pub mod service_manager;
#[cfg(windows)]
pub mod service_mode;
pub mod service_name;
pub mod session;
pub mod signal;
pub mod startup_error;
pub mod storage;
pub mod stun;
pub mod traffic;
pub mod transport;
pub mod turn;
pub mod udp_proxy;
// 统一自动更新：地址解析 / 版本比较 / 校验（全平台纯逻辑）+ 桌面下载暂存
pub mod update;
// HTTP 管理界面（静态 SPA + /api/call + /ws/events）。
#[cfg(any(feature = "openwrt-web", feature = "web-ui"))]
pub mod web;
pub mod wireguard;

/// 判断一次 I/O 错误是否属于"警告后可跳过"的瞬时错误。
pub fn is_transient_io_error(error: &std::io::Error) -> bool {
    if matches!(
        error.kind(),
        std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::NotConnected
            | std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::TimedOut
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::HostUnreachable
            | std::io::ErrorKind::NetworkUnreachable
            | std::io::ErrorKind::NetworkDown
            // 对端正常/异常关闭连接都是"这条连接结束"，不是进程该退出的
            | std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::BrokenPipe
    ) {
        return true;
    }

    // 部分 ICMP 折算码在 Windows 上不会映射到稳定的 `ErrorKind`
    matches!(
        error.raw_os_error(),
        // 10050 WSAEHOSTDOWN  / 10051 WSAENETUNREACH / 10052 WSAENETDOWN
        Some(10050 | 10051 | 10052 | 10053 | 10054 | 10061 | 10065 | 10101)
    )
}

#[cfg(test)]
mod tests {
    use super::is_transient_io_error;
    use std::io::{Error, ErrorKind};

    /// 10054 这类 ICMP 回灌必须能被识别成"可跳过"，否则收发点上的
    #[test]
    fn transient_error_classification() {
        // 走 kind 分支：WSAECONNRESET 在 Windows 上就映射到 ConnectionReset。
        assert!(is_transient_io_error(&Error::from(
            ErrorKind::ConnectionReset
        )));
        assert!(is_transient_io_error(&Error::from(
            ErrorKind::ConnectionRefused
        )));
        assert!(is_transient_io_error(&Error::from(ErrorKind::TimedOut)));
        // 对端关闭（signal 重启 / TLS 无 close_notify）同样只是这条连接
        assert!(is_transient_io_error(&Error::from(
            ErrorKind::UnexpectedEof
        )));
        assert!(is_transient_io_error(&Error::from(ErrorKind::BrokenPipe)));

        // 走 raw_os_error 兜底：这些码没有稳定的 ErrorKind 映射。
        for code in [10051, 10054, 10065] {
            let error = Error::from_raw_os_error(code);
            assert!(
                is_transient_io_error(&error),
                "Windows 套接字错误 {code} 应被判定为可跳过"
            );
        }

        // 不该被吞掉的错误。
        for kind in [ErrorKind::InvalidInput, ErrorKind::AddrInUse] {
            assert!(
                !is_transient_io_error(&Error::from(kind)),
                "{kind:?} 是实打实的错误，必须照常上抛"
            );
        }
    }
}
