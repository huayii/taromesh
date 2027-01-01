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

// —— OpenWrt 防火墙规划（纯逻辑）——
// 不直接调用 uci，因此可以在开发机（Windows）上做单元测试。

/// TaroMesh 虚拟 IPv4 网段。SNAT 只匹配来自组网虚拟网段的流量，
/// 不影响 LAN/WAN 之间原本的转发。
#[cfg(any(target_os = "linux", test))]
const OPENWRT_MESH_SOURCE_CIDR: &str = "100.64.0.0/10";

/// fw3 无法使用 `config nat`；新版 LuCI 防火墙页还会把 redirect SNAT 自动迁移成
/// fw4 的 `config nat`（在 fw3 上不生效，reload 后规则消失）。因此 fw3 用自定义
/// include 脚本直接维护 iptables 规则：LuCI 不会迁移 include，脚本在每次
/// firewall reload 后重新执行。
#[cfg(any(target_os = "linux", test))]
const OPENWRT_FW3_SNAT_SCRIPT_PATH: &str = "/etc/taromesh/firewall-mesh-snat.sh";

#[cfg(any(target_os = "linux", test))]
const OPENWRT_FW3_SNAT_SCRIPT: &str = r#"#!/bin/sh
# TaroMesh: 来自组网虚拟网段的流量从 LAN 出口 SNAT，解决 LAN 侧主机的回程路由
# 与主机防火墙只放行同网段 ICMP 的问题。由 taromesh 自动维护。
iptables -w -t nat -C postrouting_lan_rule -s 100.64.0.0/10 -m comment --comment "TaroMesh-SNAT-LAN" -j MASQUERADE 2>/dev/null || \
  iptables -w -t nat -I postrouting_lan_rule -s 100.64.0.0/10 -m comment --comment "TaroMesh-SNAT-LAN" -j MASQUERADE
"#;

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
enum FirewallOp {
    Set { key: String, value: String },
    AddList { key: String, value: String },
    Delete { key: String },
}

#[cfg(any(target_os = "linux", test))]
impl FirewallOp {
    fn set(key: &str, value: &str) -> Self {
        Self::Set {
            key: key.to_owned(),
            value: value.to_owned(),
        }
    }

    fn add_list(key: &str, value: &str) -> Self {
        Self::AddList {
            key: key.to_owned(),
            value: value.to_owned(),
        }
    }

    fn delete(key: &str) -> Self {
        Self::Delete {
            key: key.to_owned(),
        }
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ForwardingState {
    exists: bool,
    src: Option<String>,
    dest: Option<String>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct NatState {
    section_type: Option<String>,
    name: Option<String>,
    src: Option<String>,
    dest: Option<String>,
    dest_ip: Option<String>,
    proto: Option<String>,
    family: Option<String>,
    src_ip: Option<String>,
    target: Option<String>,
    /// fw3 用 `src_dip`，fw4 用 `snat_ip`。
    rewrite_ip: Option<String>,
    /// fw3 include 段的 `path`。
    path: Option<String>,
    /// fw3 include 的 `reload`：脚本写入内部链，必须随 firewall reload 重跑。
    reload: Option<String>,
}

#[cfg(any(target_os = "linux", test))]
impl NatState {
    fn value(&self, option: &str) -> Option<&str> {
        match option {
            "name" => self.name.as_deref(),
            "src" => self.src.as_deref(),
            "dest" => self.dest.as_deref(),
            "dest_ip" => self.dest_ip.as_deref(),
            "proto" => self.proto.as_deref(),
            "family" => self.family.as_deref(),
            "src_ip" => self.src_ip.as_deref(),
            "target" => self.target.as_deref(),
            "src_dip" | "snat_ip" => self.rewrite_ip.as_deref(),
            "path" => self.path.as_deref(),
            "reload" => self.reload.as_deref(),
            _ => None,
        }
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Default)]
struct OpenWrtFirewallState {
    zone_type: Option<String>,
    nodedock_exists: bool,
    zone_input: Option<String>,
    zone_output: Option<String>,
    zone_forward: Option<String>,
    devices: Vec<String>,
    has_lan_zone: bool,
    has_wan_zone: bool,
    fwd_lan: ForwardingState,
    fwd_mesh: ForwardingState,
    fwd_wan: ForwardingState,
    snat_lan: NatState,
    /// 名字属于 TaroMesh、但不是我们维护的 `taromesh_snat_lan` 的残留 nat 段
    /// （例如新版 LuCI 迁移生成的匿名 `@nat[0]`），按删除顺序排列。
    stale_nat_sections: Vec<String>,
    fw4: bool,
    lan: Option<LanNetwork>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct FirewallPlan {
    /// `firewall.taromesh` 被非 zone 配置占用，不能自动维护。
    conflict: bool,
    /// 无法确定 LAN 的 IPv4 网段，无法生成 fw4 的 `config nat`。
    missing_lan_network: bool,
    ops: Vec<FirewallOp>,
}

#[cfg(any(target_os = "linux", test))]
fn ensure_mesh_snat(
    ops: &mut Vec<FirewallOp>,
    current: &NatState,
    section_type: &str,
    desired: &[(&str, &str)],
) {
    let recreate = match current.section_type.as_deref() {
        Some(existing) if existing != section_type => {
            ops.push(FirewallOp::delete("firewall.taromesh_snat_lan"));
            true
        }
        _ => false,
    };
    let exists_after = current.section_type.is_some() && !recreate;
    if !exists_after {
        ops.push(FirewallOp::set("firewall.taromesh_snat_lan", section_type));
    }
    for (option, want) in desired {
        if exists_after && current.value(option) == Some(*want) {
            continue;
        }
        ops.push(FirewallOp::set(
            &format!("firewall.taromesh_snat_lan.{option}"),
            want,
        ));
    }
}

#[cfg(any(target_os = "linux", test))]
fn ensure_forwarding(
    ops: &mut Vec<FirewallOp>,
    section: &str,
    src: &str,
    dest: &str,
    current: &ForwardingState,
) {
    if !current.exists {
        ops.push(FirewallOp::set(
            &format!("firewall.{section}"),
            "forwarding",
        ));
        ops.push(FirewallOp::set(&format!("firewall.{section}.src"), src));
        ops.push(FirewallOp::set(&format!("firewall.{section}.dest"), dest));
        return;
    }
    if current.src.as_deref() != Some(src) {
        ops.push(FirewallOp::set(&format!("firewall.{section}.src"), src));
    }
    if current.dest.as_deref() != Some(dest) {
        ops.push(FirewallOp::set(&format!("firewall.{section}.dest"), dest));
    }
}

#[cfg(any(target_os = "linux", test))]
fn plan_openwrt_firewall(iface: &str, st: &OpenWrtFirewallState) -> FirewallPlan {
    let mut plan = FirewallPlan::default();
    match st.zone_type.as_deref() {
        Some("zone") => {}
        Some(_) => {
            plan.conflict = true;
            return plan;
        }
        None => {
            plan.ops.push(FirewallOp::set("firewall.taromesh", "zone"));
            plan.ops
                .push(FirewallOp::set("firewall.taromesh.name", "taromesh"));
            // fw3/fw4 的区域 masq 作用在“离开该区域”的方向（POSTROUTING -o 区域设备）。
            // 不能给 taromesh 区域开 masq：那会改写 LAN→mesh 的源地址，却解决不了
            // mesh→LAN 的回程。mesh→LAN 的 SNAT 在下面用 LAN 出口的 SNAT 完成。
            plan.ops
                .push(FirewallOp::set("firewall.taromesh.masq", "0"));
            plan.ops
                .push(FirewallOp::set("firewall.taromesh.mtu_fix", "0"));
        }
    }
    // LuCI 的新版防火墙页会把 SNAT 在 redirect/nat 之间迁移；在 fw3 上迁移出来的
    // `config nat` 不被 fw3 支持。清理名字属于我们的残留 nat 段（executor 已按
    // @nat[N] 索引从大到小排好，避免删除后索引偏移）。
    for section in &st.stale_nat_sections {
        plan.ops
            .push(FirewallOp::delete(&format!("firewall.{section}")));
    }
    for (option, current) in [
        ("input", &st.zone_input),
        ("output", &st.zone_output),
        ("forward", &st.zone_forward),
    ] {
        if current.as_deref() != Some("ACCEPT") {
            plan.ops.push(FirewallOp::set(
                &format!("firewall.taromesh.{option}"),
                "ACCEPT",
            ));
        }
    }
    // 旧版本把设备写到 `firewall.nodedock.device`（改名前的域名残留）。那个节
    // 不是 zone，接口因此没落进任何区域，入向包被默认策略丢掉（刷机实测）。
    // 删掉旧节，统一只维护 `firewall.taromesh.device`。
    if st.nodedock_exists {
        plan.ops.push(FirewallOp::delete("firewall.nodedock"));
    }
    // 设备必须挂到 **zone 自己** 的 device 列表上：区域建好但没有 list device，
    // taromeshwg 仍不属于任何区域，fw3/fw4 会按默认 DROP 处理入向流量。
    if !st.devices.iter().any(|device| device == iface) {
        plan.ops
            .push(FirewallOp::add_list("firewall.taromesh.device", iface));
    }
    if st.has_lan_zone {
        // 与 LAN 互通的 forwarding：组网「允许网段」要靠本机转发。
        ensure_forwarding(
            &mut plan.ops,
            "taromesh_fwd_lan",
            "taromesh",
            "lan",
            &st.fwd_lan,
        );
        ensure_forwarding(
            &mut plan.ops,
            "taromesh_fwd_mesh",
            "lan",
            "taromesh",
            &st.fwd_mesh,
        );
        // 回程问题：LAN 侧主机默认网关不一定是本机，源地址保持 100.64.0.0/10
        // 时回包到不了 mesh；部分主机防火墙也只回应同网段 ICMP。把来自 mesh
        // 虚拟网段的流量在 LAN 出口 SNAT/MASQUERADE 成本机 LAN IP。
        //
        // fw3（18.06/19.07/21.02）用 include 脚本 + MASQUERADE（见常量说明）；
        // fw4（22.03+）用独立的 `config nat` 段 + `snat_ip`。
        if st.fw4 {
            match st.lan.as_ref() {
                Some(lan) => {
                    // fw4 的 `config nat` 没有 `dest` 区域选项（实测 23.05 的 fw4
                    // 只认 src/src_ip/dest_ip）；用 `dest_ip=<LAN 网段>` 把 SNAT
                    // 限制在 LAN 出口，避免改写经 WAN 去互联网的 mesh 流量。
                    let desired = [
                        ("name", "TaroMesh-SNAT-LAN"),
                        ("src", "taromesh"),
                        ("dest_ip", lan.cidr.as_str()),
                        ("proto", "all"),
                        ("family", "ipv4"),
                        ("src_ip", OPENWRT_MESH_SOURCE_CIDR),
                        ("target", "SNAT"),
                        ("snat_ip", lan.address.as_str()),
                    ];
                    ensure_mesh_snat(&mut plan.ops, &st.snat_lan, "nat", &desired);
                }
                None => plan.missing_lan_network = true,
            }
        } else {
            ensure_mesh_snat(
                &mut plan.ops,
                &st.snat_lan,
                "include",
                &[("path", OPENWRT_FW3_SNAT_SCRIPT_PATH), ("reload", "1")],
            );
        }
    }
    if st.has_wan_zone {
        // 允许的网段可能落在 WAN 侧（例如上游 198.18.0.0/24）。只有 lan 转发时，
        // 这些包会在 zone_taromesh_forward 末尾被 fw3 默认 REJECT（ping 表现为
        // “无法连到端口”）。wan 区域本身已有 masq，回程会被自动改写。
        ensure_forwarding(
            &mut plan.ops,
            "taromesh_fwd_wan",
            "taromesh",
            "wan",
            &st.fwd_wan,
        );
    }
    plan
}

/// 本机 LAN 的当前 IPv4 地址与网段（fw4 的 SNAT 需要 `snat_ip` 和 `dest_ip`）。
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct LanNetwork {
    address: String,
    cidr: String,
}

#[cfg(any(target_os = "linux", test))]
fn ipv4_netmask_prefix(mask: &str) -> Option<u8> {
    let mask: std::net::Ipv4Addr = mask.trim().parse().ok()?;
    let bits = u32::from(mask);
    let prefix = bits.leading_ones();
    // 非连续掩码（如 255.0.255.0）不是合法前缀。
    if bits.count_ones() != prefix {
        return None;
    }
    u8::try_from(prefix).ok()
}

#[cfg(any(target_os = "linux", test))]
fn ipv4_cidr(address: std::net::Ipv4Addr, prefix: u8) -> String {
    let mask = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    };
    let network = u32::from(address) & mask;
    format!("{}/{}", std::net::Ipv4Addr::from(network), prefix)
}

#[cfg(any(target_os = "linux", test))]
fn parse_lan_network(ipaddr: &str, netmask: Option<&str>) -> Option<LanNetwork> {
    let (literal, prefix) = match ipaddr.trim().split_once('/') {
        Some((address, prefix)) => (address, prefix.parse::<u8>().ok()),
        None => (ipaddr.trim(), None),
    };
    let prefix = prefix.or_else(|| netmask.and_then(ipv4_netmask_prefix))?;
    if prefix > 32 {
        return None;
    }
    let address: std::net::Ipv4Addr = literal.parse().ok()?;
    Some(LanNetwork {
        address: address.to_string(),
        cidr: ipv4_cidr(address, prefix),
    })
}

/// 从 `ubus call network.interface.lan status` 的 JSON 中取当前 IPv4 地址与掩码。
#[cfg(any(target_os = "linux", test))]
fn parse_ubus_lan_network(json: &str) -> Option<LanNetwork> {
    let parsed: serde_json::Value = serde_json::from_str(json).ok()?;
    let addresses = parsed.get("ipv4-address")?.as_array()?;
    let first = addresses.first()?;
    let address = first.get("address")?.as_str()?;
    let prefix = first
        .get("mask")?
        .as_u64()
        .and_then(|mask| u8::try_from(mask).ok())?;
    if prefix > 32 {
        return None;
    }
    let address: std::net::Ipv4Addr = address.parse().ok()?;
    Some(LanNetwork {
        address: address.to_string(),
        cidr: ipv4_cidr(address, prefix),
    })
}

/// 从 `/etc/init.d/firewall` 的内容判断当前生效的是 fw4（true）还是 fw3（false）。
///
/// 23.05 固件里可能同时装有 fw3/fw4 两个二进制（HC-G60 的源码树就是这样），
/// 只看 `/sbin/fw4` 是否存在会误判；init 脚本调用哪个才是实际生效的。
#[cfg(any(target_os = "linux", test))]
fn parse_firewall_generation(init_script: &str) -> Option<bool> {
    if init_script.contains("fw4") {
        Some(true)
    } else if init_script.contains("fw3") {
        Some(false)
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn openwrt_section_type(show: Option<&str>, section: &str) -> Option<String> {
    let prefix = format!("firewall.{section}=");
    show?
        .lines()
        .next()?
        .trim()
        .strip_prefix(&prefix)
        .map(str::to_owned)
}

#[cfg(target_os = "linux")]
fn openwrt_uses_fw4() -> bool {
    if let Ok(init_script) = std::fs::read_to_string("/etc/init.d/firewall") {
        if let Some(fw4) = parse_firewall_generation(&init_script) {
            return fw4;
        }
    }
    std::path::Path::new("/sbin/fw4").exists() || std::path::Path::new("/usr/sbin/fw4").exists()
}

#[cfg(target_os = "linux")]
fn openwrt_read_forwarding(section: &str) -> ForwardingState {
    ForwardingState {
        exists: uci(&["-q", "show", &format!("firewall.{section}")]).is_some(),
        src: uci(&["-q", "get", &format!("firewall.{section}.src")]),
        dest: uci(&["-q", "get", &format!("firewall.{section}.dest")]),
    }
}

#[cfg(target_os = "linux")]
fn openwrt_read_nat(section: &str, fw4: bool) -> NatState {
    let show = uci(&["-q", "show", &format!("firewall.{section}")]);
    let section_type = openwrt_section_type(show.as_deref(), section);
    if section_type.is_none() {
        return NatState::default();
    }
    let rewrite_option = if fw4 { "snat_ip" } else { "src_dip" };
    NatState {
        section_type,
        name: uci(&["-q", "get", &format!("firewall.{section}.name")]),
        src: uci(&["-q", "get", &format!("firewall.{section}.src")]),
        dest: uci(&["-q", "get", &format!("firewall.{section}.dest")]),
        dest_ip: uci(&["-q", "get", &format!("firewall.{section}.dest_ip")]),
        proto: uci(&["-q", "get", &format!("firewall.{section}.proto")]),
        family: uci(&["-q", "get", &format!("firewall.{section}.family")]),
        src_ip: uci(&["-q", "get", &format!("firewall.{section}.src_ip")]),
        target: uci(&["-q", "get", &format!("firewall.{section}.target")]),
        rewrite_ip: uci(&["-q", "get", &format!("firewall.{section}.{rewrite_option}")]),
        path: uci(&["-q", "get", &format!("firewall.{section}.path")]),
        reload: uci(&["-q", "get", &format!("firewall.{section}.reload")]),
    }
}

#[cfg(target_os = "linux")]
fn openwrt_stale_nat_sections() -> Vec<String> {
    let Some(show) = uci(&["-q", "show", "firewall"]) else {
        return Vec::new();
    };
    let mut sections: Vec<(usize, String)> = Vec::new();
    for line in show.lines() {
        let Some(key) = line.trim().strip_suffix("=nat") else {
            continue;
        };
        let Some(section) = key.strip_prefix("firewall.") else {
            continue;
        };
        if section == "taromesh_snat_lan" {
            continue;
        }
        if uci(&["-q", "get", &format!("firewall.{section}.name")]).as_deref()
            != Some("TaroMesh-SNAT-LAN")
        {
            continue;
        }
        // 匿名段只能按 @nat[N] 删除；删除会让后面的索引前移，所以从大到小排。
        let index = section
            .strip_prefix("@nat[")
            .and_then(|value| value.strip_suffix(']'))
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        sections.push((index, section.to_owned()));
    }
    sections.sort_by_key(|(index, _)| *index);
    sections
        .into_iter()
        .rev()
        .map(|(_, section)| section)
        .collect()
}

#[cfg(target_os = "linux")]
fn write_openwrt_fw3_snat_script() -> std::io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;

    let path = std::path::Path::new(OPENWRT_FW3_SNAT_SCRIPT_PATH);
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == OPENWRT_FW3_SNAT_SCRIPT {
            return Ok(false);
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, OPENWRT_FW3_SNAT_SCRIPT)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    Ok(true)
}

#[cfg(target_os = "linux")]
fn openwrt_lan_network() -> Option<LanNetwork> {
    if let Some(ipaddr) = uci(&["-q", "get", "network.lan.ipaddr"]) {
        let netmask = uci(&["-q", "get", "network.lan.netmask"]);
        if let Some(network) = parse_lan_network(&ipaddr, netmask.as_deref()) {
            return Some(network);
        }
    }
    // LAN 为 DHCP 客户端时 UCI 里没有固定地址，向 ubus 查询当前 IPv4。
    let output = std::process::Command::new("ubus")
        .args(["call", "network.interface.lan", "status"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_ubus_lan_network(&String::from_utf8_lossy(&output.stdout))
}

/// 在 OpenWrt 上维护 `taromesh` 防火墙区域；已经就绪返回 true。
#[cfg(target_os = "linux")]
fn openwrt_ensure_zone(iface: &str) -> bool {
    use std::path::Path;

    let fw4 = openwrt_uses_fw4();
    let is_openwrt = Path::new("/etc/config/firewall").exists()
        && (fw4 || Path::new("/sbin/fw3").exists() || Path::new("/usr/sbin/fw3").exists());
    if !is_openwrt {
        // 不是 OpenWrt（或没有 fw3/fw4）：走 iptables。
        return false;
    }
    let has_lan_zone = openwrt_has_zone("lan");
    // fw3 的 SNAT 依赖 include 脚本；脚本丢失/被改时要重写并触发一次 reload。
    let mut script_changed = false;
    if !fw4 && has_lan_zone {
        match write_openwrt_fw3_snat_script() {
            Ok(changed) => script_changed = changed,
            Err(error) => {
                warn!(
                    iface,
                    %error,
                    path = OPENWRT_FW3_SNAT_SCRIPT_PATH,
                    "写入 OpenWrt fw3 SNAT 脚本失败，mesh→LAN 的 SNAT 可能不生效"
                );
            }
        }
    }
    let zone_show = uci(&["-q", "show", "firewall.taromesh"]);
    let state = OpenWrtFirewallState {
        zone_type: openwrt_section_type(zone_show.as_deref(), "taromesh"),
        nodedock_exists: uci(&["-q", "show", "firewall.nodedock"]).is_some(),
        zone_input: uci(&["-q", "get", "firewall.taromesh.input"]),
        zone_output: uci(&["-q", "get", "firewall.taromesh.output"]),
        zone_forward: uci(&["-q", "get", "firewall.taromesh.forward"]),
        devices: uci(&["-q", "get", "firewall.taromesh.device"])
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
        has_lan_zone,
        has_wan_zone: openwrt_has_zone("wan"),
        fwd_lan: openwrt_read_forwarding("taromesh_fwd_lan"),
        fwd_mesh: openwrt_read_forwarding("taromesh_fwd_mesh"),
        fwd_wan: openwrt_read_forwarding("taromesh_fwd_wan"),
        snat_lan: openwrt_read_nat("taromesh_snat_lan", fw4),
        stale_nat_sections: openwrt_stale_nat_sections(),
        fw4,
        lan: openwrt_lan_network(),
    };
    let plan = plan_openwrt_firewall(iface, &state);
    if plan.conflict {
        warn!(
            iface,
            "firewall.taromesh 已被其它配置占用，跳过自动防火墙区域"
        );
        return false;
    }
    if plan.missing_lan_network {
        warn!(
            iface,
            "无法确定 LAN 的 IPv4 网段，跳过 fw4 的 mesh→LAN SNAT（LAN 侧主机的回程路由可能需要手工配置）"
        );
    }
    if plan.ops.is_empty() && !script_changed {
        return true;
    }
    for op in &plan.ops {
        match op {
            FirewallOp::Set { key, value } => {
                let _ = uci(&["set", &format!("{key}={value}")]);
            }
            FirewallOp::AddList { key, value } => {
                let _ = uci(&["add_list", &format!("{key}={value}")]);
            }
            FirewallOp::Delete { key } => {
                let _ = uci(&["delete", key]);
            }
        }
    }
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
            "已更新 OpenWrt 防火墙（taromesh 区域、LAN/WAN 转发与 LAN SNAT）"
        );
    } else {
        warn!(
            iface,
            "防火墙配置已写入 /etc/config/firewall，但 reload 失败"
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    const IFACE: &str = "taromeshwg";

    fn lan_network() -> LanNetwork {
        LanNetwork {
            address: "198.18.10.251".to_owned(),
            cidr: "198.18.10.0/24".to_owned(),
        }
    }

    fn base_state() -> OpenWrtFirewallState {
        OpenWrtFirewallState {
            has_lan_zone: true,
            has_wan_zone: true,
            lan: Some(lan_network()),
            fw4: false,
            ..Default::default()
        }
    }

    fn has_set(plan: &FirewallPlan, key: &str, value: &str) -> bool {
        plan.ops
            .iter()
            .any(|op| matches!(op, FirewallOp::Set { key: k, value: v } if k == key && v == value))
    }

    fn has_list_add(plan: &FirewallPlan, key: &str, value: &str) -> bool {
        plan.ops.iter().any(
            |op| matches!(op, FirewallOp::AddList { key: k, value: v } if k == key && v == value),
        )
    }

    fn has_delete(plan: &FirewallPlan, key: &str) -> bool {
        plan.ops
            .iter()
            .any(|op| matches!(op, FirewallOp::Delete { key: k } if k == key))
    }

    fn apply_ops(state: &mut OpenWrtFirewallState, ops: &[FirewallOp]) {
        for op in ops {
            match op {
                FirewallOp::Set { key, value } => match key.as_str() {
                    "firewall.taromesh" => state.zone_type = Some(value.clone()),
                    "firewall.taromesh.input" => state.zone_input = Some(value.clone()),
                    "firewall.taromesh.output" => state.zone_output = Some(value.clone()),
                    "firewall.taromesh.forward" => state.zone_forward = Some(value.clone()),
                    "firewall.taromesh_fwd_lan" => state.fwd_lan.exists = true,
                    "firewall.taromesh_fwd_lan.src" => state.fwd_lan.src = Some(value.clone()),
                    "firewall.taromesh_fwd_lan.dest" => state.fwd_lan.dest = Some(value.clone()),
                    "firewall.taromesh_fwd_mesh" => state.fwd_mesh.exists = true,
                    "firewall.taromesh_fwd_mesh.src" => state.fwd_mesh.src = Some(value.clone()),
                    "firewall.taromesh_fwd_mesh.dest" => state.fwd_mesh.dest = Some(value.clone()),
                    "firewall.taromesh_fwd_wan" => state.fwd_wan.exists = true,
                    "firewall.taromesh_fwd_wan.src" => state.fwd_wan.src = Some(value.clone()),
                    "firewall.taromesh_fwd_wan.dest" => state.fwd_wan.dest = Some(value.clone()),
                    "firewall.taromesh_snat_lan" => {
                        state.snat_lan = NatState {
                            section_type: Some(value.clone()),
                            ..Default::default()
                        };
                    }
                    other => {
                        if let Some(option) = other.strip_prefix("firewall.taromesh_snat_lan.") {
                            match option {
                                "name" => state.snat_lan.name = Some(value.clone()),
                                "src" => state.snat_lan.src = Some(value.clone()),
                                "dest" => state.snat_lan.dest = Some(value.clone()),
                                "dest_ip" => state.snat_lan.dest_ip = Some(value.clone()),
                                "proto" => state.snat_lan.proto = Some(value.clone()),
                                "family" => state.snat_lan.family = Some(value.clone()),
                                "src_ip" => state.snat_lan.src_ip = Some(value.clone()),
                                "target" => state.snat_lan.target = Some(value.clone()),
                                "src_dip" | "snat_ip" => {
                                    state.snat_lan.rewrite_ip = Some(value.clone())
                                }
                                "path" => state.snat_lan.path = Some(value.clone()),
                                "reload" => state.snat_lan.reload = Some(value.clone()),
                                _ => {}
                            }
                        }
                    }
                },
                FirewallOp::AddList { key, value } => {
                    if key == "firewall.taromesh.device"
                        && !state.devices.iter().any(|device| device == value)
                    {
                        state.devices.push(value.clone());
                    }
                }
                FirewallOp::Delete { key } => match key.as_str() {
                    "firewall.nodedock" => state.nodedock_exists = false,
                    "firewall.taromesh_snat_lan" => state.snat_lan = NatState::default(),
                    other => {
                        if let Some(section) = other.strip_prefix("firewall.") {
                            state
                                .stale_nat_sections
                                .retain(|candidate| candidate != section);
                        }
                    }
                },
            }
        }
    }

    #[test]
    fn fresh_box_gets_lan_wan_forwarding_and_restricted_snat() {
        let plan = plan_openwrt_firewall(IFACE, &base_state());
        assert!(!plan.conflict);
        // 区域 masq 不是 mesh→LAN 的 SNAT；taromesh 自己的 masq 必须保持关闭。
        assert!(has_set(&plan, "firewall.taromesh.masq", "0"));
        assert!(!plan.ops.iter().any(|op| matches!(
            op,
            FirewallOp::Set { key, value } if key.ends_with(".masq") && value == "1"
        )));
        assert!(has_set(&plan, "firewall.taromesh_fwd_lan", "forwarding"));
        assert!(has_set(&plan, "firewall.taromesh_fwd_mesh", "forwarding"));
        assert!(has_set(&plan, "firewall.taromesh_fwd_wan", "forwarding"));
        // fw3 用 include 脚本（不会被新版 LuCI 迁移成 fw3 不认的 config nat）。
        assert!(has_set(&plan, "firewall.taromesh_snat_lan", "include"));
        assert!(has_set(
            &plan,
            "firewall.taromesh_snat_lan.path",
            OPENWRT_FW3_SNAT_SCRIPT_PATH
        ));
        assert!(has_set(&plan, "firewall.taromesh_snat_lan.reload", "1"));
        assert!(OPENWRT_FW3_SNAT_SCRIPT.contains(OPENWRT_MESH_SOURCE_CIDR));
        assert!(OPENWRT_FW3_SNAT_SCRIPT.contains("postrouting_lan_rule"));
        assert!(OPENWRT_FW3_SNAT_SCRIPT.contains("MASQUERADE"));
        assert!(!OPENWRT_FW3_SNAT_SCRIPT.contains("198.18.10.251"));
        assert!(has_list_add(&plan, "firewall.taromesh.device", IFACE));
    }

    #[test]
    fn fw4_uses_nat_section_with_snat_ip() {
        let mut st = base_state();
        st.fw4 = true;
        let plan = plan_openwrt_firewall(IFACE, &st);
        assert!(has_set(&plan, "firewall.taromesh_snat_lan", "nat"));
        assert!(has_set(
            &plan,
            "firewall.taromesh_snat_lan.snat_ip",
            "198.18.10.251"
        ));
        assert!(has_set(
            &plan,
            "firewall.taromesh_snat_lan.dest_ip",
            "198.18.10.0/24"
        ));
        assert!(!plan.ops.iter().any(|op| matches!(
            op,
            FirewallOp::Set { key, .. } if key == "firewall.taromesh_snat_lan.src_dip"
        )));
        // firewall4 的 config nat 不认 dest 区域选项，必须用 dest_ip 限定 LAN 出口。
        assert!(!plan.ops.iter().any(|op| matches!(
            op,
            FirewallOp::Set { key, .. } if key == "firewall.taromesh_snat_lan.dest"
        )));
    }

    #[test]
    fn missing_wan_zone_skips_only_wan_forwarding() {
        let mut st = base_state();
        st.has_wan_zone = false;
        let plan = plan_openwrt_firewall(IFACE, &st);
        assert!(!has_set(&plan, "firewall.taromesh_fwd_wan", "forwarding"));
        assert!(has_set(&plan, "firewall.taromesh_fwd_lan", "forwarding"));
    }

    #[test]
    fn missing_lan_zone_skips_snat_and_lan_forwarding() {
        let mut st = base_state();
        st.has_lan_zone = false;
        let plan = plan_openwrt_firewall(IFACE, &st);
        assert!(!has_set(&plan, "firewall.taromesh_fwd_lan", "forwarding"));
        assert!(!has_set(&plan, "firewall.taromesh_fwd_mesh", "forwarding"));
        assert!(!plan.ops.iter().any(|op| matches!(
            op,
            FirewallOp::Set { key, .. } if key.starts_with("firewall.taromesh_snat_lan")
        )));
        assert!(!plan.missing_lan_network);
    }

    #[test]
    fn fw4_unknown_lan_ip_is_reported_without_blocking_forwarding() {
        let mut st = base_state();
        st.fw4 = true;
        st.lan = None;
        let plan = plan_openwrt_firewall(IFACE, &st);
        assert!(plan.missing_lan_network);
        assert!(has_set(&plan, "firewall.taromesh_fwd_lan", "forwarding"));
        assert!(has_set(&plan, "firewall.taromesh_fwd_wan", "forwarding"));
        assert!(!plan.ops.iter().any(|op| matches!(
            op,
            FirewallOp::Set { key, .. } if key.starts_with("firewall.taromesh_snat_lan")
        )));
    }

    #[test]
    fn fw3_snat_does_not_need_lan_network() {
        let mut st = base_state();
        st.lan = None;
        let plan = plan_openwrt_firewall(IFACE, &st);
        assert!(!plan.missing_lan_network);
        assert!(has_set(&plan, "firewall.taromesh_snat_lan", "include"));
        assert!(has_set(
            &plan,
            "firewall.taromesh_snat_lan.path",
            OPENWRT_FW3_SNAT_SCRIPT_PATH
        ));
        assert!(has_set(&plan, "firewall.taromesh_snat_lan.reload", "1"));
    }

    /// 回归：fw3 include 只写了 path、没有 `reload '1'` 时，客户端调用
    /// `/etc/init.d/firewall reload` 会跳过内链脚本，SNAT 规则不会生效。
    #[test]
    fn fw3_snat_include_without_reload_is_repaired() {
        let mut st = base_state();
        st.snat_lan = NatState {
            section_type: Some("include".to_owned()),
            path: Some(OPENWRT_FW3_SNAT_SCRIPT_PATH.to_owned()),
            ..Default::default()
        };
        let plan = plan_openwrt_firewall(IFACE, &st);
        assert!(has_set(&plan, "firewall.taromesh_snat_lan.reload", "1"));
        // path 已存在时只补 reload，不重建整段。
        assert!(!has_set(&plan, "firewall.taromesh_snat_lan", "include"));
    }

    #[test]
    fn migrated_anonymous_nat_section_is_deleted() {
        let mut st = base_state();
        st.stale_nat_sections = vec!["@nat[0]".to_owned()];
        let plan = plan_openwrt_firewall(IFACE, &st);
        assert!(has_delete(&plan, "firewall.@nat[0]"));
        assert!(has_set(&plan, "firewall.taromesh_snat_lan", "include"));
    }

    #[test]
    fn occupied_taromesh_section_blocks_changes() {
        let mut st = base_state();
        st.zone_type = Some("rule".to_owned());
        let plan = plan_openwrt_firewall(IFACE, &st);
        assert!(plan.conflict);
        assert!(plan.ops.is_empty());
    }

    #[test]
    fn existing_wrong_forwarding_is_repaired_without_recreating_section() {
        let mut st = base_state();
        st.fwd_lan = ForwardingState {
            exists: true,
            src: Some("taromesh".to_owned()),
            dest: Some("lan".to_owned()),
        };
        st.fwd_wan = ForwardingState {
            exists: true,
            src: Some("lan".to_owned()),
            dest: Some("taromesh".to_owned()),
        };
        let plan = plan_openwrt_firewall(IFACE, &st);
        assert!(has_set(&plan, "firewall.taromesh_fwd_wan.src", "taromesh"));
        assert!(has_set(&plan, "firewall.taromesh_fwd_wan.dest", "wan"));
        assert!(!has_set(&plan, "firewall.taromesh_fwd_wan", "forwarding"));
        assert!(!plan.ops.iter().any(|op| matches!(
            op,
            FirewallOp::Set { key, .. } if key.starts_with("firewall.taromesh_fwd_lan")
        )));
    }

    #[test]
    fn wrong_snat_section_type_is_replaced() {
        let mut st = base_state();
        st.snat_lan = NatState {
            section_type: Some("rule".to_owned()),
            src: Some("taromesh".to_owned()),
            ..Default::default()
        };
        let plan = plan_openwrt_firewall(IFACE, &st);
        assert!(has_delete(&plan, "firewall.taromesh_snat_lan"));
        assert!(has_set(&plan, "firewall.taromesh_snat_lan", "include"));
        assert!(has_set(
            &plan,
            "firewall.taromesh_snat_lan.path",
            OPENWRT_FW3_SNAT_SCRIPT_PATH
        ));
    }

    #[test]
    fn already_configured_box_needs_no_changes() {
        let mut st = OpenWrtFirewallState {
            zone_type: Some("zone".to_owned()),
            zone_input: Some("ACCEPT".to_owned()),
            zone_output: Some("ACCEPT".to_owned()),
            zone_forward: Some("ACCEPT".to_owned()),
            devices: vec![IFACE.to_owned()],
            has_lan_zone: true,
            has_wan_zone: true,
            fwd_lan: ForwardingState {
                exists: true,
                src: Some("taromesh".to_owned()),
                dest: Some("lan".to_owned()),
            },
            fwd_mesh: ForwardingState {
                exists: true,
                src: Some("lan".to_owned()),
                dest: Some("taromesh".to_owned()),
            },
            fwd_wan: ForwardingState {
                exists: true,
                src: Some("taromesh".to_owned()),
                dest: Some("wan".to_owned()),
            },
            snat_lan: NatState {
                section_type: Some("include".to_owned()),
                path: Some(OPENWRT_FW3_SNAT_SCRIPT_PATH.to_owned()),
                reload: Some("1".to_owned()),
                ..Default::default()
            },
            fw4: false,
            lan: Some(lan_network()),
            nodedock_exists: false,
            stale_nat_sections: Vec::new(),
        };
        let plan = plan_openwrt_firewall(IFACE, &st);
        assert!(!plan.conflict);
        assert!(plan.ops.is_empty(), "{:?}", plan.ops);
        apply_ops(&mut st, &plan.ops);
        assert!(plan_openwrt_firewall(IFACE, &st).ops.is_empty());
    }

    /// 枚举区域/平台/初始状态组合：应用一次规划后再次规划必须不再产生操作。
    #[test]
    fn planning_is_idempotent_across_zone_and_platform_shapes() {
        let mut checked = 0;
        for has_lan in [false, true] {
            for has_wan in [false, true] {
                for fw4 in [false, true] {
                    for lan_ip in [None, Some("198.18.10.251")] {
                        for seed in 0..5 {
                            let mut st = OpenWrtFirewallState {
                                has_lan_zone: has_lan,
                                has_wan_zone: has_wan,
                                fw4,
                                lan: lan_ip.map(|address| LanNetwork {
                                    address: address.to_owned(),
                                    cidr: "198.18.10.0/24".to_owned(),
                                }),
                                ..Default::default()
                            };
                            match seed {
                                1 => {
                                    st.devices = vec![IFACE.to_owned()];
                                    st.nodedock_exists = true;
                                }
                                2 => {
                                    st.fwd_lan = ForwardingState {
                                        exists: true,
                                        src: Some("lan".to_owned()),
                                        dest: Some("taromesh".to_owned()),
                                    };
                                    st.fwd_mesh = ForwardingState {
                                        exists: true,
                                        src: Some("taromesh".to_owned()),
                                        dest: Some("lan".to_owned()),
                                    };
                                    st.fwd_wan = ForwardingState {
                                        exists: true,
                                        src: Some("lan".to_owned()),
                                        dest: Some("taromesh".to_owned()),
                                    };
                                }
                                3 => {
                                    st.zone_type = Some("zone".to_owned());
                                    st.zone_input = Some("ACCEPT".to_owned());
                                    st.zone_output = Some("ACCEPT".to_owned());
                                    st.zone_forward = Some("ACCEPT".to_owned());
                                    st.snat_lan = NatState {
                                        section_type: Some("rule".to_owned()),
                                        ..Default::default()
                                    };
                                }
                                4 => {
                                    st.zone_type = Some("zone".to_owned());
                                    st.snat_lan = if fw4 {
                                        NatState {
                                            section_type: Some("nat".to_owned()),
                                            src: Some("taromesh".to_owned()),
                                            dest_ip: Some("198.18.10.0/24".to_owned()),
                                            proto: Some("all".to_owned()),
                                            family: Some("ipv4".to_owned()),
                                            src_ip: Some("100.64.0.0/10".to_owned()),
                                            target: Some("SNAT".to_owned()),
                                            rewrite_ip: Some("198.18.10.251".to_owned()),
                                            ..Default::default()
                                        }
                                    } else {
                                        NatState {
                                            section_type: Some("include".to_owned()),
                                            path: Some(OPENWRT_FW3_SNAT_SCRIPT_PATH.to_owned()),
                                            reload: Some("1".to_owned()),
                                            ..Default::default()
                                        }
                                    };
                                }
                                _ => {}
                            }
                            let first = plan_openwrt_firewall(IFACE, &st);
                            assert!(!first.conflict);
                            apply_ops(&mut st, &first.ops);
                            let second = plan_openwrt_firewall(IFACE, &st);
                            assert!(
                                second.ops.is_empty(),
                                "seed={seed} has_lan={has_lan} has_wan={has_wan} fw4={fw4} lan_ip={lan_ip:?} second={second:?}"
                            );
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(checked, 2 * 2 * 2 * 2 * 5);
    }

    #[test]
    fn mesh_source_cidr_matches_virtual_ip_pool() {
        let expected = format!(
            "{}/{}",
            common::format_ipv4(common::VIRTUAL_IP_CGNAT_BASE),
            common::VIRTUAL_IP_PREFIX_LEN
        );
        assert_eq!(OPENWRT_MESH_SOURCE_CIDR, expected);
    }

    #[test]
    fn firewall_generation_follows_active_init_script() {
        assert_eq!(
            parse_firewall_generation("#!/bin/sh\nfw4 -q start\n"),
            Some(true)
        );
        assert_eq!(
            parse_firewall_generation("#!/bin/sh\nfw3 -q start\n"),
            Some(false)
        );
        assert_eq!(parse_firewall_generation("#!/bin/sh\necho hi\n"), None);
    }

    /// 5 种在产固件 + NanoPi IPK 的基线：
    /// zbt-we826-16M / zbt-wg3526-16M（19.07.10）、minibox-v1 / zbt-we1526（18.06.9）、
    /// NanoPi-R2S（19.07.1 IPK）都是 fw3；HC-G60（23.05）是 fw4。
    /// 每台都必须补 taromesh→wan 转发，并只在 LAN 出口对 mesh 源网段做 SNAT。
    #[test]
    fn five_firmwares_and_nanopi_ipk_baselines_are_covered() {
        for (device, fw4) in [
            ("zbt-we826-16M 19.07.10 fw3", false),
            ("zbt-wg3526-16M 19.07.10 fw3", false),
            ("minibox-v1 18.06.9 fw3", false),
            ("zbt-we1526 18.06.9 fw3", false),
            ("nanopi-r2s 19.07.1 IPK fw3", false),
            ("hc-g60 23.05 fw4", true),
        ] {
            let mut st = base_state();
            st.fw4 = fw4;
            // 这些固件/镜像的 LAN 默认都是 198.18.10.251/24。
            st.lan = Some(lan_network());
            let plan = plan_openwrt_firewall(IFACE, &st);
            assert!(
                has_set(&plan, "firewall.taromesh_fwd_lan", "forwarding"),
                "{device}: 缺 taromesh→lan 转发"
            );
            assert!(
                has_set(&plan, "firewall.taromesh_fwd_wan", "forwarding"),
                "{device}: 缺 taromesh→wan 转发"
            );
            if fw4 {
                assert!(
                    has_set(&plan, "firewall.taromesh_snat_lan", "nat"),
                    "{device}: 应为 fw4 config nat"
                );
                assert!(
                    has_set(
                        &plan,
                        "firewall.taromesh_snat_lan.snat_ip",
                        "198.18.10.251"
                    ),
                    "{device}: fw4 SNAT 地址不匹配"
                );
                assert!(
                    has_set(
                        &plan,
                        "firewall.taromesh_snat_lan.dest_ip",
                        "198.18.10.0/24"
                    ),
                    "{device}: fw4 必须用 dest_ip 限定 LAN 网段"
                );
            } else {
                assert!(
                    has_set(&plan, "firewall.taromesh_snat_lan", "include"),
                    "{device}: 应为 fw3 include 脚本"
                );
                assert!(
                    has_set(
                        &plan,
                        "firewall.taromesh_snat_lan.path",
                        OPENWRT_FW3_SNAT_SCRIPT_PATH
                    ),
                    "{device}: fw3 include 路径不对"
                );
            }
            assert!(
                !plan.ops.iter().any(|op| matches!(
                    op,
                    FirewallOp::Set { key, value } if key.ends_with(".masq") && value == "1"
                )),
                "{device}: taromesh 区域不应开 masq"
            );
        }
    }

    #[test]
    fn lan_network_parsing_covers_uci_and_ubus() {
        let expected = lan_network();
        assert_eq!(
            parse_lan_network("198.18.10.251", Some("255.255.255.0")),
            Some(expected.clone())
        );
        assert_eq!(
            parse_lan_network("198.18.10.251/24", None),
            Some(expected.clone())
        );
        assert_eq!(parse_lan_network("198.18.10.251", None), None);
        assert_eq!(
            parse_lan_network("198.18.10.251", Some("255.0.255.0")),
            None
        );
        let json = r#"{"up":true,"ipv4-address":[{"address":"198.18.10.251","mask":24}]}"#;
        assert_eq!(parse_ubus_lan_network(json), Some(expected));
        assert_eq!(parse_ubus_lan_network("{}"), None);
        assert_eq!(parse_ubus_lan_network("not json"), None);
        assert_eq!(
            parse_ubus_lan_network(r#"{"ipv4-address":[{"address":"not-an-ip","mask":24}]}"#),
            None
        );
        assert_eq!(
            parse_ubus_lan_network(r#"{"ipv4-address":[{"address":"198.18.10.251","mask":33}]}"#),
            None
        );
    }
}
