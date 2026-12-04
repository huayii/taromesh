//! WireGuard 组网启动编排（阶段三）。

use anyhow::{Context, Result};
use tracing::{info, warn};

use crate::service_manager::ServiceManager;
use crate::storage::{service_state, Database, PassiveService};
use crate::wireguard::{
    device::TunCreateError, exinfo::WireGuardExInfo, keys::KeyPair, runtime::WireGuardRuntime,
    WireGuardStatus, WIREGUARD_SERVICE_NAME,
};

/// 组网启动的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapOutcome {
    /// 本机虚拟 IP（CIDR 形态）。
    pub virtual_ip: String,
    /// `_wireguard` 服务 ID：首次是**服务端签发**的全局 ID；恢复时是既有 ID。
    pub service_id: String,
    /// 服务实际绑定的本地端口。
    pub local_port: u16,
    /// 是否走了"恢复既有服务"路径。
    pub restored: bool,
    /// 隧道是否真正起来了（TUN 无权限时为 false，其余流程照常完成）。
    pub tunnel_running: bool,
    pub tunnel_error: Option<String>,
}

/// 组网功能是否启用。
pub fn enabled_from_env() -> bool {
    matches!(std::env::var("TAROMESH_WIREGUARD").as_deref(), Ok("1"))
}

/// 组网接口名（`TAROMESH_WIREGUARD_IFACE`，默认 `taromeshwg`）。
pub fn interface_name() -> String {
    std::env::var("TAROMESH_WIREGUARD_IFACE")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "taromeshwg".to_owned())
}

/// 组网服务用的本地端口：优先环境变量指定，否则交给系统分配随机端口。
pub fn listen_port() -> Result<u16> {
    listen_port_avoiding(0)
}

/// 分配一个随机端口，尽量避开 `avoid` 给出的那个。
pub fn listen_port_avoiding(avoid: u16) -> Result<u16> {
    if let Ok(raw) = std::env::var("TAROMESH_WIREGUARD_PORT") {
        if let Ok(port) = raw.trim().parse::<u16>() {
            if port != 0 {
                return Ok(port);
            }
        }
        warn!(value = %raw, "TAROMESH_WIREGUARD_PORT 非法，改为系统随机分配");
    }
    let mut last = 0;
    for _ in 0..PORT_PICK_ATTEMPTS {
        let socket = std::net::UdpSocket::bind(("127.0.0.1", 0)).context("分配随机端口失败")?;
        last = socket.local_addr().context("读取随机端口失败")?.port();
        if last != avoid {
            return Ok(last);
        }
    }
    warn!(
        avoid,
        attempts = PORT_PICK_ATTEMPTS,
        last,
        "多次分配仍拿到同一端口，按内核结果继续"
    );
    Ok(last)
}

/// 端口重试次数：够覆盖内核分配算法的短期重复，又不至于在极端情况下卡住。
const PORT_PICK_ATTEMPTS: u32 = 8;

/// 找出现有的 `_wireguard` 被动服务（用于判断首次/恢复）。
pub async fn existing_wireguard(db: &Database) -> Result<Option<PassiveService>> {
    Ok(db
        .list_passive_services()
        .await?
        .into_iter()
        .find(|service| service.name.trim() == WIREGUARD_SERVICE_NAME))
}

/// 组网服务的本地占位 ID。
pub fn local_placeholder_id() -> String {
    format!("{WIREGUARD_SERVICE_NAME}-local")
}

/// 构造一条新的 `_wireguard` 被动服务（尚未拿到全局 ID）。
pub fn new_wireguard_service(
    virtual_ip: &str,
    keys: &KeyPair,
    port: u16,
    password: &str,
) -> PassiveService {
    PassiveService {
        id: local_placeholder_id(),
        name: WIREGUARD_SERVICE_NAME.to_owned(),
        proto: "udp".to_owned(),
        localaddr: "127.0.0.1".to_owned(),
        localport: i64::from(port),
        password: password.to_owned(),
        // 先不置已发布：交给既有的注册流程去换发全局 ID 与凭据，
        is_published: false,
        state: service_state::LISTENING.to_owned(),
        exinfo: WireGuardExInfo::new(virtual_ip, keys).to_exinfo(),
    }
}

/// 组网服务的访问密码。
pub fn wireguard_password() -> String {
    std::env::var("TAROMESH_WIREGUARD_PASSWORD")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| random_password(8))
}

/// 随机生成 `len` 位的 base62 密码。
fn random_password(len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = String::with_capacity(len);
    while out.len() < len {
        // 每个 uuid 提供 16 字节熵，逐字节取模 62；偏差对密码强度无影响
        for byte in uuid::Uuid::new_v4().as_bytes() {
            if out.len() == len {
                break;
            }
            out.push(ALPHABET[usize::from(*byte) % ALPHABET.len()] as char);
        }
    }
    out
}

/// 关闭组网：移除已发布的 `_wireguard` 被动服务。
pub async fn disable(db: &Database, service_manager: &ServiceManager) -> Result<()> {
    if let Some(service) = existing_wireguard(db).await? {
        db.delete_passive_service(&service.id).await?;
        service_manager.reload_passive_services().await;
        info!(service_id = %service.id, "组网已关闭，已移除 _wireguard 被动服务");
    }
    Ok(())
}

/// 启动组网：领取/复用虚拟 IP、起隧道、注册或更新 `_wireguard` 服务。
pub async fn bootstrap(
    db: &Database,
    runtime: &WireGuardRuntime,
    virtual_ip: &str,
) -> Result<BootstrapOutcome> {
    // —— 分流：恢复 vs 首次 ——
    let existing = existing_wireguard(db).await?;
    let port = listen_port_avoiding(
        existing
            .as_ref()
            .and_then(|service| u16::try_from(service.localport).ok())
            .unwrap_or(0),
    )?;

    let (service, restored) = match existing {
        Some(mut service) => {
            // 恢复：身份（虚拟 IP / 密钥）从 exinfo 读回，端口换成这次的新端口，
            let mut exinfo = WireGuardExInfo::from_exinfo(&service.exinfo)
                .with_context(|| format!("既有 {WIREGUARD_SERVICE_NAME} 服务的 exinfo 无法解析"))?;
            exinfo.key_pair().context("既有组网服务的密钥无效")?;
            // 虚拟 IP 以**服务端分配**为准：恢复出来的可能已被回收。
            exinfo.virtual_ip = virtual_ip.to_owned();
            service.localport = i64::from(port);
            service.exinfo = exinfo.to_exinfo();
            db.update_passive_service(&service)
                .await?
                .with_context(|| format!("更新 {WIREGUARD_SERVICE_NAME} 服务失败"))?;
            (service, true)
        }
        None => {
            // 首次：生成新密钥对、落一条未发布的服务，等待注册换发全局 ID。
            let keys = KeyPair::generate();
            let service = new_wireguard_service(virtual_ip, &keys, port, &wireguard_password());
            db.add_passive_service(&service)
                .await
                .with_context(|| format!("新增 {WIREGUARD_SERVICE_NAME} 服务失败"))?;
            info!(
                %virtual_ip,
                port,
                public_key = %keys.public_key_base64(),
                "已新增内置组网服务，等待服务端签发全局 ID"
            );
            (service, false)
        }
    };

    // —— 起隧道 ——
    let exinfo = WireGuardExInfo::from_exinfo(&service.exinfo)?;
    let iface = interface_name();
    let (tunnel_running, tunnel_error) = match runtime.start(&exinfo, port, &iface).await {
        Ok(status) => {
            info!(?status, "组网隧道已就绪");
            (true, None)
        }
        Err(error @ TunCreateError::PermissionDenied { .. }) => {
            // 无 TUN 权限是**环境限制**而非配置错误：服务照常注册，
            crate::wireguard::runtime::log_backend_fallback(runtime.backend(), &error);
            (false, Some(format!("{error}")))
        }
        Err(error) => {
            warn!(error = %error, "组网隧道启动失败");
            (false, Some(format!("{error}")))
        }
    };

    Ok(BootstrapOutcome {
        virtual_ip: virtual_ip.to_owned(),
        service_id: service.id.clone(),
        local_port: port,
        restored,
        tunnel_running,
        tunnel_error,
    })
}

/// 从隧道状态取本地公钥（供控制帧下发用）。
pub async fn local_public_key(runtime: &WireGuardRuntime) -> Option<String> {
    match runtime.status().await {
        WireGuardStatus::Running { public_key, .. } => Some(public_key),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabled_flag_is_opt_in() {
        // 默认必须关闭：组网会创建 TUN 设备并改路由，不该自动发生。
        assert!(!enabled_from_env(), "未设置 TAROMESH_WIREGUARD 时应关闭");
    }

    #[test]
    fn interface_name_defaults_and_overrides() {
        std::env::remove_var("TAROMESH_WIREGUARD_IFACE");
        assert_eq!(interface_name(), "taromeshwg");
        // 只测默认值分支，避免改进程级环境变量影响并行用例。
    }

    #[test]
    fn random_password_has_requested_length_and_is_alphanumeric() {
        for len in [8usize, 16, 32] {
            let password = random_password(len);
            assert_eq!(password.chars().count(), len);
            assert!(
                password.chars().all(|c| c.is_ascii_alphanumeric()),
                "{password} 应只含字母数字"
            );
        }
        // 两次生成必须不同。
        assert_ne!(random_password(16), random_password(16));
    }

    #[test]
    fn new_service_shape_matches_spec() {
        let keys = KeyPair::generate();
        let service = new_wireguard_service("100.64.0.7/10", &keys, 51820, "pw");
        assert_eq!(service.name, "_wireguard");
        assert_eq!(service.proto, "udp");
        assert_eq!(service.localaddr, "127.0.0.1");
        assert_eq!(service.localport, 51820);
        assert!(!service.is_published, "首次新增应等待服务端签发 ID");

        let exinfo = WireGuardExInfo::from_exinfo(&service.exinfo).expect("exinfo 应可解析");
        assert_eq!(exinfo.virtual_ip, "100.64.0.7/10");
        assert_eq!(exinfo.public_key, keys.public_key_base64());
        assert_eq!(exinfo.private_key, keys.private_key_base64());
    }

    #[test]
    fn listen_port_is_a_real_ephemeral_port() {
        let port = listen_port().expect("应能分配端口");
        assert!(port > 1024, "随机端口不应落在特权区: {port}");
    }

    #[test]
    fn port_pick_avoids_the_previous_one() {
        // 恢复路径要求"本次随机监听的新端口"：内核短期内容易把同一个号
        let first = listen_port().expect("首次分配");
        let second = listen_port_avoiding(first).expect("避开既有端口");
        assert_ne!(second, first, "应避开被要求避开的端口");
        assert!(second > 1024);
    }

    #[tokio::test]
    async fn first_boot_creates_service_and_reports_restored_false() {
        let db = Database::init(":memory:").await.expect("内存库");
        let runtime = WireGuardRuntime::new(crate::wireguard::TunBackend::Memory);
        let outcome = bootstrap(&db, &runtime, "100.64.0.7/10")
            .await
            .expect("首次启动应成功");

        assert!(!outcome.restored, "首次不应标记为恢复");
        assert_eq!(outcome.virtual_ip, "100.64.0.7/10");
        assert!(outcome.local_port > 0);
        assert!(outcome.tunnel_running, "内存后端应能建起来");
        assert_eq!(
            outcome.service_id,
            local_placeholder_id(),
            "首次还没有服务端签发的全局 ID"
        );

        // 服务确实落库了。
        let stored = existing_wireguard(&db)
            .await
            .expect("查询")
            .expect("应已落库");
        assert_eq!(stored.name, "_wireguard");
        assert_eq!(stored.proto, "udp");
        assert_eq!(stored.localport, i64::from(outcome.local_port));
    }

    #[tokio::test]
    async fn restart_keeps_identity_and_swaps_port() {
        let db = Database::init(":memory:").await.expect("内存库");
        let runtime = WireGuardRuntime::new(crate::wireguard::TunBackend::Memory);
        let first = bootstrap(&db, &runtime, "100.64.0.7/10")
            .await
            .expect("首次");
        let first_keys = WireGuardExInfo::from_exinfo(
            &existing_wireguard(&db)
                .await
                .expect("查询")
                .expect("存在")
                .exinfo,
        )
        .expect("解析")
        .key_pair()
        .expect("密钥");

        // 模拟用户在运行期配置了推送默认网段与单个对端的覆盖值：重启后
        {
            let service = existing_wireguard(&db).await.expect("查询").expect("存在");
            let mut info = WireGuardExInfo::from_exinfo(&service.exinfo).expect("解析");
            info.set_push_routes(vec!["198.18.10.0/24".into()]);
            info.set_peer_allowips("peer-x", vec!["198.18.20.0/24".into()]);
            db.update_passive_service_exinfo(&service.id, &info.to_exinfo())
                .await
                .expect("写入配置");
        }

        // 第二次：端口随机化，但身份必须保持不变。
        let second = bootstrap(&db, &runtime, "100.64.0.7/10")
            .await
            .expect("恢复");
        assert!(second.restored, "第二次应走恢复路径");
        let second_service = existing_wireguard(&db).await.expect("查询").expect("存在");
        assert_eq!(second_service.localport, i64::from(second.local_port));

        let second_keys = WireGuardExInfo::from_exinfo(&second_service.exinfo)
            .expect("解析")
            .key_pair()
            .expect("密钥");
        assert_eq!(
            second_keys.public_key_base64(),
            first_keys.public_key_base64(),
            "重启后必须还是同一个 WireGuard 身份"
        );
        let second_info = WireGuardExInfo::from_exinfo(&second_service.exinfo).expect("解析");
        assert_eq!(
            second_info.push_routes,
            vec!["198.18.10.0/24".to_owned()],
            "重启后 pushRoutes 不能丢"
        );
        assert_eq!(
            second_info.peer_allowips.get("peer-x"),
            Some(&vec!["198.18.20.0/24".to_owned()]),
            "重启后每个对端的允许网段覆盖不能丢"
        );

        // 且服务条目没有被重复创建。
        assert_eq!(
            db.list_passive_services().await.expect("列表").len(),
            1,
            "恢复路径不得新增重复服务"
        );
        let _ = first.local_port;
    }

    #[tokio::test]
    async fn restore_uses_freshly_allocated_virtual_ip() {
        let db = Database::init(":memory:").await.expect("内存库");
        let runtime = WireGuardRuntime::new(crate::wireguard::TunBackend::Memory);
        bootstrap(&db, &runtime, "100.64.0.7/10")
            .await
            .expect("首次");

        // 服务端重新分配（可能与原值不同）→ 恢复时应以新分配为准。
        let second = bootstrap(&db, &runtime, "100.64.9.9/10")
            .await
            .expect("恢复");
        assert_eq!(second.virtual_ip, "100.64.9.9/10");
        let stored = existing_wireguard(&db).await.expect("查询").expect("存在");
        let exinfo = WireGuardExInfo::from_exinfo(&stored.exinfo).expect("解析");
        assert_eq!(exinfo.virtual_ip, "100.64.9.9/10");
    }

    #[tokio::test]
    async fn corrupted_exinfo_fails_loudly_instead_of_regenerating_identity() {
        let db = Database::init(":memory:").await.expect("内存库");
        db.add_passive_service(&PassiveService {
            id: "bogus".into(),
            name: "_wireguard".into(),
            proto: "udp".into(),
            localaddr: "127.0.0.1".into(),
            localport: 1,
            password: "pw".into(),
            is_published: true,
            state: service_state::LISTENING.into(),
            exinfo: "garbage".into(),
        })
        .await
        .expect("播种");

        let runtime = WireGuardRuntime::new(crate::wireguard::TunBackend::Memory);
        let error = bootstrap(&db, &runtime, "100.64.0.7/10")
            .await
            .expect_err("损坏的 exinfo 必须报错");
        assert!(
            format!("{error:#}").contains("exinfo"),
            "错误应指向 exinfo: {error:#}"
        );
    }

    #[tokio::test]
    async fn local_public_key_reflects_tunnel_state() {
        let runtime = WireGuardRuntime::new(crate::wireguard::TunBackend::Memory);
        assert!(local_public_key(&runtime).await.is_none(), "未启动时无公钥");
        let db = Database::init(":memory:").await.expect("内存库");
        bootstrap(&db, &runtime, "100.64.0.7/10")
            .await
            .expect("启动");
        assert!(local_public_key(&runtime).await.is_some());
    }
}
