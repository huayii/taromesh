//! QUIC 数据面。
#[cfg(test)]
pub mod ab;
#[cfg(test)]
pub mod bench;
pub mod config;
pub mod hub;
pub mod ice_socket;
pub mod netem_socket;
#[cfg(test)]
mod netem_socket_test;
pub mod session;
#[cfg(test)]
mod session_test;
pub mod transport;

/// 本端用哪条数据面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportMode {
    /// QUIC 优先，失败退回 SCTP。
    Auto,
    /// 只用 SCTP。
    Sctp,
    /// 只用 QUIC。**建连失败即无隧道**，用于验证 QUIC 路径本身。
    Quic,
}

impl TransportMode {
    /// 解析 TAROMESH_TRANSPORT 的取值（纯函数，单测直接覆盖）。
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sctp" | "datachannel" | "0" => Self::Sctp,
            "quic" | "1" => Self::Quic,
            "auto" | "" => Self::Auto,
            other => {
                tracing::warn!(value = other, "TAROMESH_TRANSPORT 取值未知，按 auto 处理");
                Self::Auto
            }
        }
    }

    pub fn from_env() -> Self {
        match std::env::var("TAROMESH_TRANSPORT") {
            Ok(raw) => Self::parse(&raw),
            Err(_) => Self::Auto,
        }
    }

    /// 严格模式：被要求"只用 QUIC"。
    pub fn is_strict(self) -> bool {
        matches!(self, Self::Quic)
    }

    /// 是否允许静默退回 SCTP（只有 Auto/Sctp）。
    pub fn allows_sctp_fallback(self) -> bool {
        !self.is_strict()
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Sctp => "sctp",
            Self::Quic => "quic",
        }
    }
}

/// 进程级 SCTP 回退计数（严格 QUIC 跑测用它断言"一次都没退"）。
static SCTP_FALLBACKS: portable_atomic::AtomicU64 = portable_atomic::AtomicU64::new(0);

/// 记一次 SCTP 回退，返回累计值。
pub fn note_sctp_fallback() -> u64 {
    SCTP_FALLBACKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// 累计 SCTP 回退次数（心跳/状态输出用）。
pub fn sctp_fallback_count() -> u64 {
    SCTP_FALLBACKS.load(std::sync::atomic::Ordering::Relaxed)
}

/// 当前进程是否运行在严格 QUIC 模式。
pub fn strict_mode() -> bool {
    TransportMode::from_env().is_strict()
}

/// 启动期判定：严格模式下 QUIC 初始化失败必须让进程失败退出。
pub fn strict_startup_error(mode: TransportMode, error: &str) -> Option<String> {
    mode.is_strict().then(|| {
        format!("TAROMESH_TRANSPORT=quic 但 QUIC 初始化失败（严格模式不退回 SCTP）: {error}")
    })
}

#[cfg(test)]
mod transport_mode_tests {
    use super::*;

    #[test]
    fn parses_known_values_and_falls_back_to_auto() {
        assert_eq!(TransportMode::parse("quic"), TransportMode::Quic);
        assert_eq!(TransportMode::parse(" QUIC "), TransportMode::Quic);
        assert_eq!(TransportMode::parse("1"), TransportMode::Quic);
        assert_eq!(TransportMode::parse("sctp"), TransportMode::Sctp);
        assert_eq!(TransportMode::parse("datachannel"), TransportMode::Sctp);
        assert_eq!(TransportMode::parse("0"), TransportMode::Sctp);
        assert_eq!(TransportMode::parse("auto"), TransportMode::Auto);
        assert_eq!(TransportMode::parse(""), TransportMode::Auto);
        assert_eq!(TransportMode::parse("quicc"), TransportMode::Auto);
    }

    #[test]
    fn strict_mode_is_quic_only() {
        assert!(!TransportMode::Quic.allows_sctp_fallback());
        assert!(TransportMode::Auto.allows_sctp_fallback());
        assert!(TransportMode::Sctp.allows_sctp_fallback());
    }

    #[test]
    fn strict_startup_failure_is_fatal_only_for_quic() {
        assert!(strict_startup_error(TransportMode::Quic, "cert").is_some());
        assert!(strict_startup_error(TransportMode::Auto, "cert").is_none());
        assert!(strict_startup_error(TransportMode::Sctp, "cert").is_none());
    }
}
