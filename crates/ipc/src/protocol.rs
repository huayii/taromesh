//! IPC 协议：GUI（`client-gui`）与守护进程（`client`）之间的消息契约。

use serde::{Deserialize, Serialize};

/// 协议版本：握手时双方交换，不一致直接拒绝连接。
pub const IPC_PROTOCOL_VERSION: u32 = 1;

/// 单帧最大长度（字节）。
pub const MAX_FRAME_LENGTH: usize = 8 * 1024 * 1024;

/// GUI → 守护进程的命令。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcCommand {
    /// 握手：交换协议版本。
    Hello {
        version: u32,
    },
    /// 守护进程的整体状态（Peer ID、在线数、组网状态、速度反馈开关）。
    Status,
    /// 测试控制面连通性：经 Signal 中转访问一次 Web Server 的轻量接口。
    ProbeServer,
    /// 应用品牌信息（名称/Logo/联系方式/自定义文案），About 页与动态图标用。
    Branding,
    /// 全部被动服务（含 `_wireguard` 的 9 位 ID 与访问密码）。
    ListPassiveServices,
    /// 全部发布服务。
    ListPublishServices,
    /// 新增一条发布服务（发布本地服务到某个 Server 节点）。
    AddPublishService {
        name: String,
        proto: String,
        localaddr: String,
        localport: u16,
        remotepeerid: String,
        remoteport: u16,
        /// 自定义域名（仅 HTTP/HTTPS；留空 = 只使用服务器分配的泛域名）。
        #[serde(default)]
        domains: Vec<String>,
    },
    /// 修改一条发布服务。
    UpdatePublishService {
        id: String,
        name: String,
        proto: String,
        localaddr: String,
        localport: u16,
        remotepeerid: String,
        remoteport: u16,
        /// 自定义域名（仅 HTTP/HTTPS）。
        #[serde(default)]
        domains: Vec<String>,
    },
    /// 删除一条发布服务。
    DeletePublishService {
        id: String,
    },
    /// 停止/恢复一条发布服务（停止后不再向对端发布）。
    SetPublishServiceEnabled {
        id: String,
        enabled: bool,
    },
    ListAccessServices,
    /// 本地黑名单。
    ListBlacklist,
    /// 加入黑名单。
    AddBlacklist {
        peer_id: String,
        reason: String,
    },
    /// 移出黑名单。
    RemoveBlacklist {
        peer_id: String,
    },
    /// 临时断开与某个 Peer 的当前连接（不保留黑名单，可由对方重新连接）。
    DisconnectPeer {
        peer_id: String,
    },
    /// 当前准入策略（黑名单/白名单开关）。
    GetAccessControl,
    /// 设置准入策略；两者不能同时开启。
    SetAccessControl {
        blacklist_enabled: bool,
        whitelist_enabled: bool,
    },
    /// 本地白名单。
    ListWhitelist,
    /// 加入白名单。
    AddWhitelist {
        peer_id: String,
        reason: String,
    },
    /// 移出白名单。
    RemoveWhitelist {
        peer_id: String,
    },
    /// 组网（WireGuard）状态。
    WireGuardStatus,
    /// 一键参与组网：以访客身份接入对端的 `_wireguard` 服务。
    JoinMesh {
        service_id: String,
        password: String,
        /// 留空 = 由守护进程生成默认名 `wireguard1`、`wireguard2`…。
        #[serde(default)]
        name: String,
    },
    LeaveMesh {
        service_id: String,
    },
    ForgetMesh {
        service_id: String,
    },
    RenameAccessService {
        id: i64,
        name: String,
    },
    /// 列出当前参与组网的对端（主动 + 被动两侧）。
    ListMeshPeers,
    VpnRoutes,
    /// 修改某个对端的"允许 IP 网段"（空列表 = 清除）。
    SetMeshAllowIps {
        peer_id: String,
        allowips: Vec<String>,
    },
    /// 各服务最近一轮的实时速率（字节/秒）。
    BandwidthRates,
    /// 节点流量规则（只约束经过本节点转发的发布服务）。
    ListTrafficRules,
    /// 整体替换节点流量规则；写入成功后才生效。
    ReplaceTrafficRules {
        rules: Vec<traffic_policy::Rule>,
        /// 界面持有的规则版本（`ListTrafficRules` 返回）；为 `Some` 时若已被
        /// 其他管理员修改则拒绝保存，避免静默覆盖。旧客户端/脚本省略即不校验。
        #[serde(default)]
        expected_revision: Option<u64>,
    },
    /// 当前已绑定的每日额度用量（只含本节点转发且命中了规则的连接）。
    TrafficUsage,
    /// 控制面查询缓存中当前判定为 VIP 的 peer（只读，不能手工设置）。
    ListTrafficVipPeers,
    /// 修改本端 `_wireguard` 服务的访问密码。
    UpdateWireGuardPassword {
        password: String,
    },
    /// 设置推送给主动组网对端的**默认允许网段**（写入 `_wireguard` 的
    SetWireGuardPushRoutes {
        routes: Vec<String>,
    },
    /// 本端远程桌面（`_rdp`）服务状态：9 位 ID、密码、监听端口与会话。
    RdpStatus,
    /// 通过 9 位 ID + 密码连接一台远程桌面。
    RdpConnect {
        service_id: String,
        password: String,
        /// 用户给该连接记录起的名称（最近连接展示/重命名用）。
        #[serde(default)]
        name: String,
    },
    /// 断开一个远程桌面会话并清理临时访问服务。
    RdpDisconnect {
        session_id: String,
    },
    /// 修改本端 `_rdp` 服务的访问密码。
    RdpUpdatePassword {
        password: String,
    },
    /// 立即调整本端 `_rdp` 捕获参数（分辨率/画质/帧率）。
    RdpSetProfile {
        max_width: u32,
        quality: u8,
        fps: u32,
    },
    /// 最近连接的远程桌面（最多 10 条）。
    RdpRecent,
    /// 删除一条最近连接记录。
    RdpForgetRecent {
        service_id: String,
    },
    /// 重命名一条最近连接记录（按 `rdp_recent.service_id`）。
    RenameRdpRecent {
        service_id: String,
        name: String,
    },
    /// 用 token 绑定/切换用户。
    BindUser {
        token: String,
    },
    /// 账号 + 口令登录（替代手动粘贴 token）。
    LoginUser {
        account: String,
        password: String,
    },
    /// 按邮箱发送找回密码验证码（所有邮件逻辑在 Web Server）。
    ForgotPassword {
        email: String,
    },
    /// 用邮箱验证码重置密码。
    ResetPassword {
        email: String,
        code: String,
        password: String,
    },
    /// 给已绑定用户补设/修改找回邮箱。
    UpdateUserEmail {
        email: String,
    },
    /// 注册一个新用户（自注册）：返回新用户的 token。
    RegisterUser {
        account: String,
        password: String,
        email: String,
        phone: String,
    },
    /// 重启守护进程（配置改完、或者换用户之后用）。
    Restart,
    /// 当前已绑定的用户。
    CurrentUser,
    /// 某个 token 名下的节点列表（含在线状态）。
    ListUserNodes {
        token: String,
    },
    /// 可用的发布目标（`server` 类型节点）。
    ListServers,
    /// 经**本节点**发布的远程服务（Server 节点视角：谁把服务发布到了我这里）。
    ListServedPublishes,
    /// Server 节点修改“经我发布”的入口：TCP/UDP 改端口，HTTP/HTTPS 改短码。
    UpdateServedPublish {
        peer_id: String,
        service_id: String,
        #[serde(default)]
        remote_port: Option<u16>,
        #[serde(default)]
        cname: Option<String>,
    },
    /// 查询本机最多 5 天的审计日志（普通版本地查看）。
    ListAuditLogs {
        #[serde(default)]
        from: Option<i64>,
        #[serde(default)]
        to: Option<i64>,
        #[serde(default)]
        actor_id: Option<String>,
        #[serde(default)]
        event_category: Option<String>,
        #[serde(default)]
        page: Option<u32>,
        #[serde(default)]
        page_size: Option<u32>,
    },
    /// 用户自定义的发布目标（服务器列表管理）。
    ListCustomServers,
    /// 添加自定义发布目标。
    AddCustomServer {
        peer_id: String,
        label: String,
    },
    /// 删除自定义发布目标。
    RemoveCustomServer {
        peer_id: String,
    },
    /// 测速：到某个发布目标的往返延迟（毫秒）。
    MeasureLatency {
        peer_id: String,
    },
    /// 速度反馈开关（GUI 隐藏时关掉，能省下可观的 CPU 与日志开销）。
    SetSpeedFeedback {
        enabled: bool,
    },
    /// 探测本机对外 IPv4/IPv6（STUN + 本地全局地址），供服务器节点预填。
    DetectServerAddress,
    /// 检测服务器节点的对外端口：端口范围是否配置、本地是否被本节点自身
    CheckServerPorts,
    /// 守护进程退出。
    Shutdown,
    /// 重新显示托盘图标（托盘控制通道专用）。
    ShowTray,
    /// 由管理员权限托盘执行自动更新（托盘控制通道专用，Windows）。
    ApplyUpdate,
}

/// GUI → 守护进程的一条请求。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IpcRequest {
    /// 请求序号：应答按它回填，客户端据此把应答与请求配对。
    pub id: u64,
    /// 具体命令。
    #[serde(rename = "cmd")]
    pub command: IpcCommand,
}

impl IpcRequest {
    /// 构造一条请求。
    pub fn new(id: u64, command: IpcCommand) -> Self {
        Self { id, command }
    }
}

/// 守护进程 → GUI 的应答。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IpcResponse {
    /// 与请求同号的序号；`0` 表示"没有对应的请求"（异步应答）。
    pub id: u64,
    /// 是否成功。
    pub ok: bool,
    /// 成功时的载荷（JSON 值，形状由命令决定）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl IpcResponse {
    /// 成功应答。
    pub fn ok(id: u64, payload: serde_json::Value) -> Self {
        Self {
            id,
            ok: true,
            payload: Some(payload),
            error: None,
        }
    }

    /// 失败应答。
    pub fn err(id: u64, message: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            payload: None,
            error: Some(message.into()),
        }
    }

    /// 把成功载荷解成目标类型。
    pub fn payload_as<T: serde::de::DeserializeOwned>(&self) -> Result<T, String> {
        let payload = self
            .payload
            .clone()
            .ok_or_else(|| "应答没有载荷".to_owned())?;
        serde_json::from_value(payload).map_err(|error| format!("应答载荷无法解析: {error}"))
    }
}

/// 守护进程 → GUI 的异步事件。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum IpcEvent {
    /// 速度反馈（周期采样）。
    Speed {
        bytes_up_per_sec: u64,
        bytes_down_per_sec: u64,
    },
}

/// 线上的一帧：请求 / 应答 / 事件。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IpcMessage {
    /// GUI → 守护进程。
    Request(IpcRequest),
    /// 守护进程 → GUI。
    Response(IpcResponse),
    /// 守护进程 → GUI（异步）。
    Event(IpcEvent),
}

impl IpcMessage {
    /// 构造请求帧。
    pub fn request(id: u64, command: IpcCommand) -> Self {
        IpcMessage::Request(IpcRequest::new(id, command))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 协议是跨进程契约：三种帧都必须能完整往返，且 `kind` 能区分。
    #[test]
    fn messages_round_trip() {
        let request = IpcMessage::request(
            7,
            IpcCommand::JoinMesh {
                service_id: "123456789".into(),
                password: "pw".into(),
                name: "办公组网".into(),
            },
        );
        let json = serde_json::to_string(&request).expect("序列化");
        assert!(
            json.contains("\"kind\":\"request\""),
            "kind 字段应可区分帧类型"
        );
        assert_eq!(
            serde_json::from_str::<IpcMessage>(&json).expect("反序列化"),
            request
        );

        let response = IpcMessage::Response(IpcResponse::ok(7, serde_json::json!({"a": 1})));
        let json = serde_json::to_string(&response).expect("序列化");
        assert_eq!(
            serde_json::from_str::<IpcMessage>(&json).expect("反序列化"),
            response
        );

        let event = IpcMessage::Event(IpcEvent::Speed {
            bytes_up_per_sec: 10,
            bytes_down_per_sec: 20,
        });
        let json = serde_json::to_string(&event).expect("序列化");
        assert_eq!(
            serde_json::from_str::<IpcMessage>(&json).expect("反序列化"),
            event
        );
    }

    #[test]
    fn response_payload_helpers() {
        let ok = IpcResponse::ok(1, serde_json::json!({"peer_id": "peer_a"}));
        let parsed: serde_json::Value = ok.payload_as().expect("应能解析");
        assert_eq!(parsed["peer_id"], "peer_a");

        let failed = IpcResponse::err(1, "目标节点必须是 server 类型");
        assert!(!failed.ok);
        assert_eq!(failed.error.as_deref(), Some("目标节点必须是 server 类型"));
        assert!(failed.payload_as::<serde_json::Value>().is_err());
    }

    /// 命令枚举整体往返（新增命令时这条测试会提醒同步快照）。
    #[test]
    fn every_command_round_trips() {
        let commands = vec![
            IpcCommand::Hello { version: 1 },
            IpcCommand::Status,
            IpcCommand::ListPassiveServices,
            IpcCommand::ListPublishServices,
            IpcCommand::AddPublishService {
                name: "n".into(),
                proto: "tcp".into(),
                localaddr: "127.0.0.1".into(),
                localport: 8080,
                remotepeerid: "p".into(),
                remoteport: 0,
                domains: vec![],
            },
            IpcCommand::UpdatePublishService {
                id: "pub-1".into(),
                name: "n".into(),
                proto: "tcp".into(),
                localaddr: "127.0.0.1".into(),
                localport: 8080,
                remotepeerid: "p".into(),
                remoteport: 0,
                domains: vec!["www.example.com".into()],
            },
            IpcCommand::DeletePublishService { id: "pub-1".into() },
            IpcCommand::SetPublishServiceEnabled {
                id: "pub-1".into(),
                enabled: false,
            },
            IpcCommand::ListAccessServices,
            IpcCommand::ListBlacklist,
            IpcCommand::AddBlacklist {
                peer_id: "p".into(),
                reason: "r".into(),
            },
            IpcCommand::RemoveBlacklist {
                peer_id: "p".into(),
            },
            IpcCommand::DisconnectPeer {
                peer_id: "p".into(),
            },
            IpcCommand::GetAccessControl,
            IpcCommand::SetAccessControl {
                blacklist_enabled: false,
                whitelist_enabled: true,
            },
            IpcCommand::ListWhitelist,
            IpcCommand::AddWhitelist {
                peer_id: "p".into(),
                reason: "r".into(),
            },
            IpcCommand::RemoveWhitelist {
                peer_id: "p".into(),
            },
            IpcCommand::WireGuardStatus,
            IpcCommand::JoinMesh {
                service_id: "1".into(),
                password: "p".into(),
                name: "n".into(),
            },
            IpcCommand::LeaveMesh {
                service_id: "1".into(),
            },
            IpcCommand::ForgetMesh {
                service_id: "1".into(),
            },
            IpcCommand::RenameAccessService {
                id: 1,
                name: "n".into(),
            },
            IpcCommand::ListMeshPeers,
            IpcCommand::VpnRoutes,
            IpcCommand::SetMeshAllowIps {
                peer_id: "p".into(),
                allowips: vec!["198.18.10.0/24".into()],
            },
            IpcCommand::BandwidthRates,
            IpcCommand::UpdateWireGuardPassword {
                password: "p".into(),
            },
            IpcCommand::RdpStatus,
            IpcCommand::RdpConnect {
                service_id: "123456789".into(),
                password: "p".into(),
                name: "办公室电脑".into(),
            },
            IpcCommand::RdpDisconnect {
                session_id: "s".into(),
            },
            IpcCommand::RdpUpdatePassword {
                password: "p".into(),
            },
            IpcCommand::RdpSetProfile {
                max_width: 1280,
                quality: 70,
                fps: 30,
            },
            IpcCommand::RdpRecent,
            IpcCommand::RdpForgetRecent {
                service_id: "123456789".into(),
            },
            IpcCommand::RenameRdpRecent {
                service_id: "123456789".into(),
                name: "n".into(),
            },
            IpcCommand::BindUser { token: "t".into() },
            IpcCommand::LoginUser {
                account: "a".into(),
                password: "p".into(),
            },
            IpcCommand::ForgotPassword {
                email: "a@example.com".into(),
            },
            IpcCommand::ResetPassword {
                email: "a@example.com".into(),
                code: "123456".into(),
                password: "p".into(),
            },
            IpcCommand::UpdateUserEmail {
                email: "a@example.com".into(),
            },
            IpcCommand::RegisterUser {
                account: "a".into(),
                password: "p".into(),
                email: String::new(),
                phone: String::new(),
            },
            IpcCommand::Restart,
            IpcCommand::CurrentUser,
            IpcCommand::ListUserNodes { token: "t".into() },
            IpcCommand::ListServers,
            IpcCommand::ListServedPublishes,
            IpcCommand::UpdateServedPublish {
                peer_id: "p".into(),
                service_id: "s".into(),
                remote_port: Some(8080),
                cname: Some("abc12".into()),
            },
            IpcCommand::ListAuditLogs {
                from: None,
                to: None,
                actor_id: None,
                event_category: None,
                page: None,
                page_size: None,
            },
            IpcCommand::ListCustomServers,
            IpcCommand::AddCustomServer {
                peer_id: "p".into(),
                label: "l".into(),
            },
            IpcCommand::RemoveCustomServer {
                peer_id: "p".into(),
            },
            IpcCommand::MeasureLatency {
                peer_id: "p".into(),
            },
            IpcCommand::SetSpeedFeedback { enabled: true },
            IpcCommand::DetectServerAddress,
            IpcCommand::CheckServerPorts,
            IpcCommand::Shutdown,
            IpcCommand::ShowTray,
            IpcCommand::ApplyUpdate,
        ];
        for command in commands {
            let json = serde_json::to_string(&command).expect("序列化");
            let back: IpcCommand = serde_json::from_str(&json).expect("反序列化");
            assert_eq!(back, command);
        }
    }

    /// 线上命令名（`cmd` 字段）快照：**必须与 GUI 前端 `types.ts` 逐字一致**。
    #[test]
    fn wire_command_names_match_gui_frontend() {
        // （命令文本，对应枚举）——新增/改名枚举时同步 client-gui/src/types.ts。
        let expected = [
            ("hello", IpcCommand::Hello { version: 1 }),
            ("status", IpcCommand::Status),
            ("probe_server", IpcCommand::ProbeServer),
            ("branding", IpcCommand::Branding),
            ("list_passive_services", IpcCommand::ListPassiveServices),
            ("list_publish_services", IpcCommand::ListPublishServices),
            (
                "add_publish_service",
                IpcCommand::AddPublishService {
                    name: "n".into(),
                    proto: "tcp".into(),
                    localaddr: "127.0.0.1".into(),
                    localport: 8080,
                    remotepeerid: "p".into(),
                    remoteport: 0,
                    domains: vec![],
                },
            ),
            (
                "update_publish_service",
                IpcCommand::UpdatePublishService {
                    id: "pub-1".into(),
                    name: "n".into(),
                    proto: "tcp".into(),
                    localaddr: "127.0.0.1".into(),
                    localport: 8080,
                    remotepeerid: "p".into(),
                    remoteport: 0,
                    domains: vec![],
                },
            ),
            (
                "delete_publish_service",
                IpcCommand::DeletePublishService { id: "pub-1".into() },
            ),
            (
                "set_publish_service_enabled",
                IpcCommand::SetPublishServiceEnabled {
                    id: "pub-1".into(),
                    enabled: false,
                },
            ),
            ("list_access_services", IpcCommand::ListAccessServices),
            ("list_blacklist", IpcCommand::ListBlacklist),
            (
                "add_blacklist",
                IpcCommand::AddBlacklist {
                    peer_id: "p".into(),
                    reason: "r".into(),
                },
            ),
            (
                "remove_blacklist",
                IpcCommand::RemoveBlacklist {
                    peer_id: "p".into(),
                },
            ),
            (
                "disconnect_peer",
                IpcCommand::DisconnectPeer {
                    peer_id: "p".into(),
                },
            ),
            ("get_access_control", IpcCommand::GetAccessControl),
            (
                "set_access_control",
                IpcCommand::SetAccessControl {
                    blacklist_enabled: false,
                    whitelist_enabled: true,
                },
            ),
            ("list_whitelist", IpcCommand::ListWhitelist),
            (
                "add_whitelist",
                IpcCommand::AddWhitelist {
                    peer_id: "p".into(),
                    reason: "r".into(),
                },
            ),
            (
                "remove_whitelist",
                IpcCommand::RemoveWhitelist {
                    peer_id: "p".into(),
                },
            ),
            ("wire_guard_status", IpcCommand::WireGuardStatus),
            (
                "join_mesh",
                IpcCommand::JoinMesh {
                    service_id: "1".into(),
                    password: "p".into(),
                    name: "n".into(),
                },
            ),
            (
                "rename_access_service",
                IpcCommand::RenameAccessService {
                    id: 1,
                    name: "n".into(),
                },
            ),
            (
                "leave_mesh",
                IpcCommand::LeaveMesh {
                    service_id: "1".into(),
                },
            ),
            (
                "forget_mesh",
                IpcCommand::ForgetMesh {
                    service_id: "1".into(),
                },
            ),
            ("list_mesh_peers", IpcCommand::ListMeshPeers),
            ("vpn_routes", IpcCommand::VpnRoutes),
            (
                "set_mesh_allow_ips",
                IpcCommand::SetMeshAllowIps {
                    peer_id: "p".into(),
                    allowips: vec!["198.18.10.0/24".into()],
                },
            ),
            ("bandwidth_rates", IpcCommand::BandwidthRates),
            (
                "update_wire_guard_password",
                IpcCommand::UpdateWireGuardPassword {
                    password: "p".into(),
                },
            ),
            (
                "set_wire_guard_push_routes",
                IpcCommand::SetWireGuardPushRoutes {
                    routes: vec!["198.18.10.0/24".into()],
                },
            ),
            ("rdp_status", IpcCommand::RdpStatus),
            (
                "rdp_connect",
                IpcCommand::RdpConnect {
                    service_id: "123456789".into(),
                    password: "p".into(),
                    name: "n".into(),
                },
            ),
            (
                "rdp_disconnect",
                IpcCommand::RdpDisconnect {
                    session_id: "s".into(),
                },
            ),
            (
                "rdp_update_password",
                IpcCommand::RdpUpdatePassword {
                    password: "p".into(),
                },
            ),
            (
                "rdp_set_profile",
                IpcCommand::RdpSetProfile {
                    max_width: 1280,
                    quality: 70,
                    fps: 30,
                },
            ),
            ("rdp_recent", IpcCommand::RdpRecent),
            (
                "rdp_forget_recent",
                IpcCommand::RdpForgetRecent {
                    service_id: "123456789".into(),
                },
            ),
            (
                "rename_rdp_recent",
                IpcCommand::RenameRdpRecent {
                    service_id: "123456789".into(),
                    name: "n".into(),
                },
            ),
            ("bind_user", IpcCommand::BindUser { token: "t".into() }),
            (
                "login_user",
                IpcCommand::LoginUser {
                    account: "a".into(),
                    password: "p".into(),
                },
            ),
            (
                "forgot_password",
                IpcCommand::ForgotPassword {
                    email: "a@example.com".into(),
                },
            ),
            (
                "reset_password",
                IpcCommand::ResetPassword {
                    email: "a@example.com".into(),
                    code: "123456".into(),
                    password: "p".into(),
                },
            ),
            (
                "update_user_email",
                IpcCommand::UpdateUserEmail {
                    email: "a@example.com".into(),
                },
            ),
            (
                "register_user",
                IpcCommand::RegisterUser {
                    account: "a".into(),
                    password: "p".into(),
                    email: String::new(),
                    phone: String::new(),
                },
            ),
            ("restart", IpcCommand::Restart),
            ("current_user", IpcCommand::CurrentUser),
            (
                "list_user_nodes",
                IpcCommand::ListUserNodes { token: "t".into() },
            ),
            ("list_servers", IpcCommand::ListServers),
            ("list_served_publishes", IpcCommand::ListServedPublishes),
            (
                "update_served_publish",
                IpcCommand::UpdateServedPublish {
                    peer_id: "p".into(),
                    service_id: "s".into(),
                    remote_port: Some(8080),
                    cname: Some("abc12".into()),
                },
            ),
            (
                "list_audit_logs",
                IpcCommand::ListAuditLogs {
                    from: None,
                    to: None,
                    actor_id: None,
                    event_category: None,
                    page: None,
                    page_size: None,
                },
            ),
            ("list_custom_servers", IpcCommand::ListCustomServers),
            (
                "add_custom_server",
                IpcCommand::AddCustomServer {
                    peer_id: "p".into(),
                    label: "l".into(),
                },
            ),
            (
                "remove_custom_server",
                IpcCommand::RemoveCustomServer {
                    peer_id: "p".into(),
                },
            ),
            (
                "measure_latency",
                IpcCommand::MeasureLatency {
                    peer_id: "p".into(),
                },
            ),
            (
                "set_speed_feedback",
                IpcCommand::SetSpeedFeedback { enabled: true },
            ),
            ("detect_server_address", IpcCommand::DetectServerAddress),
            ("check_server_ports", IpcCommand::CheckServerPorts),
            ("shutdown", IpcCommand::Shutdown),
            ("apply_update", IpcCommand::ApplyUpdate),
        ];
        for (wire_name, command) in expected {
            let json = serde_json::to_string(&command).expect("序列化");
            let parsed: serde_json::Value = serde_json::from_str(&json).expect("是合法 JSON");
            assert_eq!(
                parsed["cmd"], wire_name,
                "线上命令名漂移：{command:?} 序列化为 {json}，GUI 前端发的是 {wire_name}"
            );
        }
        // 反方向：GUI 按前端 types.ts 的字面量发过来必须能解析——
        let from_gui: IpcCommand =
            serde_json::from_str(r#"{"cmd":"wire_guard_status"}"#).expect("组网状态可解析");
        assert_eq!(from_gui, IpcCommand::WireGuardStatus);
        let from_gui: IpcCommand =
            serde_json::from_str(r#"{"cmd":"update_wire_guard_password","password":"x"}"#)
                .expect("改密码可解析");
        assert_eq!(
            from_gui,
            IpcCommand::UpdateWireGuardPassword {
                password: "x".into()
            }
        );
    }
}
