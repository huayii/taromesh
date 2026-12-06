//! WireGuard TUN 的 ICMP 放行规则。

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
use tracing::{debug, info, warn};

/// 添加 ICMP echo-request 入站放行规则；失败只记录日志。
pub fn allow_icmp(iface: &str) {
    allow_icmp_impl(iface);
}

/// 删除本接口的 ICMP 放行规则；失败只记录日志。
pub fn remove_icmp(iface: &str) {
    remove_icmp_impl(iface);
}

/// 跟随 TUN 生命周期自动删除规则的守卫。
pub struct Guard {
    iface: String,
}

impl Guard {
    pub fn install(iface: &str) -> Self {
        allow_icmp(iface);
        Self {
            iface: iface.to_owned(),
        }
    }

    pub fn none() -> Self {
        Self {
            iface: String::new(),
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if !self.iface.is_empty() {
            remove_icmp(&self.iface);
        }
    }
}

#[cfg(windows)]
fn rule_name(iface: &str, suffix: &str) -> String {
    let safe: String = iface
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    format!("TaroMeshWG-ICMP-{safe}-{suffix}")
}

#[cfg(windows)]
fn netsh(args: &[&str]) -> bool {
    std::process::Command::new("netsh")
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(windows)]
fn allow_icmp_impl(iface: &str) {
    for (suffix, proto) in [("v4", "icmpv4:8,any"), ("v6", "icmpv6:128,any")] {
        let name = rule_name(iface, suffix);
        // 清理上次异常退出可能留下的同名规则，避免重复/冲突。
        let _ = netsh(&[
            "advfirewall",
            "firewall",
            "delete",
            "rule",
            &format!("name={name}"),
        ]);
        let ok = netsh(&[
            "advfirewall",
            "firewall",
            "add",
            "rule",
            &format!("name={name}"),
            "dir=in",
            "action=allow",
            &format!("protocol={proto}"),
            "profile=any",
            "enable=yes",
        ]);
        if ok {
            info!(iface, rule = %name, "已添加 WireGuard ICMP 防火墙规则");
        } else {
            warn!(
                iface,
                rule = %name,
                "添加 WireGuard ICMP 防火墙规则失败（可能无管理员权限），将继续运行"
            );
        }
    }
}

#[cfg(windows)]
fn remove_icmp_impl(iface: &str) {
    for suffix in ["v4", "v6"] {
        let name = rule_name(iface, suffix);
        let _ = netsh(&[
            "advfirewall",
            "firewall",
            "delete",
            "rule",
            &format!("name={name}"),
        ]);
        debug!(iface, rule = %name, "已删除 WireGuard ICMP 防火墙规则");
    }
}

// —— OpenWrt（fw3 / fw4）——

/// OpenWrt 的防火墙不看 iptables，而是 UCI 里的 zone：
#[cfg(target_os = "linux")]
fn uci(args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("uci")
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(target_os = "linux")]
fn openwrt_has_zone(name: &str) -> bool {
    let Some(show) = uci(&["-q", "show", "firewall"]) else {
        return false;
    };
    show.lines()
        .filter_map(|line| line.strip_suffix("=zone"))
        .filter_map(|key| key.strip_prefix("firewall."))
        .any(|section| {
            uci(&["-q", "get", &format!("firewall.{section}.name")]).as_deref() == Some(name)
        })
}

/// 在 OpenWrt 上维护 `taromesh` 防火墙区域；已经就绪返回 true。
#[cfg(target_os = "linux")]
fn openwrt_ensure_zone(iface: &str) -> bool {
    use std::path::Path;

    let is_openwrt = Path::new("/etc/config/firewall").exists()
        && ["/sbin/fw3", "/sbin/fw4", "/usr/sbin/fw4"]
            .iter()
            .any(|path| Path::new(path).exists());
    if !is_openwrt {
        // 不是 OpenWrt（或没有 fw3/fw4）：走 iptables。
        return false;
    }
    let mut changed = false;
    // `uci show <节>` 会把这个节的全部选项一起打印（不止类型行），
    let existing = uci(&["-q", "show", "firewall.taromesh"]);
    let existing_is_zone = existing
        .as_deref()
        .and_then(|text| text.lines().next())
        .map(str::trim)
        == Some("firewall.taromesh=zone");
    match (existing, existing_is_zone) {
        (Some(_), true) => {}
        (Some(_), false) => {
            warn!(
                iface,
                "firewall.taromesh 已被其它配置占用，跳过自动防火墙区域"
            );
            return false;
        }
        (None, _) => {
            for (key, value) in [
                ("firewall.taromesh", "zone"),
                ("firewall.taromesh.name", "taromesh"),
                ("firewall.taromesh.masq", "0"),
                ("firewall.taromesh.mtu_fix", "0"),
            ] {
                let _ = uci(&["set", &format!("{key}={value}")]);
            }
            changed = true;
        }
    }
    for option in ["input", "output", "forward"] {
        let current = uci(&["-q", "get", &format!("firewall.taromesh.{option}")]);
        if current.as_deref() != Some("ACCEPT") {
            let _ = uci(&["set", &format!("firewall.taromesh.{option}=ACCEPT")]);
            changed = true;
        }
    }
    // 旧版本把设备写到 `firewall.nodedock.device`（改名前的域名残留）。那个节
    // 不是 zone，接口因此没落进任何区域，入向包被默认策略丢掉（刷机实测）。
    // 删掉旧节，统一只维护 `firewall.taromesh.device`。
    if uci(&["-q", "show", "firewall.nodedock"]).is_some() {
        let _ = uci(&["delete", "firewall.nodedock"]);
        changed = true;
    }
    // 设备必须挂到 **zone 自己** 的 device 列表上：区域建好但没有 list device，
    // taromeshwg 仍不属于任何区域，fw3/fw4 会按默认 DROP 处理入向流量。
    let devices = uci(&["-q", "get", "firewall.taromesh.device"]).unwrap_or_default();
    if !devices.split_whitespace().any(|device| device == iface) {
        let _ = uci(&["add_list", &format!("firewall.taromesh.device={iface}")]);
        changed = true;
    }
    // 与 LAN 互通的 forwarding：组网「允许网段」要靠本机转发。
    if openwrt_has_zone("lan") {
        for (section, src, dest) in [
            ("taromesh_fwd_lan", "taromesh", "lan"),
            ("taromesh_fwd_mesh", "lan", "taromesh"),
        ] {
            if uci(&["-q", "show", &format!("firewall.{section}")]).is_none() {
                let _ = uci(&["set", &format!("firewall.{section}=forwarding")]);
                let _ = uci(&["set", &format!("firewall.{section}.src={src}")]);
                let _ = uci(&["set", &format!("firewall.{section}.dest={dest}")]);
                changed = true;
            }
        }
    }
    if changed {
        let _ = uci(&["commit", "firewall"]);
        let reloaded = std::process::Command::new("/etc/init.d/firewall")
            .arg("reload")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if reloaded {
            info!(
                iface,
                "已为 WireGuard 接口创建 OpenWrt 防火墙区域（taromesh）"
            );
        } else {
            warn!(
                iface,
                "防火墙区域已写入 /etc/config/firewall，但 reload 失败"
            );
        }
    }
    true
}

#[cfg(target_os = "linux")]
fn iptables(args: &[&str]) -> bool {
    std::process::Command::new("iptables")
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn allow_icmp_impl(iface: &str) {
    // OpenWrt：用 UCI 区域整体放行（ICMP 只是其中一部分）。
    if openwrt_ensure_zone(iface) {
        return;
    }
    let check = [
        "-w",
        "-C",
        "INPUT",
        "-i",
        iface,
        "-p",
        "icmp",
        "--icmp-type",
        "echo-request",
        "-j",
        "ACCEPT",
    ];
    if iptables(&check) {
        debug!(iface, "WireGuard ICMP 规则已存在");
        return;
    }
    let insert = [
        "-w",
        "-I",
        "INPUT",
        "1",
        "-i",
        iface,
        "-p",
        "icmp",
        "--icmp-type",
        "echo-request",
        "-j",
        "ACCEPT",
    ];
    if iptables(&insert) {
        info!(iface, "已添加 WireGuard ICMP 防火墙规则");
    } else {
        warn!(
            iface,
            "添加 WireGuard ICMP 防火墙规则失败（iptables 不可用或无权限），将继续运行"
        );
    }
}

#[cfg(target_os = "linux")]
fn remove_icmp_impl(iface: &str) {
    // OpenWrt 的区域写在 /etc/config/firewall 里，跨重启保留；删除它反而
    if std::path::Path::new("/etc/config/firewall").exists()
        && uci(&["-q", "show", "firewall.taromesh"])
            .as_deref()
            .and_then(|text| text.lines().next())
            .map(str::trim)
            == Some("firewall.taromesh=zone")
    {
        return;
    }
    let delete = [
        "-w",
        "-D",
        "INPUT",
        "-i",
        iface,
        "-p",
        "icmp",
        "--icmp-type",
        "echo-request",
        "-j",
        "ACCEPT",
    ];
    // 可能本来就不存在，失败无需告警。
    let _ = iptables(&delete);
    debug!(iface, "已尝试删除 WireGuard ICMP 防火墙规则");
}

#[cfg(target_os = "macos")]
fn pf_anchor(iface: &str) -> String {
    let safe: String = iface
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    format!("com.taromesh.icmp.{safe}")
}

#[cfg(target_os = "macos")]
fn allow_icmp_impl(iface: &str) {
    use std::io::Write;

    let anchor = pf_anchor(iface);
    let rule = format!(
        "pass in on {iface} inet proto icmp icmp-type echo-request keep state\n\
         pass in on {iface} inet6 proto icmp6 icmp6-type echoreq keep state\n"
    );
    let mut child = match std::process::Command::new("pfctl")
        .args(["-a", &anchor, "-f", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            warn!(iface, %error, "无法启动 pfctl，跳过 WireGuard ICMP 放行");
            return;
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(rule.as_bytes()).is_err() {
            warn!(iface, "写入 pfctl 规则失败");
            return;
        }
    }
    if !child.wait().map(|status| status.success()).unwrap_or(false) {
        warn!(iface, "pfctl 加载 WireGuard ICMP 规则失败（可能无权限）");
        return;
    }

    // `pfctl -E` 只是启用 pf 并返回引用计数 token；如果 pf 已经启用也安全。
    let output = std::process::Command::new("pfctl")
        .arg("-E")
        .output()
        .ok()
        .filter(|output| output.status.success());
    if let Some(output) = output {
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if let Some(token) = text
            .lines()
            .find_map(|line| line.split_once("Token :").map(|(_, value)| value.trim()))
        {
            if let Some(mut slot) = PF_TOKEN
                .get_or_init(|| std::sync::Mutex::new(None))
                .lock()
                .ok()
            {
                *slot = Some(token.to_owned());
            }
        }
    }
    info!(iface, anchor = %anchor, "已添加 WireGuard ICMP 防火墙规则");
}

#[cfg(target_os = "macos")]
static PF_TOKEN: std::sync::OnceLock<std::sync::Mutex<Option<String>>> = std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
fn remove_icmp_impl(iface: &str) {
    let anchor = pf_anchor(iface);
    let _ = std::process::Command::new("pfctl")
        .args(["-a", &anchor, "-F", "rules"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    if let Some(mut slot) = PF_TOKEN
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
        .ok()
    {
        if let Some(token) = slot.take() {
            let _ = std::process::Command::new("pfctl")
                .args(["-X", &token])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
    debug!(iface, anchor = %anchor, "已删除 WireGuard ICMP 防火墙规则");
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn allow_icmp_impl(_iface: &str) {
    // Android/iOS：TUN 由宿主 App 提供，防火墙也由 App/系统管理。
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn remove_icmp_impl(_iface: &str) {}

/// 为动态发布入口放行外部访问。
pub fn allow_publish_port(proto: &str, port: u16) {
    #[cfg(windows)]
    {
        if port == 0 {
            return;
        }
        let proto = if proto.eq_ignore_ascii_case("udp") {
            "UDP"
        } else {
            "TCP"
        };
        let name = format!("TaroMesh-Publish-{proto}-{port}");
        // 清理异常退出可能留下的同名规则。
        let _ = netsh(&[
            "advfirewall",
            "firewall",
            "delete",
            "rule",
            &format!("name={name}"),
        ]);
        let ok = netsh(&[
            "advfirewall",
            "firewall",
            "add",
            "rule",
            &format!("name={name}"),
            "dir=in",
            "action=allow",
            &format!("protocol={proto}"),
            &format!("localport={port}"),
            "profile=any",
            "enable=yes",
        ]);
        if ok {
            info!(proto, port, rule = %name, "已放行发布入口防火墙端口");
        } else {
            warn!(
                proto,
                port,
                rule = %name,
                "添加发布入口防火墙规则失败（可能无管理员权限），请检查 Windows 防火墙"
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (proto, port);
    }
}

/// 删除动态发布入口的防火墙规则。
pub fn remove_publish_port(proto: &str, port: u16) {
    #[cfg(windows)]
    {
        if port == 0 {
            return;
        }
        let proto = if proto.eq_ignore_ascii_case("udp") {
            "UDP"
        } else {
            "TCP"
        };
        let name = format!("TaroMesh-Publish-{proto}-{port}");
        let _ = netsh(&[
            "advfirewall",
            "firewall",
            "delete",
            "rule",
            &format!("name={name}"),
        ]);
        debug!(proto, port, rule = %name, "已删除发布入口防火墙规则");
    }
    #[cfg(not(windows))]
    {
        let _ = (proto, port);
    }
}
