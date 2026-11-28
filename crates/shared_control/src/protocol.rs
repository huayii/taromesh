//! Control-plane wire protocol.

pub use common::{
    policy_user_type_for_role, CacheInvalidateRequest, CacheLookupRequest, CacheLookupResponse,
    PeerStateEvent, PolicyUpdatedEvent, ProxyControl, ProxyProtocol, RelayServer, ServerNodeInfo,
    ServiceRoute, SignalMessage, SignalNodeAddr, SignalNotify, SignalNotifyKind, SignalPeerSync,
    SignalRegisterAck, SignalRegisterRequest, StunServer, UdpPacketHeader, UserPolicy,
    NODE_TYPE_NODE, NODE_TYPE_SERVER, PROVISIONAL_PEER_ID_PREFIX, VIRTUAL_IP_CGNAT_BASE,
    VIRTUAL_IP_POOL_SIZE, VIRTUAL_IP_PREFIX_LEN,
};

/// Control plane identity used by a standalone Web Server when it hosts the
pub const CONTROL_PLANE_SIGNAL_ID: &str = "control-plane";

/// Convert a user-facing control-server base URL into its WebSocket endpoint.
pub fn control_ws_url(base: &str) -> String {
    fn endpoint(scheme: &str, rest: &str) -> String {
        let rest = rest.trim_end_matches('/');
        if rest.ends_with("/ws") {
            format!("{scheme}://{rest}")
        } else {
            format!("{scheme}://{rest}/ws")
        }
    }

    let base = base.trim().trim_end_matches('/');
    if base.is_empty() {
        return String::new();
    }
    if let Some(rest) = base.strip_prefix("wss://") {
        return endpoint("wss", rest);
    }
    if let Some(rest) = base.strip_prefix("ws://") {
        return endpoint("ws", rest);
    }
    if let Some(rest) = base.strip_prefix("https://") {
        return endpoint("wss", rest);
    }
    if let Some(rest) = base.strip_prefix("http://") {
        return endpoint("ws", rest);
    }
    endpoint("wss", base)
}

/// Two connection topologies supported by the peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ControlTopology {
    /// Official SaaS: Web Server discovers/allocates a Signal node and the peer
    Saas,
    /// Private/community: the peer connects directly to the control server and
    Private,
}

impl ControlTopology {
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "private" | "standalone" | "community" | "two-tier" | "2" => Self::Private,
            _ => Self::Saas,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Saas => "saas",
            Self::Private => "private",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_url_forms_are_normalized() {
        assert_eq!(control_ws_url("https://host:7080"), "wss://host:7080/ws");
        assert_eq!(control_ws_url("https://host:7080/ws"), "wss://host:7080/ws");
        assert_eq!(control_ws_url("http://host:7080/"), "ws://host:7080/ws");
        assert_eq!(control_ws_url("wss://host:7080/ws"), "wss://host:7080/ws");
        assert_eq!(control_ws_url("ws://host:7080/ws/"), "ws://host:7080/ws");
        assert_eq!(control_ws_url("host:7080"), "wss://host:7080/ws");
        assert_eq!(control_ws_url(""), "");
    }

    #[test]
    fn topology_parse_is_backward_compatible() {
        assert_eq!(ControlTopology::parse(""), ControlTopology::Saas);
        assert_eq!(ControlTopology::parse("private"), ControlTopology::Private);
        assert_eq!(
            ControlTopology::parse("community"),
            ControlTopology::Private
        );
    }
}
