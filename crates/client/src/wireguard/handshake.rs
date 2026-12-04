//! 组网握手与 `allowips` 应用（阶段四）。

use tracing::{debug, info, warn};

use super::allowips::AllowIps;
use super::exinfo::{is_wireguard_service, WireGuardExInfo};
use super::keys::KeyPair;
use crate::proxy::ProxyFrame;

/// 我方在组网中的身份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalIdentity {
    pub public_key: String,
    pub virtual_ip: String,
    /// 本端网段（进入隧道的本地路由）。
    pub self_networks: Vec<String>,
    /// 对端网段（交由对端投递的 AllowedIPs）。
    pub remote_networks: Vec<String>,
}

impl LocalIdentity {
    /// 由本地密钥与 `exinfo` 中的虚拟 IP 构造。
    pub fn from_parts(keys: &KeyPair, virtual_ip: &str, allowips: &AllowIps) -> Self {
        Self {
            public_key: keys.public_key_base64(),
            virtual_ip: virtual_ip.to_owned(),
            self_networks: allowips.self_networks.clone(),
            remote_networks: allowips.remote_networks.clone(),
        }
    }

    /// 本端的 `allowips` 视图。
    pub fn allowips(&self) -> AllowIps {
        AllowIps {
            self_networks: self.self_networks.clone(),
            remote_networks: self.remote_networks.clone(),
        }
    }
}

/// 握手决策：拿到服务信息后判断要不要继续组网。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandshakeDecision {
    /// 不是组网服务，按普通 ToDesk 访问处理（什么都不做）。
    NotWireGuard { name: String },
    /// 是组网服务：继续下发配置。
    Proceed {
        /// 对端公钥。
        peer_public_key: String,
        /// 对端虚拟 IP。
        peer_virtual_ip: String,
    },
    /// 对端声称是组网服务但关键字段缺失——不能继续。
    Incomplete { reason: String },
}

/// 根据对端的服务信息应答决定下一步。
pub fn decide_from_service_info(reply: &ProxyFrame) -> HandshakeDecision {
    let ProxyFrame::ServiceInfoReply {
        name,
        is_wireguard,
        public_key,
        virtual_ip,
        ..
    } = reply
    else {
        return HandshakeDecision::Incomplete {
            reason: "应答帧类型不符".into(),
        };
    };
    if !is_wireguard || !is_wireguard_service(name) {
        return HandshakeDecision::NotWireGuard { name: name.clone() };
    }
    if public_key.trim().is_empty() || virtual_ip.trim().is_empty() {
        // 缺公钥就没法建隧道；缺虚拟 IP 则连 AllowedIPs 都无从解析。
        return HandshakeDecision::Incomplete {
            reason: format!(
                "对端组网服务缺少公钥或虚拟 IP（公钥={:?} 虚拟IP={:?}）",
                public_key.trim().is_empty(),
                virtual_ip.trim().is_empty()
            ),
        };
    }
    HandshakeDecision::Proceed {
        peer_public_key: public_key.clone(),
        peer_virtual_ip: virtual_ip.clone(),
    }
}

/// 组装"下发配置"帧：只交出自己的公钥与虚拟 IP。
pub fn build_peer_config(service_id: &str, local: &LocalIdentity) -> ProxyFrame {
    build_peer_config_with_local_id(service_id, "", local)
}

/// 同 [`build_peer_config`]，额外携带发送方自己的 9 位组网 ID。
pub fn build_peer_config_with_local_id(
    service_id: &str,
    local_service_id: &str,
    local: &LocalIdentity,
) -> ProxyFrame {
    ProxyFrame::WireGuardPeerConfig {
        service_id: service_id.to_owned(),
        local_service_id: local_service_id.to_owned(),
        public_key: local.public_key.clone(),
        virtual_ip: local.virtual_ip.clone(),
        allowips: AllowIps::default().to_exinfo(),
    }
}

/// 对端配置应用后的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedPeerConfig {
    pub peer_public_key: String,
    pub peer_virtual_ip: String,
    pub allowips: AllowIps,
}

/// 校验并解析对端下发的组网配置帧。
pub fn parse_peer_config(frame: &ProxyFrame) -> anyhow::Result<AppliedPeerConfig> {
    let ProxyFrame::WireGuardPeerConfig {
        public_key,
        virtual_ip,
        allowips,
        ..
    } = frame
    else {
        anyhow::bail!("不是组网配置帧");
    };
    validate_peer_material(public_key, virtual_ip, allowips)
}

/// 校验组网配置的三项实质内容（公钥 / 虚拟 IP / 网段）。
pub fn validate_peer_material(
    public_key: &str,
    virtual_ip: &str,
    allowips_json: &str,
) -> anyhow::Result<AppliedPeerConfig> {
    let public_key = public_key.trim().to_owned();
    if public_key.is_empty() {
        anyhow::bail!("组网配置缺少对端公钥");
    }
    // 公钥格式必须是可解析的 32 字节 base64：这里不校验曲线关系，
    crate::wireguard::Key::from_base64(&public_key)
        .map_err(|error| anyhow::anyhow!("对端公钥格式非法: {error}"))?;
    let virtual_ip = virtual_ip.trim().to_owned();
    if virtual_ip.is_empty() {
        anyhow::bail!("组网配置缺少对端虚拟 IP");
    }
    if !in_virtual_pool(&virtual_ip) {
        anyhow::bail!("对端虚拟 IP 不在预留网段内: {virtual_ip}");
    }
    let allowips = AllowIps::from_exinfo(allowips_json)?;
    Ok(AppliedPeerConfig {
        peer_public_key: public_key,
        peer_virtual_ip: virtual_ip,
        allowips,
    })
}

/// 应用后的**本端路由**与**对端 AllowedIPs**。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteApplication {
    pub self_routes: Vec<String>,
    pub remote_allowed_ips: Vec<String>,
}

/// 把本端身份与本地允许网段合成最终的路由应用方案。
pub fn apply_routes(
    local: &LocalIdentity,
    _peer: &AppliedPeerConfig,
    previous: &AllowIps,
) -> RouteApplication {
    let mut self_networks = previous.self_networks.clone();
    self_networks.extend(local.self_networks.iter().cloned());

    let mut remote_networks = previous.remote_networks.clone();
    remote_networks.extend(local.remote_networks.iter().cloned());
    self_networks.sort();
    self_networks.dedup();
    remote_networks.sort();
    remote_networks.dedup();

    info!(
        self_routes = ?self_networks,
        remote_allowed_ips = ?remote_networks,
        "组网路由已应用"
    );
    RouteApplication {
        self_routes: self_networks,
        remote_allowed_ips: remote_networks,
    }
}

/// 把应用结果写回 `exinfo`（持久化，下次握手直接复用）。
pub fn persist_allowips(applied: &RouteApplication) -> String {
    AllowIps {
        self_networks: applied.self_routes.clone(),
        remote_networks: applied.remote_allowed_ips.clone(),
    }
    .to_exinfo()
}

/// 记录一次被拒绝的对端配置。
pub fn warn_rejected_config(error: &anyhow::Error) {
    warn!(error = %format!("{error:#}"), "对端组网配置未通过校验，已拒绝应用");
    debug!("拒绝原因详情: {error:#}");
}

/// 地址是否落在预留的虚拟网段（`100.64.0.0/10`）。
pub fn in_virtual_pool(address: &str) -> bool {
    let bare = address.split('/').next().unwrap_or(address).trim();
    let Ok(ip) = bare.parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    let value = u32::from(ip);
    let base = common::VIRTUAL_IP_CGNAT_BASE;
    value >= base && value < base + common::VIRTUAL_IP_POOL_SIZE
}

/// 从本机被动服务取出组网身份的辅助（虚拟 IP + 公钥）。
pub fn local_identity_from_service(
    service: &crate::storage::PassiveService,
) -> anyhow::Result<LocalIdentity> {
    let exinfo = WireGuardExInfo::from_exinfo(&service.exinfo)?;
    let keys = exinfo.key_pair()?;
    let allowips = AllowIps::from_exinfo(&service.exinfo)?;
    Ok(LocalIdentity::from_parts(
        &keys,
        &exinfo.virtual_ip,
        &allowips,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> LocalIdentity {
        LocalIdentity {
            public_key: crate::wireguard::KeyPair::generate().public_key_base64(),
            virtual_ip: "100.64.0.7/10".into(),
            self_networks: vec!["198.18.10.0/24".into()],
            remote_networks: vec!["198.18.20.0/24".into()],
        }
    }

    fn payload(service_id: &str, local: &LocalIdentity) -> ProxyFrame {
        build_peer_config(service_id, local)
    }

    #[test]
    fn service_info_request_triggers_handshake() {
        let decision = decide_from_service_info(&ProxyFrame::ServiceInfoReply {
            service_id: "123".into(),
            name: "_wireguard".into(),
            proto: "udp".into(),
            is_wireguard: true,
            public_key: crate::wireguard::KeyPair::generate().public_key_base64(),
            virtual_ip: "100.64.0.9/10".into(),
        });
        match decision {
            HandshakeDecision::Proceed {
                peer_public_key,
                peer_virtual_ip,
            } => {
                assert!(!peer_public_key.is_empty());
                assert_eq!(peer_virtual_ip, "100.64.0.9/10");
            }
            other => panic!("组网服务应继续握手，实际: {other:?}"),
        }
    }

    #[test]
    fn ordinary_service_is_left_alone() {
        let decision = decide_from_service_info(&ProxyFrame::ServiceInfoReply {
            service_id: "123".into(),
            name: "tomcat".into(),
            proto: "tcp".into(),
            is_wireguard: false,
            public_key: String::new(),
            virtual_ip: String::new(),
        });
        assert_eq!(
            decision,
            HandshakeDecision::NotWireGuard {
                name: "tomcat".into()
            }
        );
    }

    #[test]
    fn wireguard_service_missing_material_is_rejected() {
        // 名字对但公钥/虚拟IP 缺一不可：缺了就建不起隧道。
        let decision = decide_from_service_info(&ProxyFrame::ServiceInfoReply {
            service_id: "123".into(),
            name: "_wireguard".into(),
            proto: "udp".into(),
            is_wireguard: true,
            public_key: String::new(),
            virtual_ip: "100.64.0.9/10".into(),
        });
        assert!(matches!(decision, HandshakeDecision::Incomplete { .. }));

        // 名不符实（is_wireguard=true 但名字不是内置服务）也不该继续。
        let spoofed = decide_from_service_info(&ProxyFrame::ServiceInfoReply {
            service_id: "123".into(),
            name: "evil".into(),
            proto: "udp".into(),
            is_wireguard: true,
            public_key: crate::wireguard::KeyPair::generate().public_key_base64(),
            virtual_ip: "100.64.0.9/10".into(),
        });
        assert!(matches!(spoofed, HandshakeDecision::NotWireGuard { .. }));
    }

    #[test]
    fn peer_config_frame_carries_identity_but_not_allowips() {
        let local = identity();
        let frame = build_peer_config("svc-1", &local);
        let ProxyFrame::WireGuardPeerConfig {
            service_id,
            local_service_id,
            public_key,
            virtual_ip,
            allowips,
        } = &frame
        else {
            panic!("应构造出配置帧");
        };
        assert_eq!(service_id, "svc-1");
        assert_eq!(local_service_id, "", "两参数版本不带本地组网 ID");
        assert_eq!(public_key, &local.public_key);
        assert_eq!(virtual_ip, &local.virtual_ip);
        let parsed = AllowIps::from_exinfo(allowips).expect("allowips 应可解析");
        assert!(parsed.self_networks.is_empty());
        assert!(
            parsed.remote_networks.is_empty(),
            "允许网段是本地配置，不能随握手传给对端"
        );
    }

    #[test]
    fn peer_config_with_local_id_carries_visitor_mesh_id() {
        let local = identity();
        let frame = build_peer_config_with_local_id("411922193", "352127757", &local);
        let ProxyFrame::WireGuardPeerConfig {
            service_id,
            local_service_id,
            ..
        } = &frame
        else {
            panic!("应构造出配置帧");
        };
        assert_eq!(service_id, "411922193", "目标服务 ID 仍是宿主的");
        assert_eq!(local_service_id, "352127757", "访客自己的组网 ID");
    }

    #[test]
    fn parse_accepts_well_formed_peer_config() {
        let local = identity();
        // 手工带上旧客户端的 allowips：解析层仍需兼容，但不会应用。
        let frame = ProxyFrame::WireGuardPeerConfig {
            service_id: "svc-1".into(),
            local_service_id: String::new(),
            public_key: local.public_key.clone(),
            virtual_ip: local.virtual_ip.clone(),
            allowips: local.allowips().to_exinfo(),
        };
        let parsed = parse_peer_config(&frame).expect("应通过校验");
        assert_eq!(parsed.peer_public_key, local.public_key);
        assert_eq!(parsed.peer_virtual_ip, local.virtual_ip);
        assert_eq!(parsed.allowips.self_networks, local.self_networks);
    }

    #[test]
    fn parse_survives_real_frame_serialization() {
        // `{"WireGuardPeerConfig":{...}}` 外层包一层，导致真实链路上每份配置
        let local = identity();
        let encoded = build_peer_config("svc-1", &local)
            .encode()
            .expect("应可编码");
        let decoded = ProxyFrame::decode(&encoded).expect("应可解码");
        let parsed = parse_peer_config(&decoded).expect("过线往返后仍应通过校验");
        assert_eq!(parsed.peer_public_key, local.public_key);
        assert_eq!(parsed.peer_virtual_ip, local.virtual_ip);
        assert!(
            parsed.allowips.remote_networks.is_empty(),
            "过线后的配置帧不应携带本端允许网段"
        );
    }

    #[test]
    fn parse_rejects_wrong_frame_and_hostile_material() {
        let local = identity();
        // 帧类型不对。
        assert!(
            parse_peer_config(&ProxyFrame::ServiceInfoRequest {
                service_id: "1".into()
            })
            .is_err(),
            "非配置帧必须拒绝"
        );

        let base = (
            local.public_key.clone(),
            local.virtual_ip.clone(),
            local.allowips().to_exinfo(),
        );

        // 缺公钥 / 公钥格式非法。
        assert!(validate_peer_material("", &base.1, &base.2).is_err());
        assert!(validate_peer_material("   ", &base.1, &base.2).is_err());
        assert!(validate_peer_material("not-a-key", &base.1, &base.2).is_err());

        // 虚拟 IP 缺失 / 落在预留网段外（试图把路由引到内网/公网）。
        assert!(validate_peer_material(&base.0, "", &base.2).is_err());
        assert!(
            validate_peer_material(&base.0, "198.18.99.1/24", &base.2).is_err(),
            "网段外 IP 必须拒绝"
        );

        // allowips 里的网段非法。
        assert!(
            validate_peer_material(&base.0, &base.1, r#"{"allowips":{"self":["junk"]}}"#).is_err()
        );
        assert!(validate_peer_material(&base.0, &base.1, "{not json").is_err());

        // 基线本身合法（确认上面几条不是"因为全都不合法才通过"）。
        assert!(validate_peer_material(&base.0, &base.1, &base.2).is_ok());
    }

    #[test]
    fn routes_only_merge_local_allowips_not_peer_declared_ones() {
        let local = identity();
        let peer = parse_peer_config(&payload("svc-1", &local)).expect("应通过");
        let applied = apply_routes(&local, &peer, &AllowIps::default());
        // 对端即使声明了网段，也只能使用本端自己的配置。
        assert_eq!(applied.self_routes, vec!["198.18.10.0/24"]);
        assert_eq!(applied.remote_allowed_ips, vec!["198.18.20.0/24"]);

        // 换一个只在对端声明、本端没有的网段：不能进入本端路由。
        let other = identity();
        let peer2 = parse_peer_config(&payload(
            "svc-2",
            &LocalIdentity {
                self_networks: vec!["198.18.11.0/24".into()],
                remote_networks: vec!["198.18.30.0/24".into()],
                ..other
            },
        ))
        .expect("应通过");
        let merged = apply_routes(&local, &peer2, &AllowIps::default());
        assert_eq!(
            merged.self_routes,
            vec!["198.18.10.0/24"],
            "对端声明的 self 网段不能写给本端"
        );
        assert_eq!(
            merged.remote_allowed_ips,
            vec!["198.18.20.0/24"],
            "对端声明的 remote 网段不能写给本端"
        );
    }

    #[test]
    fn previous_routes_are_preserved_not_reset() {
        let local = identity();
        let peer = parse_peer_config(&payload("svc-1", &local)).expect("应通过");
        let previous = AllowIps {
            self_networks: vec!["172.16.0.0/12".into()],
            remote_networks: vec!["10.0.0.0/8".into()],
        };
        let applied = apply_routes(&local, &peer, &previous);
        assert!(applied.self_routes.contains(&"172.16.0.0/12".to_string()));
        assert!(applied
            .remote_allowed_ips
            .contains(&"10.0.0.0/8".to_string()));
    }

    #[test]
    fn persist_round_trips_through_exinfo() {
        let applied = RouteApplication {
            self_routes: vec!["10.0.0.0/8".into()],
            remote_allowed_ips: vec!["198.18.0.0/16".into()],
        };
        let restored = AllowIps::from_exinfo(&persist_allowips(&applied)).expect("往返应可解析");
        assert_eq!(restored.self_networks, applied.self_routes);
        assert_eq!(restored.remote_networks, applied.remote_allowed_ips);
    }

    #[test]
    fn control_frames_are_flagged_and_carry_no_session() {
        let local = identity();
        for frame in [
            ProxyFrame::ServiceInfoRequest {
                service_id: "1".into(),
            },
            ProxyFrame::ServiceInfoReply {
                service_id: "1".into(),
                name: "_wireguard".into(),
                proto: "udp".into(),
                is_wireguard: true,
                public_key: "k".into(),
                virtual_ip: "100.64.0.2/10".into(),
            },
            build_peer_config("1", &local),
            ProxyFrame::WireGuardPeerConfigAck {
                service_id: "1".into(),
                success: true,
                message: String::new(),
                default_allowips: vec!["198.18.10.0/24".into()],
            },
            ProxyFrame::MeshRouteRequest {
                targets: vec!["100.121.243.44/32".into()],
            },
            ProxyFrame::MeshRouteGrant {
                requester_peer_id: "a20009".into(),
                requester_virtual_ip: "100.106.226.181/32".into(),
            },
            ProxyFrame::MeshRouteRelease {
                requester_peer_id: "a20009".into(),
                requester_virtual_ip: "100.106.226.181/32".into(),
            },
        ] {
            assert!(frame.is_control(), "{frame:?} 应被识别为控制帧");
            assert!(frame.session_id().is_none(), "控制帧不承载数据面会话");
        }
        // 数据面帧不受影响。
        assert!(!ProxyFrame::Data {
            session_id: "s".into(),
            payload: vec![]
        }
        .is_control());
    }
}
