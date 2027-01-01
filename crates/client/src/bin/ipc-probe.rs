//! IPC 探针：对**真实运行中的守护进程**跑一遍 IPC 冒烟流程。

use std::time::Duration;

use ipc::{IpcClient, IpcCommand};

/// 单条命令的超时（守护进程没起时要尽快给出结论，而不是干等）。
const TIMEOUT: Duration = Duration::from_secs(8);

#[tokio::main]
async fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // --config <路径>：按配置派生实例端点。
    let mut config_path: Option<String> = None;
    if let Some(index) = args.iter().position(|item| item == "--config") {
        let path = args.get(index + 1).cloned().unwrap_or_default();
        args.remove(index);
        if index < args.len() {
            args.remove(index);
        }
        if !path.trim().is_empty() {
            config_path = Some(path);
        }
    }
    let endpoints = match config_path.as_ref() {
        Some(path) => {
            let path = std::path::PathBuf::from(path);
            match appconfig::Config::load(&path) {
                Ok(config) => {
                    let instance = appconfig::instance_id(&path);
                    ipc::transport::endpoints_for(&instance, config.service.ipc_port)
                }
                Err(error) => {
                    eprintln!("读取配置失败: {error:#}");
                    Vec::new()
                }
            }
        }
        None => ipc::default_endpoints(),
    };
    let client = IpcClient::with_endpoints(endpoints);
    eprintln!(
        "[probe] 端点: {:?}",
        client
            .endpoints()
            .iter()
            .map(|endpoint| endpoint.describe())
            .collect::<Vec<_>>()
    );
    client.spawn(|event| {
        // 探针只关心命令应答；事件打到 stderr，别污染 stdout 的 JSON。
        eprintln!("[event] {event:?}");
    });

    if args.is_empty() {
        smoke(&client).await;
        return;
    }

    // 测试托盘控制通道：不经过守护进程，直接调用 `taromesh-tray` 的 IPC。
    if args[0] == "tray-restart" {
        let instance = config_path
            .as_ref()
            .map(|path| appconfig::instance_id(std::path::Path::new(path)))
            .unwrap_or_default();
        let endpoint = ipc::tray_endpoint_for(&instance);
        match ipc::client::call_once(&endpoint, IpcCommand::Restart, Duration::from_secs(60)).await
        {
            Ok(payload) => println!("{payload}"),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
        return;
    }

    let command = match args[0].as_str() {
        "status" => IpcCommand::Status,
        "probe-server" => IpcCommand::ProbeServer,
        "branding" => IpcCommand::Branding,
        "register-user" => IpcCommand::RegisterUser {
            account: args.get(1).cloned().unwrap_or_default(),
            password: args.get(2).cloned().unwrap_or_default(),
            email: args.get(3).cloned().unwrap_or_default(),
            phone: args.get(4).cloned().unwrap_or_default(),
        },
        "bind-user" => IpcCommand::BindUser {
            token: args.get(1).cloned().unwrap_or_default(),
        },
        "login" => IpcCommand::LoginUser {
            account: args.get(1).cloned().unwrap_or_default(),
            password: args.get(2).cloned().unwrap_or_default(),
        },
        "forgot" => IpcCommand::ForgotPassword {
            email: args.get(1).cloned().unwrap_or_default(),
        },
        "reset" => IpcCommand::ResetPassword {
            email: args.get(1).cloned().unwrap_or_default(),
            code: args.get(2).cloned().unwrap_or_default(),
            password: args.get(3).cloned().unwrap_or_default(),
        },
        "user-nodes" => IpcCommand::ListUserNodes {
            token: args.get(1).cloned().unwrap_or_default(),
        },
        "restart" => IpcCommand::Restart,
        "shutdown" => IpcCommand::Shutdown,
        "passive" => IpcCommand::ListPassiveServices,
        "publish" => IpcCommand::ListPublishServices,
        "add-publish" => IpcCommand::AddPublishService {
            name: args.get(1).cloned().unwrap_or_default(),
            proto: args.get(2).cloned().unwrap_or_else(|| "tcp".to_owned()),
            localaddr: args
                .get(3)
                .cloned()
                .unwrap_or_else(|| "127.0.0.1".to_owned()),
            localport: args
                .get(4)
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
            remotepeerid: args.get(5).cloned().unwrap_or_default(),
            remoteport: args
                .get(6)
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
            domains: Vec::new(),
        },
        "update-publish" => IpcCommand::UpdatePublishService {
            id: args.get(1).cloned().unwrap_or_default(),
            name: args.get(2).cloned().unwrap_or_default(),
            proto: args.get(3).cloned().unwrap_or_else(|| "tcp".to_owned()),
            localaddr: args
                .get(4)
                .cloned()
                .unwrap_or_else(|| "127.0.0.1".to_owned()),
            localport: args
                .get(5)
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
            remotepeerid: args.get(6).cloned().unwrap_or_default(),
            remoteport: args
                .get(7)
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
            domains: Vec::new(),
        },
        "delete-publish" => IpcCommand::DeletePublishService {
            id: args.get(1).cloned().unwrap_or_default(),
        },
        "enable-publish" => IpcCommand::SetPublishServiceEnabled {
            id: args.get(1).cloned().unwrap_or_default(),
            enabled: args.get(2).map(|value| value == "on").unwrap_or(true),
        },
        "access" => IpcCommand::ListAccessServices,
        "blacklist" => IpcCommand::ListBlacklist,
        "disconnect-peer" => IpcCommand::DisconnectPeer {
            peer_id: args.get(1).cloned().unwrap_or_default(),
        },
        "access-control" => IpcCommand::GetAccessControl,
        "set-access-control" => {
            let mode = args.get(1).map(String::as_str).unwrap_or("off");
            IpcCommand::SetAccessControl {
                blacklist_enabled: mode == "blacklist" || mode == "black",
                whitelist_enabled: mode == "whitelist" || mode == "white",
            }
        }
        "whitelist" => IpcCommand::ListWhitelist,
        "add-whitelist" => IpcCommand::AddWhitelist {
            peer_id: args.get(1).cloned().unwrap_or_default(),
            reason: args.get(2).cloned().unwrap_or_default(),
        },
        "remove-whitelist" => IpcCommand::RemoveWhitelist {
            peer_id: args.get(1).cloned().unwrap_or_default(),
        },
        "servers" => IpcCommand::ListServers,
        "served" => IpcCommand::ListServedPublishes,
        "custom-servers" => IpcCommand::ListCustomServers,
        "add-custom-server" => IpcCommand::AddCustomServer {
            peer_id: args.get(1).cloned().unwrap_or_default(),
            label: args.get(2).cloned().unwrap_or_default(),
        },
        "remove-custom-server" => IpcCommand::RemoveCustomServer {
            peer_id: args.get(1).cloned().unwrap_or_default(),
        },
        "wg" => IpcCommand::WireGuardStatus,
        "user" => IpcCommand::CurrentUser,
        "add-blacklist" => IpcCommand::AddBlacklist {
            peer_id: args.get(1).cloned().unwrap_or_default(),
            reason: args.get(2).cloned().unwrap_or_default(),
        },
        "remove-blacklist" => IpcCommand::RemoveBlacklist {
            peer_id: args.get(1).cloned().unwrap_or_default(),
        },
        "join" => IpcCommand::JoinMesh {
            service_id: args.get(1).cloned().unwrap_or_default(),
            password: args.get(2).cloned().unwrap_or_default(),
            name: args.get(3).cloned().unwrap_or_default(),
        },
        "rename-access" => IpcCommand::RenameAccessService {
            id: args
                .get(1)
                .and_then(|value| value.parse().ok())
                .unwrap_or(0),
            name: args.get(2).cloned().unwrap_or_default(),
        },
        "leave" => IpcCommand::LeaveMesh {
            service_id: args.get(1).cloned().unwrap_or_default(),
        },
        "forget" => IpcCommand::ForgetMesh {
            service_id: args.get(1).cloned().unwrap_or_default(),
        },
        "mesh" => IpcCommand::ListMeshPeers,
        "vpn-routes" => IpcCommand::VpnRoutes,
        "set-push-routes" => IpcCommand::SetWireGuardPushRoutes {
            routes: args
                .get(1..)
                .map(|items| items.to_vec())
                .unwrap_or_default(),
        },
        "set-allowips" => IpcCommand::SetMeshAllowIps {
            peer_id: args.get(1).cloned().unwrap_or_default(),
            allowips: args.iter().skip(2).cloned().collect(),
        },
        "rates" => IpcCommand::BandwidthRates,
        "traffic-rules" => IpcCommand::ListTrafficRules,
        "replace-traffic-rules" => {
            let raw = args.get(1).cloned().unwrap_or_else(|| "[]".to_owned());
            match serde_json::from_str::<Vec<traffic_policy::Rule>>(&raw) {
                Ok(rules) => IpcCommand::ReplaceTrafficRules {
                    rules,
                    expected_revision: None,
                },
                Err(error) => {
                    eprintln!("规则 JSON 无效: {error}");
                    std::process::exit(2);
                }
            }
        }
        "traffic-usage" => IpcCommand::TrafficUsage,
        "traffic-vip-peers" => IpcCommand::ListTrafficVipPeers,
        "set-password" => IpcCommand::UpdateWireGuardPassword {
            password: args.get(1).cloned().unwrap_or_default(),
        },
        "rdp-status" => IpcCommand::RdpStatus,
        "rdp-connect" => IpcCommand::RdpConnect {
            service_id: args.get(1).cloned().unwrap_or_default(),
            password: args.get(2).cloned().unwrap_or_default(),
            name: args.get(3).cloned().unwrap_or_default(),
        },
        "rdp-disconnect" => IpcCommand::RdpDisconnect {
            session_id: args.get(1).cloned().unwrap_or_default(),
        },
        "rdp-password" => IpcCommand::RdpUpdatePassword {
            password: args.get(1).cloned().unwrap_or_default(),
        },
        "rdp-recent" => IpcCommand::RdpRecent,
        "rdp-forget-recent" => IpcCommand::RdpForgetRecent {
            service_id: args.get(1).cloned().unwrap_or_default(),
        },
        "rdp-rename-recent" => IpcCommand::RenameRdpRecent {
            service_id: args.get(1).cloned().unwrap_or_default(),
            name: args.get(2).cloned().unwrap_or_default(),
        },
        "latency" => IpcCommand::MeasureLatency {
            peer_id: args.get(1).cloned().unwrap_or_default(),
        },
        "speed" => IpcCommand::SetSpeedFeedback {
            enabled: args.get(1).map(|value| value == "on").unwrap_or(true),
        },
        other => {
            eprintln!("未知命令: {other}");
            std::process::exit(2);
        }
    };
    let timeout = if matches!(&command, IpcCommand::RdpConnect { .. }) {
        std::time::Duration::from_secs(45)
    } else {
        TIMEOUT
    };
    match client.call_with_timeout(command, timeout).await {
        Ok(payload) => println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        ),
        Err(error) => {
            eprintln!("命令失败: {error}");
            std::process::exit(1);
        }
    }
}

/// 冒烟流程：把 GUI 会用到的核心命令挨个跑一遍。
async fn smoke(client: &IpcClient) {
    let mut failed = 0usize;
    let mut check = |name: &str, result: Result<serde_json::Value, String>| match result {
        Ok(payload) => {
            println!("[ok]   {name}: {}", compact(&payload));
        }
        Err(error) => {
            failed += 1;
            println!("[fail] {name}: {error}");
        }
    };

    check(
        "status",
        client.call_with_timeout(IpcCommand::Status, TIMEOUT).await,
    );
    check(
        "list_passive_services",
        client
            .call_with_timeout(IpcCommand::ListPassiveServices, TIMEOUT)
            .await,
    );
    check(
        "list_publish_services",
        client
            .call_with_timeout(IpcCommand::ListPublishServices, TIMEOUT)
            .await,
    );
    check(
        "list_access_services",
        client
            .call_with_timeout(IpcCommand::ListAccessServices, TIMEOUT)
            .await,
    );
    check(
        "list_blacklist",
        client
            .call_with_timeout(IpcCommand::ListBlacklist, TIMEOUT)
            .await,
    );
    check(
        "get_access_control",
        client
            .call_with_timeout(IpcCommand::GetAccessControl, TIMEOUT)
            .await,
    );
    check(
        "list_whitelist",
        client
            .call_with_timeout(IpcCommand::ListWhitelist, TIMEOUT)
            .await,
    );
    check(
        "wireguard_status",
        client
            .call_with_timeout(IpcCommand::WireGuardStatus, TIMEOUT)
            .await,
    );
    check(
        "rdp_status",
        client
            .call_with_timeout(IpcCommand::RdpStatus, TIMEOUT)
            .await,
    );
    check(
        "list_servers",
        client
            .call_with_timeout(IpcCommand::ListServers, TIMEOUT)
            .await,
    );
    check(
        "list_custom_servers",
        client
            .call_with_timeout(IpcCommand::ListCustomServers, TIMEOUT)
            .await,
    );

    // 黑名单的增删必须成对（不留残留）。
    let probe_peer = "__ipc_probe__";
    check(
        "add_blacklist",
        client
            .call_with_timeout(
                IpcCommand::AddBlacklist {
                    peer_id: probe_peer.to_owned(),
                    reason: "ipc-probe".to_owned(),
                },
                TIMEOUT,
            )
            .await,
    );
    check(
        "remove_blacklist",
        client
            .call_with_timeout(
                IpcCommand::RemoveBlacklist {
                    peer_id: probe_peer.to_owned(),
                },
                TIMEOUT,
            )
            .await,
    );
    // 白名单增删同样成对；不改变当前策略，避免冒烟改变默认黑名单。
    check(
        "add_whitelist",
        client
            .call_with_timeout(
                IpcCommand::AddWhitelist {
                    peer_id: probe_peer.to_owned(),
                    reason: "ipc-probe".to_owned(),
                },
                TIMEOUT,
            )
            .await,
    );
    check(
        "remove_whitelist",
        client
            .call_with_timeout(
                IpcCommand::RemoveWhitelist {
                    peer_id: probe_peer.to_owned(),
                },
                TIMEOUT,
            )
            .await,
    );
    // 速度反馈开关（GUI 隐藏时会关掉它）。
    check(
        "set_speed_feedback",
        client
            .call_with_timeout(IpcCommand::SetSpeedFeedback { enabled: false }, TIMEOUT)
            .await,
    );
    check(
        "set_speed_feedback(on)",
        client
            .call_with_timeout(IpcCommand::SetSpeedFeedback { enabled: true }, TIMEOUT)
            .await,
    );

    if failed == 0 {
        println!("\n冒烟通过：全部命令都有应答。");
    } else {
        println!("\n冒烟失败：{failed} 条命令没有应答。");
        std::process::exit(1);
    }
}

/// 把载荷压成一行（便于人眼扫）。
fn compact(payload: &serde_json::Value) -> String {
    let text = payload.to_string();
    if text.len() > 220 {
        format!("{}…", &text[..220])
    } else {
        text
    }
}
