//! OpenWrt 路由功能（feature `openwrt-web`）：「路由功能」页面的后端。

use common::i18n::{tf, tr};
use std::net::IpAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// uci 写入串行锁：并发写同一份 /etc/config 会互相覆盖。
static CONFIG_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const CMD_TIMEOUT: Duration = Duration::from_secs(6);

/// 终端单条命令的超时（`opkg update` 之类的慢命令也够用）。
const EXEC_TIMEOUT: Duration = Duration::from_secs(60);

/// 终端单条命令最多回传的字节数：防止 `cat /dev/zero` 把内存吃光。
const EXEC_MAX_BYTES: usize = 256 * 1024;

// —— 基础命令 ——

/// 执行外部命令（参数数组，不经过 shell）。
pub async fn run(cmd: &str, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut command = tokio::process::Command::new(cmd);
    command.args(args).kill_on_drop(true);
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| tf("{cmd} timed out", &[("cmd", cmd)]))?
        .map_err(|error| {
            tf(
                "{cmd} failed: {error}",
                &[("cmd", cmd), ("error", &error.to_string())],
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(if detail.is_empty() {
            tf(
                "{cmd} exited with code {code}",
                &[
                    ("cmd", cmd),
                    ("code", &format!("{:?}", output.status.code())),
                ],
            )
        } else {
            detail
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// 执行命令并保留非 0 退出码（诊断类命令失败时输出往往仍有价值）。
async fn run_capture(
    cmd: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<(String, String, Option<i32>), String> {
    let mut command = tokio::process::Command::new(cmd);
    command.args(args).kill_on_drop(true);
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| tf("{cmd} timed out", &[("cmd", cmd)]))?
        .map_err(|error| {
            tf(
                "{cmd} failed: {error}",
                &[("cmd", cmd), ("error", &error.to_string())],
            )
        })?;
    Ok((
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code(),
    ))
}

async fn ubus(object: &str, method: &str) -> Result<Value, String> {
    let text = run("ubus", &["call", object, method], Duration::from_secs(5)).await?;
    serde_json::from_str(&text).map_err(|error| {
        tf(
            "Failed to parse {object}.{method}: {error}",
            &[
                ("object", object),
                ("method", method),
                ("error", &error.to_string()),
            ],
        )
    })
}

// —— uci ——

async fn uci_get(key: &str) -> Option<String> {
    // `uci -q get` 在键不存在时返回非 0；用 run 会当错误，这里直接取值。
    let output = tokio::process::Command::new("uci")
        .args(["-q", "get", key])
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!value.is_empty()).then_some(value)
}

async fn uci_set(key: &str, value: &str) -> Result<(), String> {
    run("uci", &["set", &format!("{key}={value}")], CMD_TIMEOUT)
        .await
        .map(|_| ())
}

async fn uci_delete(key: &str) -> Result<(), String> {
    let _ = run("uci", &["-q", "delete", key], CMD_TIMEOUT).await;
    Ok(())
}

async fn uci_add(config: &str, kind: &str) -> Result<String, String> {
    run("uci", &["add", config, kind], CMD_TIMEOUT).await
}

async fn uci_commit(config: &str) -> Result<(), String> {
    run("uci", &["commit", config], CMD_TIMEOUT)
        .await
        .map(|_| ())
}

/// `uci -q show <config>` → [(key, value)]，用于列表读取。
async fn uci_show(config: &str) -> Result<Vec<(String, String)>, String> {
    let text = run("uci", &["-q", "show", config], CMD_TIMEOUT).await?;
    Ok(text
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| {
            (
                key.trim().to_owned(),
                value.trim().trim_matches('\'').to_owned(),
            )
        })
        .collect())
}

/// 找出某类配置节（如 `network` 里的 `route`）的全部节名。
fn sections_of(entries: &[(String, String)], config: &str, kind: &str) -> Vec<String> {
    let prefix = format!("{config}.");
    let mut names: Vec<String> = entries
        .iter()
        .filter(|(_, value)| value == kind)
        .filter_map(|(key, _)| key.strip_prefix(&prefix).map(str::to_owned))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// 从 `uci show` 的键里取节名：`wireless.sta_5g.mode` → `sta_5g`。
fn section_of_key<'a>(key: &'a str, config: &str) -> Option<&'a str> {
    key.strip_prefix(config)?
        .strip_prefix('.')?
        .split('.')
        .next()
}

// —— 校验 ——

fn check_host(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 253 {
        return Err(tr("Hostname/IP is required and must be at most 253 characters").to_owned());
    }
    if value.starts_with('-') {
        return Err(tr("Hostname/IP must not start with a hyphen").to_owned());
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'))
    {
        return Err(tr(
            "Hostname/IP may contain only letters, digits, dots, hyphens, underscores and colons",
        )
        .to_owned());
    }
    Ok(value.to_owned())
}

fn check_ipv4(value: &str) -> Result<String, String> {
    match value.trim().parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => Ok(ip.to_string()),
        _ => Err(tf("Invalid IPv4 address: {value}", &[("value", value)])),
    }
}

fn check_netmask(value: &str) -> Result<String, String> {
    let value = value.trim();
    let parsed: IpAddr = value
        .parse()
        .map_err(|_| tf("Invalid subnet mask: {value}", &[("value", value)]))?;
    if !matches!(parsed, IpAddr::V4(_)) {
        return Err(tr("Subnet mask must be an IPv4 address").to_owned());
    }
    Ok(value.to_owned())
}

fn check_port(value: u16) -> Result<u16, String> {
    if value == 0 {
        return Err(tr("Port must be between 1 and 65535").to_owned());
    }
    Ok(value)
}

fn check_mac(value: &str) -> Result<String, String> {
    let value = value.trim().to_ascii_uppercase();
    let parts: Vec<&str> = value.split([':', '-']).collect();
    if parts.len() != 6
        || !parts
            .iter()
            .all(|part| part.len() == 2 && part.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(tr("MAC address must look like AA:BB:CC:DD:EE:FF").to_owned());
    }
    Ok(parts.join(":"))
}

fn check_package_name(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 64 {
        return Err(tr("Package name is required and must be at most 64 characters").to_owned());
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
    {
        return Err(tr("Package name may contain only letters, digits and . _ + -").to_owned());
    }
    Ok(value.to_owned())
}

// —— 网络状态 ——

#[derive(Debug, Clone, Default, Serialize)]
pub struct IfaceStatus {
    pub up: bool,
    pub proto: String,
    pub device: String,
    pub ip: String,
    pub netmask: String,
    pub gateway: String,
    pub dns: Vec<String>,
    pub uptime: u64,
    pub mac: String,
}

fn parse_iface(value: &Value) -> IfaceStatus {
    let mut status = IfaceStatus {
        up: value.get("up").and_then(Value::as_bool).unwrap_or(false),
        proto: value
            .get("proto")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        device: value
            .get("l3_device")
            .or_else(|| value.get("device"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        uptime: value.get("uptime").and_then(Value::as_u64).unwrap_or(0),
        ..Default::default()
    };
    if let Some(address) = value
        .get("ipv4-address")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
    {
        status.ip = address
            .get("address")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        // ubus 给的是前缀长度（24），界面上按点分掩码显示更直观。
        status.netmask = address
            .get("mask")
            .and_then(Value::as_u64)
            .map(|mask| prefix_to_dotted(mask as u8))
            .unwrap_or_default();
    }
    if let Some(routes) = value.get("route").and_then(Value::as_array) {
        for route in routes {
            let target = route
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if target == "0.0.0.0" || target == "::" {
                status.gateway = route
                    .get("nexthop")
                    .or_else(|| route.get("gateway"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                break;
            }
        }
    }
    if let Some(dns) = value.get("dns-server").and_then(Value::as_array) {
        status.dns = dns
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect();
    }
    status
}

async fn iface_status(name: &str) -> IfaceStatus {
    match ubus(&format!("network.interface.{name}"), "status").await {
        Ok(value) => parse_iface(&value),
        Err(_) => IfaceStatus::default(),
    }
}

/// 前缀长度 → 点分掩码（24 → 255.255.255.0）。
fn prefix_to_dotted(prefix: u8) -> String {
    if prefix == 0 || prefix > 32 {
        return String::new();
    }
    let bits: u32 = if prefix == 32 {
        u32::MAX
    } else {
        (!0u32) << (32 - prefix)
    };
    std::net::Ipv4Addr::from(bits).to_string()
}

/// 是否存在默认路由（用于判断「能不能上网」）。
async fn has_default_route() -> bool {
    run(
        "ip",
        &["-4", "route", "show", "default"],
        Duration::from_secs(3),
    )
    .await
    .map(|text| !text.trim().is_empty())
    .unwrap_or(false)
}

async fn read_mac(device: &str) -> String {
    if device.is_empty() {
        return String::new();
    }
    tokio::fs::read_to_string(format!("/sys/class/net/{device}/address"))
        .await
        .map(|value| value.trim().to_owned())
        .unwrap_or_default()
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct WifiIface {
    pub radio: String,
    pub band: String,
    pub ifname: String,
    pub mode: String,
    pub ssid: String,
    pub encryption: String,
    pub up: bool,
    pub disabled: bool,
}

async fn wifi_list() -> Vec<WifiIface> {
    let mut out = Vec::new();
    let Ok(value) = ubus("network.wireless", "status").await else {
        return out;
    };
    let Some(radios) = value.as_object() else {
        return out;
    };
    for (radio, info) in radios {
        let band = info
            .get("config")
            .and_then(|config| config.get("band"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let up = info.get("up").and_then(Value::as_bool).unwrap_or(false);
        let disabled = uci_get(&format!("wireless.{radio}.disabled"))
            .await
            .map(|value| value == "1")
            .unwrap_or(false);
        let Some(interfaces) = info.get("interfaces").and_then(Value::as_array) else {
            continue;
        };
        if interfaces.is_empty() {
            out.push(WifiIface {
                radio: radio.clone(),
                band: band.clone(),
                ifname: String::new(),
                mode: String::new(),
                ssid: String::new(),
                encryption: String::new(),
                up,
                disabled,
            });
            continue;
        }
        for iface in interfaces {
            let config = iface.get("config").cloned().unwrap_or(Value::Null);
            // 每个 wifi-iface 自己也有 `disabled`（例如 5G AP 被单独关掉，
            let section = iface
                .get("section")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let iface_disabled = if section.is_empty() {
                false
            } else {
                uci_get(&format!("wireless.{section}.disabled"))
                    .await
                    .map(|value| value == "1")
                    .unwrap_or(false)
            };
            out.push(WifiIface {
                radio: radio.clone(),
                band: band.clone(),
                ifname: iface
                    .get("ifname")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                mode: config
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("ap")
                    .to_owned(),
                ssid: config
                    .get("ssid")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                encryption: config
                    .get("encryption")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                up,
                disabled: disabled || iface_disabled,
            });
        }
    }
    out
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct WanConfig {
    pub proto: String,
    pub ipaddr: String,
    pub netmask: String,
    pub gateway: String,
    pub dns: String,
    pub username: String,
    pub mac: String,
}

async fn wan_config() -> WanConfig {
    let dns = uci_get("network.wan.dns").await.unwrap_or_default();
    WanConfig {
        proto: uci_get("network.wan.proto")
            .await
            .unwrap_or_else(|| "dhcp".to_owned()),
        ipaddr: uci_get("network.wan.ipaddr").await.unwrap_or_default(),
        netmask: uci_get("network.wan.netmask").await.unwrap_or_default(),
        gateway: uci_get("network.wan.gateway").await.unwrap_or_default(),
        dns,
        username: uci_get("network.wan.username").await.unwrap_or_default(),
        mac: uci_get("network.wan.macaddr").await.unwrap_or_default(),
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LanConfig {
    pub mode: String,
    pub ipaddr: String,
    pub netmask: String,
    pub gateway: String,
    pub dns: String,
    pub dhcp_enabled: bool,
    pub dhcp_start: String,
    pub dhcp_limit: String,
    pub mac: String,
}

async fn lan_config() -> LanConfig {
    let proto = uci_get("network.lan.proto")
        .await
        .unwrap_or_else(|| "static".to_owned());
    let ignore = uci_get("dhcp.lan.ignore").await.unwrap_or_default() == "1";
    LanConfig {
        // DHCP 客户端模式 = 交换机模式（LAN 从上级路由拿地址）。
        mode: if proto == "dhcp" {
            "switch".to_owned()
        } else {
            "router".to_owned()
        },
        ipaddr: uci_get("network.lan.ipaddr").await.unwrap_or_default(),
        netmask: uci_get("network.lan.netmask").await.unwrap_or_default(),
        gateway: uci_get("network.lan.gateway").await.unwrap_or_default(),
        dns: uci_get("network.lan.dns").await.unwrap_or_default(),
        dhcp_enabled: !ignore,
        dhcp_start: uci_get("dhcp.lan.start").await.unwrap_or_default(),
        dhcp_limit: uci_get("dhcp.lan.limit").await.unwrap_or_default(),
        mac: uci_get("network.lan.macaddr").await.unwrap_or_default(),
    }
}

fn to_json<T: Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| {
        tf(
            "Serialization failed: {error}",
            &[("error", &error.to_string())],
        )
    })
}

/// 读取 WAN 配置（uci）。
pub async fn wan_get() -> Result<Value, String> {
    let mut config = wan_config().await;
    if config.mac.trim().is_empty() {
        let status = iface_status("wan").await;
        config.mac = read_mac(&status.device).await;
    }
    to_json(config)
}

/// 读取 LAN 配置（uci），MAC 规则同 WAN。
pub async fn lan_get() -> Result<Value, String> {
    let mut config = lan_config().await;
    if config.mac.trim().is_empty() {
        let status = iface_status("lan").await;
        config.mac = read_mac(&status.device).await;
    }
    to_json(config)
}

/// 读取 WiFi 接口列表。
pub async fn wifi_get() -> Result<Value, String> {
    Ok(json!({ "interfaces": wifi_list().await }))
}

/// 汇总状态：系统信息 + WAN/LAN 运行态 + WiFi + 配置。
pub async fn status() -> Result<Value, String> {
    let board = ubus("system", "board").await.unwrap_or(Value::Null);
    let info = ubus("system", "info").await.unwrap_or(Value::Null);
    let mut wan = iface_status("wan").await;
    let mut lan = iface_status("lan").await;
    wan.mac = read_mac(&wan.device).await;
    lan.mac = read_mac(&lan.device).await;

    let model = board
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let firmware = board
        .get("release")
        .and_then(|release| release.get("description"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let uptime = info.get("uptime").and_then(Value::as_u64).unwrap_or(0);
    let memory = info.get("memory").cloned().unwrap_or(Value::Null);
    let load = info.get("load").cloned().unwrap_or(Value::Array(vec![]));

    let internet = has_default_route().await;
    Ok(json!({
        "model": model,
        "firmware": firmware,
        "uptime_secs": uptime,
        "memory": {
            "total": memory.get("total").and_then(Value::as_u64).unwrap_or(0),
            "free": memory.get("free").and_then(Value::as_u64).unwrap_or(0),
            "available": memory.get("available").and_then(Value::as_u64).unwrap_or(0),
        },
        "load": load,
        "internet": internet,
        "wan": wan,
        "lan": lan,
        "wan_config": wan_config().await,
        "lan_config": lan_config().await,
        "wifi": wifi_list().await,
    }))
}

// —— WAN ——

#[derive(Debug, Clone, Deserialize)]
pub struct WanInput {
    pub proto: String,
    #[serde(default)]
    pub ipaddr: String,
    #[serde(default)]
    pub netmask: String,
    #[serde(default)]
    pub gateway: String,
    #[serde(default)]
    pub dns: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
}

pub async fn wan_set(input: WanInput) -> Result<Value, String> {
    let proto = input.proto.trim().to_ascii_lowercase();
    if !matches!(proto.as_str(), "dhcp" | "static" | "pppoe") {
        return Err(tr("Connection type must be static / dhcp / pppoe").to_owned());
    }
    if proto == "static" {
        check_ipv4(&input.ipaddr)?;
        check_netmask(&input.netmask)?;
        if !input.gateway.trim().is_empty() {
            check_ipv4(&input.gateway)?;
        }
        for dns in input.dns.split_whitespace() {
            check_ipv4(dns)?;
        }
    }
    if proto == "pppoe" && input.username.trim().is_empty() {
        return Err(tr("PPPoE requires a username").to_owned());
    }

    let _guard = CONFIG_LOCK.lock().await;
    uci_set("network.wan.proto", &proto).await?;
    match proto.as_str() {
        "static" => {
            uci_set("network.wan.ipaddr", input.ipaddr.trim()).await?;
            uci_set("network.wan.netmask", input.netmask.trim()).await?;
            if input.gateway.trim().is_empty() {
                uci_delete("network.wan.gateway").await?;
            } else {
                uci_set("network.wan.gateway", input.gateway.trim()).await?;
            }
            if input.dns.trim().is_empty() {
                uci_delete("network.wan.dns").await?;
            } else {
                uci_set("network.wan.dns", input.dns.trim()).await?;
            }
        }
        "pppoe" => {
            uci_set("network.wan.username", input.username.trim()).await?;
            // 密码留空 = 保持原值：界面回显不了已保存的宽带密码，空提交
            if !input.password.is_empty() {
                uci_set("network.wan.password", &input.password).await?;
            }
            let _ = uci_set("network.wan.keepalive", "5 5").await;
        }
        _ => {
            // DHCP：清掉静态残留，避免旧参数干扰。
            uci_delete("network.wan.ipaddr").await?;
            uci_delete("network.wan.netmask").await?;
            uci_delete("network.wan.gateway").await?;
            uci_delete("network.wan.dns").await?;
        }
    }
    uci_commit("network").await?;
    reload_network().await;
    Ok(json!({ "ok": true, "proto": proto }))
}

async fn reload_network() {
    let _ = run("/etc/init.d/network", &["reload"], Duration::from_secs(30)).await;
}

// —— LAN ——

#[derive(Debug, Clone, Deserialize)]
pub struct LanInput {
    /// `router`（LAN 自己发地址）或 `switch`（从上级路由拿地址）。
    pub mode: String,
    #[serde(default)]
    pub ipaddr: String,
    #[serde(default)]
    pub netmask: String,
    #[serde(default)]
    pub gateway: String,
    #[serde(default)]
    pub dns: String,
    #[serde(default = "default_true")]
    pub dhcp_enabled: bool,
    #[serde(default)]
    pub dhcp_start: String,
    #[serde(default)]
    pub dhcp_limit: String,
}

fn default_true() -> bool {
    true
}

pub async fn lan_set(input: LanInput) -> Result<Value, String> {
    let mode = input.mode.trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "router" | "switch") {
        return Err(tr("LAN mode must be router / switch").to_owned());
    }
    if mode == "router" {
        check_ipv4(&input.ipaddr)?;
        check_netmask(&input.netmask)?;
    } else if !input.ipaddr.trim().is_empty() {
        // 交换机模式也可以手工指定地址。
        check_ipv4(&input.ipaddr)?;
        check_netmask(&input.netmask)?;
        if !input.gateway.trim().is_empty() {
            check_ipv4(&input.gateway)?;
        }
    }

    let _guard = CONFIG_LOCK.lock().await;
    if mode == "router" {
        uci_set("network.lan.proto", "static").await?;
        uci_set("network.lan.ipaddr", input.ipaddr.trim()).await?;
        uci_set("network.lan.netmask", input.netmask.trim()).await?;
        uci_delete("network.lan.gateway").await?;
        uci_delete("network.lan.dns").await?;
        uci_set(
            "dhcp.lan.ignore",
            if input.dhcp_enabled { "0" } else { "1" },
        )
        .await?;
        if input.dhcp_enabled {
            if !input.dhcp_start.trim().is_empty() {
                uci_set("dhcp.lan.start", input.dhcp_start.trim()).await?;
            }
            if !input.dhcp_limit.trim().is_empty() {
                uci_set("dhcp.lan.limit", input.dhcp_limit.trim()).await?;
            }
        }
    } else {
        // 交换机模式：不自己发 DHCP；地址要嘛向上一级要，要嘛手工静态。
        uci_set("dhcp.lan.ignore", "1").await?;
        if input.ipaddr.trim().is_empty() {
            uci_set("network.lan.proto", "dhcp").await?;
            uci_delete("network.lan.ipaddr").await?;
            uci_delete("network.lan.netmask").await?;
            uci_delete("network.lan.gateway").await?;
            uci_delete("network.lan.dns").await?;
        } else {
            uci_set("network.lan.proto", "static").await?;
            uci_set("network.lan.ipaddr", input.ipaddr.trim()).await?;
            uci_set("network.lan.netmask", input.netmask.trim()).await?;
            if input.gateway.trim().is_empty() {
                uci_delete("network.lan.gateway").await?;
            } else {
                uci_set("network.lan.gateway", input.gateway.trim()).await?;
            }
            if input.dns.trim().is_empty() {
                uci_delete("network.lan.dns").await?;
            } else {
                uci_set("network.lan.dns", input.dns.trim()).await?;
            }
        }
    }
    uci_commit("network").await?;
    uci_commit("dhcp").await?;
    reload_network().await;
    let _ = run("/etc/init.d/dnsmasq", &["restart"], Duration::from_secs(20)).await;
    Ok(json!({ "ok": true, "mode": mode }))
}

// —— WIFI ——

#[derive(Debug, Clone, Deserialize)]
pub struct WifiInput {
    pub mode: String,
    /// `2.4` / `5`
    pub band: String,
    #[serde(default)]
    pub ssid: String,
    #[serde(default)]
    pub encryption: String,
    #[serde(default)]
    pub password: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// 由频段找 radio 节名。
async fn radio_for_band(band: &str) -> Result<String, String> {
    let want = if band.starts_with('5') { "5g" } else { "2g" };
    let entries = uci_show("wireless").await?;
    for radio in sections_of(&entries, "wireless", "wifi-device") {
        if let Some(value) = uci_get(&format!("wireless.{radio}.band")).await {
            if value.trim() == want {
                return Ok(radio);
            }
        }
        if let Some(value) = uci_get(&format!("wireless.{radio}.hwmode")).await {
            let is_5g = value.contains("11a");
            if (want == "5g") == is_5g {
                return Ok(radio);
            }
        }
    }
    Err(tf(
        "No wireless device found for the {band} band",
        &[("band", input_band_label(band))],
    ))
}

fn input_band_label(band: &str) -> &'static str {
    if band.starts_with('5') {
        "5 GHz"
    } else {
        "2.4 GHz"
    }
}

/// 该 radio 下**指定模式**的 wifi-iface 节名。
async fn wifi_iface_section(radio: &str, mode: &str) -> Option<String> {
    let entries = uci_show("wireless").await.ok()?;
    for (key, value) in entries {
        if value != "wifi-iface" {
            continue;
        }
        let Some(section) = section_of_key(&key, "wireless") else {
            continue;
        };
        if uci_get(&format!("wireless.{section}.device"))
            .await
            .as_deref()
            != Some(radio)
        {
            continue;
        }
        let section_mode = uci_get(&format!("wireless.{section}.mode"))
            .await
            .unwrap_or_default();
        if section_mode.trim() == mode {
            return Some(section.to_owned());
        }
    }
    None
}

pub async fn wifi_set(input: WifiInput) -> Result<Value, String> {
    let mode = input.mode.trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "ap" | "sta") {
        return Err(tr("WiFi mode must be ap (access point) / sta (repeater)").to_owned());
    }
    let ssid = input.ssid.trim();
    if what_is_invalid_ssid(ssid) {
        return Err(tr("SSID is required and must be at most 32 characters").to_owned());
    }
    let encryption = input.encryption.trim().to_ascii_lowercase();
    let encryption = if encryption.is_empty() {
        "psk2".to_owned()
    } else {
        encryption
    };
    if !matches!(
        encryption.as_str(),
        "none" | "psk" | "psk2" | "psk-mixed" | "sae" | "sae-mixed"
    ) {
        return Err(tr("Unsupported encryption type").to_owned());
    }
    if input.password.chars().count() > 63 {
        return Err(tr("WiFi password must be at most 63 characters").to_owned());
    }
    if encryption != "none" && !input.password.is_empty() && input.password.chars().count() < 8 {
        return Err(tr("WiFi password must be at least 8 characters").to_owned());
    }

    let _guard = CONFIG_LOCK.lock().await;
    let radio = radio_for_band(&input.band).await?;
    uci_set(
        &format!("wireless.{radio}.disabled"),
        if input.enabled { "0" } else { "1" },
    )
    .await?;
    let existing = wifi_iface_section(&radio, &mode).await;
    let section = match existing.clone() {
        Some(section) => section,
        None => {
            // 新建接口：不指定 ifname，交给 netifd 自动分配，避免与已有接口撞名。
            let section = uci_add("wireless", "wifi-iface").await?;
            uci_set(&format!("wireless.{section}.device"), &radio).await?;
            section
        }
    };
    // 密码留空 = 保持原密钥（界面不回显已保存的 WiFi 密码，切模式/频段后
    let keep_key = encryption != "none" && input.password.is_empty();
    if keep_key {
        let has_key = match existing.as_ref() {
            Some(section) => uci_get(&format!("wireless.{section}.key"))
                .await
                .is_some_and(|value| !value.trim().is_empty()),
            None => false,
        };
        if !has_key {
            return Err(tr("WiFi password must be at least 8 characters").to_owned());
        }
    }
    uci_set(&format!("wireless.{section}.mode"), &mode).await?;
    uci_set(&format!("wireless.{section}.ssid"), ssid).await?;
    uci_set(&format!("wireless.{section}.encryption"), &encryption).await?;
    if encryption == "none" {
        uci_delete(&format!("wireless.{section}.key")).await?;
    } else if !keep_key {
        uci_set(&format!("wireless.{section}.key"), &input.password).await?;
    }
    if mode == "ap" {
        uci_set(&format!("wireless.{section}.network"), "lan").await?;
    } else {
        // 中继：新建具名 wwan 接口（DHCP 向上级要地址），并把 wifi-iface 挂上去。
        if uci_get("network.wwan").await.is_none() {
            let added = uci_add("network", "interface").await?;
            let _ = run(
                "uci",
                &["rename", &format!("network.{added}=wwan")],
                CMD_TIMEOUT,
            )
            .await;
            uci_set("network.wwan.proto", "dhcp").await?;
            uci_commit("network").await?;
        }
        uci_set(&format!("wireless.{section}.network"), "wwan").await?;
    }
    uci_commit("wireless").await?;
    let _ = run("wifi", &["reload"], Duration::from_secs(30)).await;
    // 中继凭据立即落备份：设备可能在下次开机前就被刷机/断电，而开机备份服务
    // 来不及跑。失败只记录（不影响本次保存结果）。
    // 先 ensure 再 save：ensure 负责把出口接口并进防火墙 zone（否则 LAN 客户端
    // 没有 NAT 出不去），save 才会把补齐后的完整定义写进备份。
    if mode != "ap" {
        let _ = run("taromesh-sta-backup", &["ensure"], CMD_TIMEOUT).await;
    }
    let _ = run("taromesh-sta-backup", &["save"], CMD_TIMEOUT).await;
    Ok(json!({ "ok": true, "radio": radio, "section": section }))
}

fn what_is_invalid_ssid(ssid: &str) -> bool {
    ssid.is_empty() || ssid.chars().count() > 32
}

/// 把 iwinfo 的 `encryption` 对象归纳成界面上的短标签。
fn scan_encryption_label(encryption: Option<&Value>) -> String {
    let Some(encryption) = encryption else {
        return String::new();
    };
    if !encryption
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return tr("Open").to_owned();
    }
    let has_wpa3 = encryption
        .get("wpa")
        .and_then(Value::as_array)
        .map(|items| items.iter().any(|item| item.as_u64() == Some(3)))
        .unwrap_or(false);
    if has_wpa3 { "WPA3" } else { "WPA2" }.to_owned()
}

/// 扫描周边 WiFi（优先 iwinfo/ubus，退回 iw）。
pub async fn wifi_scan(band: Option<&str>) -> Result<Value, String> {
    let wifi = wifi_list().await;
    if wifi.is_empty() {
        return Err(tr("No wireless interface (this device may not have WiFi)").to_owned());
    }
    let want = band.map(|value| if value.starts_with('5') { "5g" } else { "2g" });
    let mut candidates: Vec<&WifiIface> = wifi
        .iter()
        .filter(|iface| want.is_none_or(|band| iface.band == band))
        .filter(|iface| !iface.ifname.is_empty() && !iface.disabled)
        .collect();
    // 未关联的 AP 接口扫描更完整；STA（关联中）放最后兜底。
    candidates.sort_by_key(|iface| usize::from(iface.mode == "sta"));
    if candidates.is_empty() {
        return Err(match want {
            Some(_) => tr("No enabled wireless interface on this band; cannot scan").to_owned(),
            None => tr("No wireless interface available").to_owned(),
        });
    }
    let limited = candidates.iter().all(|iface| iface.mode == "sta");

    let mut last: Vec<Value> = Vec::new();
    let mut used = String::new();
    for iface in candidates {
        let items = scan_device(&iface.ifname).await.unwrap_or_default();
        used = iface.ifname.clone();
        if !items.is_empty() {
            return Ok(json!({
                "results": items,
                "limited": limited,
                "device": used,
            }));
        }
        last = items;
    }
    Ok(json!({
        "results": last,
        "limited": limited,
        "device": used,
    }))
}

/// 扫描单个无线接口，返回按信号强度排序、按 SSID 去重的结果。
async fn scan_device(device: &str) -> Result<Vec<Value>, String> {
    if let Ok(text) = run(
        "ubus",
        &[
            "call",
            "iwinfo",
            "scan",
            &json!({ "device": device }).to_string(),
        ],
        Duration::from_secs(20),
    )
    .await
    {
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            let results = value
                .get("results")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut items: Vec<Value> = results
                .iter()
                .filter_map(|item| {
                    let ssid = item.get("ssid")?.as_str()?.trim().to_owned();
                    if ssid.is_empty() {
                        return None;
                    }
                    Some(json!({
                        "ssid": ssid,
                        "signal": item.get("signal").and_then(Value::as_i64).unwrap_or(0),
                        // iwinfo 没有 description 字段，只能按 enabled/wpa 版本归纳。
                        "encryption": scan_encryption_label(item.get("encryption")),
                    }))
                })
                .collect();
            items.sort_by_key(|item| -item.get("signal").and_then(Value::as_i64).unwrap_or(-100));
            items.dedup_by(|a, b| a.get("ssid") == b.get("ssid"));
            return Ok(items);
        }
    }
    // 没有 iwinfo/ubus 时退回 iw（部分精简固件只带 iw）。
    let text = run("iw", &["dev", device, "scan"], Duration::from_secs(20)).await?;
    let mut items = Vec::new();
    let mut current: Option<(String, i64)> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("SSID:") {
            if let Some((ssid, signal)) = current.take() {
                if !ssid.is_empty() {
                    items.push(json!({ "ssid": ssid, "signal": signal, "encryption": "" }));
                }
            }
            current = Some((rest.trim().to_owned(), 0));
        } else if line.starts_with("signal:") {
            if let Some((_, signal)) = current.as_mut() {
                *signal = line
                    .trim_start_matches("signal:")
                    .trim()
                    .trim_end_matches(" dBm")
                    .parse()
                    .unwrap_or(0);
            }
        }
    }
    if let Some((ssid, signal)) = current.take() {
        if !ssid.is_empty() {
            items.push(json!({ "ssid": ssid, "signal": signal, "encryption": "" }));
        }
    }
    Ok(items)
}

// —— 静态路由 ——

pub async fn routes_list() -> Result<Value, String> {
    let entries = uci_show("network").await?;
    let sections = sections_of(&entries, "network", "route");
    let mut routes = Vec::new();
    for section in sections {
        let get = |field: &str| {
            entries
                .iter()
                .find(|(key, _)| key == &format!("network.{section}.{field}"))
                .map(|(_, value)| value.clone())
                .unwrap_or_default()
        };
        routes.push(json!({
            "section": section,
            "interface": get("interface"),
            "target": get("target"),
            "netmask": get("netmask"),
            "gateway": get("gateway"),
            "metric": get("metric"),
        }));
    }
    Ok(json!({ "routes": routes }))
}

#[derive(Debug, Clone, Deserialize)]
pub struct RouteInput {
    #[serde(default = "default_lan")]
    pub interface: String,
    pub target: String,
    #[serde(default = "default_netmask")]
    pub netmask: String,
    pub gateway: String,
    #[serde(default)]
    pub metric: String,
}

fn default_lan() -> String {
    "lan".to_owned()
}

fn default_netmask() -> String {
    "255.255.255.0".to_owned()
}

pub async fn route_add(input: RouteInput) -> Result<Value, String> {
    check_ipv4(&input.target)?;
    check_netmask(&input.netmask)?;
    check_ipv4(&input.gateway)?;
    if !input
        .interface
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(tr("Invalid interface name").to_owned());
    }
    let _guard = CONFIG_LOCK.lock().await;
    let section = uci_add("network", "route").await?;
    uci_set(&format!("network.{section}.interface"), &input.interface).await?;
    uci_set(&format!("network.{section}.target"), input.target.trim()).await?;
    uci_set(&format!("network.{section}.netmask"), input.netmask.trim()).await?;
    uci_set(&format!("network.{section}.gateway"), input.gateway.trim()).await?;
    if !input.metric.trim().is_empty() {
        uci_set(&format!("network.{section}.metric"), input.metric.trim()).await?;
    }
    uci_commit("network").await?;
    reload_network().await;
    Ok(json!({ "ok": true, "section": section }))
}

pub async fn route_delete(section: &str) -> Result<Value, String> {
    check_section_name(section)?;
    let _guard = CONFIG_LOCK.lock().await;
    uci_delete(&format!("network.{section}")).await?;
    uci_commit("network").await?;
    reload_network().await;
    Ok(json!({ "ok": true }))
}

fn check_section_name(section: &str) -> Result<(), String> {
    // 两种合法形态：
    let named = !section.is_empty()
        && section
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    let positional = section
        .strip_prefix('@')
        .and_then(|rest| rest.strip_suffix(']'))
        .and_then(|rest| rest.split_once('['))
        .is_some_and(|(kind, index)| {
            !kind.is_empty()
                && kind.chars().all(|c| c.is_ascii_lowercase() || c == '-')
                && !index.is_empty()
                && index.chars().all(|c| c.is_ascii_digit())
        });
    if named || positional {
        Ok(())
    } else {
        Err(tr("Invalid configuration section name").to_owned())
    }
}

// —— 端口转发（虚拟主机） ——

pub async fn forwards_list() -> Result<Value, String> {
    let entries = uci_show("firewall").await?;
    let sections = sections_of(&entries, "firewall", "redirect");
    let mut forwards = Vec::new();
    for section in sections {
        let get = |field: &str| {
            entries
                .iter()
                .find(|(key, _)| key == &format!("firewall.{section}.{field}"))
                .map(|(_, value)| value.clone())
                .unwrap_or_default()
        };
        forwards.push(json!({
            "section": section,
            "name": get("name"),
            "proto": get("proto"),
            "src_dport": get("src_dport"),
            "dest_ip": get("dest_ip"),
            "dest_port": get("dest_port"),
            "src": get("src"),
        }));
    }
    Ok(json!({ "forwards": forwards }))
}

#[derive(Debug, Clone, Deserialize)]
pub struct ForwardInput {
    #[serde(default)]
    pub name: String,
    pub dest_ip: String,
    pub dest_port: u16,
    pub src_dport: u16,
    #[serde(default = "default_tcpudp")]
    pub proto: String,
}

fn default_tcpudp() -> String {
    "tcp".to_owned()
}

pub async fn forward_add(input: ForwardInput) -> Result<Value, String> {
    check_ipv4(&input.dest_ip)?;
    check_port(input.dest_port)?;
    check_port(input.src_dport)?;
    let proto = input.proto.trim().to_ascii_lowercase();
    if !matches!(proto.as_str(), "tcp" | "udp" | "tcpudp") {
        return Err(tr("Protocol must be tcp / udp / tcpudp").to_owned());
    }
    let name = if input.name.trim().is_empty() {
        format!("port-{}", input.src_dport)
    } else {
        input.name.trim().to_owned()
    };
    if name.chars().count() > 32 {
        return Err(tr("Name must be at most 32 characters").to_owned());
    }
    let _guard = CONFIG_LOCK.lock().await;
    let section = uci_add("firewall", "redirect").await?;
    uci_set(&format!("firewall.{section}.name"), &name).await?;
    uci_set(&format!("firewall.{section}.src"), "lan").await?;
    uci_set(&format!("firewall.{section}.dest"), "lan").await?;
    uci_set(&format!("firewall.{section}.proto"), &proto).await?;
    uci_set(
        &format!("firewall.{section}.src_dport"),
        &input.src_dport.to_string(),
    )
    .await?;
    uci_set(&format!("firewall.{section}.dest_ip"), input.dest_ip.trim()).await?;
    uci_set(
        &format!("firewall.{section}.dest_port"),
        &input.dest_port.to_string(),
    )
    .await?;
    uci_set(&format!("firewall.{section}.target"), "DNAT").await?;
    uci_commit("firewall").await?;
    let _ = run("/etc/init.d/firewall", &["reload"], Duration::from_secs(20)).await;
    Ok(json!({ "ok": true, "section": section }))
}

pub async fn forward_delete(section: &str) -> Result<Value, String> {
    check_section_name(section)?;
    let _guard = CONFIG_LOCK.lock().await;
    uci_delete(&format!("firewall.{section}")).await?;
    uci_commit("firewall").await?;
    let _ = run("/etc/init.d/firewall", &["reload"], Duration::from_secs(20)).await;
    Ok(json!({ "ok": true }))
}

// —— 静态 MAC 绑定 ——

pub async fn dhcp_hosts_list() -> Result<Value, String> {
    let entries = uci_show("dhcp").await?;
    let sections = sections_of(&entries, "dhcp", "host");
    let mut hosts = Vec::new();
    for section in sections {
        let get = |field: &str| {
            entries
                .iter()
                .find(|(key, _)| key == &format!("dhcp.{section}.{field}"))
                .map(|(_, value)| value.clone())
                .unwrap_or_default()
        };
        hosts.push(json!({
            "section": section,
            "name": get("name"),
            "ip": get("ip"),
            "mac": get("mac"),
        }));
    }
    Ok(json!({ "hosts": hosts }))
}

#[derive(Debug, Clone, Deserialize)]
pub struct DhcpHostInput {
    #[serde(default)]
    pub name: String,
    pub ip: String,
    pub mac: String,
}

pub async fn dhcp_host_add(input: DhcpHostInput) -> Result<Value, String> {
    check_ipv4(&input.ip)?;
    check_mac(&input.mac)?;
    let name = if input.name.trim().is_empty() {
        input.ip.trim().to_owned()
    } else {
        input.name.trim().to_owned()
    };
    if name.chars().count() > 32 {
        return Err(tr("Name must be at most 32 characters").to_owned());
    }
    let _guard = CONFIG_LOCK.lock().await;
    let section = uci_add("dhcp", "host").await?;
    uci_set(&format!("dhcp.{section}.name"), &name).await?;
    uci_set(&format!("dhcp.{section}.ip"), input.ip.trim()).await?;
    uci_set(&format!("dhcp.{section}.mac"), &check_mac(&input.mac)?).await?;
    uci_commit("dhcp").await?;
    let _ = run("/etc/init.d/dnsmasq", &["restart"], Duration::from_secs(20)).await;
    Ok(json!({ "ok": true, "section": section }))
}

pub async fn dhcp_host_delete(section: &str) -> Result<Value, String> {
    check_section_name(section)?;
    let _guard = CONFIG_LOCK.lock().await;
    uci_delete(&format!("dhcp.{section}")).await?;
    uci_commit("dhcp").await?;
    let _ = run("/etc/init.d/dnsmasq", &["restart"], Duration::from_secs(20)).await;
    Ok(json!({ "ok": true }))
}

// —— 网络诊断 ——

#[derive(Debug, Clone, Deserialize)]
pub struct DiagInput {
    /// `ping` / `traceroute` / `nslookup`
    pub kind: String,
    pub target: String,
    #[serde(default = "default_count")]
    pub count: u8,
}

fn default_count() -> u8 {
    4
}

pub async fn diagnose(input: DiagInput) -> Result<Value, String> {
    let target = check_host(&input.target)?;
    let count = input.count.clamp(1, 10).to_string();
    let (cmd, args, timeout): (&str, Vec<&str>, Duration) = match input.kind.trim() {
        "ping" => (
            "ping",
            vec!["-c", &count, "-W", "2", &target],
            Duration::from_secs(30),
        ),
        // 每跳只探一次（-q 1）：Web 界面等不起 15 跳 × 3 探针 × 2 秒，
        "traceroute" => (
            "traceroute",
            vec!["-m", "15", "-q", "1", "-w", "2", &target],
            Duration::from_secs(60),
        ),
        "nslookup" => ("nslookup", vec![&target], Duration::from_secs(20)),
        other => {
            return Err(tf(
                "Unsupported diagnostic type: {other}",
                &[("other", other)],
            ))
        }
    };
    // 有丢包/不可达时 ping、traceroute 会返回非 0，但输出才是用户要的
    let (stdout, stderr, code) = run_capture(cmd, &args, timeout).await?;
    let mut output = stdout.trim().to_owned();
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        if output.is_empty() {
            output = stderr.to_owned();
        } else {
            output.push('\n');
            output.push_str(stderr);
        }
    }
    Ok(json!({
        "kind": input.kind,
        "target": target,
        "output": output,
        "code": code,
    }))
}

// —— 网络接口（静态路由用） ——

/// `network` 里定义的全部接口（含运行态地址/网关）。
pub async fn interfaces_list() -> Result<Value, String> {
    let entries = uci_show("network").await?;
    let mut interfaces = Vec::new();
    for name in sections_of(&entries, "network", "interface") {
        if name == "loopback" {
            continue;
        }
        let get = |field: &str| {
            entries
                .iter()
                .find(|(key, _)| key == &format!("network.{name}.{field}"))
                .map(|(_, value)| value.clone())
                .unwrap_or_default()
        };
        let status = iface_status(&name).await;
        interfaces.push(json!({
            "name": name,
            "proto": get("proto"),
            "device": status.device,
            "up": status.up,
            "ip": status.ip,
            "netmask": status.netmask,
            "gateway": status.gateway,
        }));
    }
    Ok(json!({ "interfaces": interfaces }))
}

// —— 软件包 ——

pub async fn packages_list() -> Result<Value, String> {
    let text = run("opkg", &["list-installed"], Duration::from_secs(20)).await?;
    let mut packages: Vec<Value> = text
        .lines()
        .filter_map(|line| {
            let (name, rest) = line.split_once(" - ")?;
            let version = rest.split(" - ").next().unwrap_or("").trim();
            Some(json!({ "name": name.trim(), "version": version }))
        })
        .collect();
    packages.sort_by(|a, b| {
        a.get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("name").and_then(Value::as_str).unwrap_or(""))
    });
    Ok(json!({ "packages": packages, "count": packages.len() }))
}

pub async fn package_change(action: &str, name: &str) -> Result<Value, String> {
    let name = check_package_name(name)?;
    match action {
        "install" => {
            let text = run("opkg", &["install", &name], Duration::from_secs(180)).await?;
            Ok(json!({ "ok": true, "output": text }))
        }
        "remove" => {
            let text = run("opkg", &["remove", &name], Duration::from_secs(120)).await?;
            Ok(json!({ "ok": true, "output": text }))
        }
        other => Err(tf("Unsupported operation: {other}", &[("other", other)])),
    }
}

// —— 终端（调试用） ——

/// 显示当前目录用的标记行；用户命令正常结束才会打印。
const CWD_MARKER: &str = "__TAROMESH_CWD__:";

#[derive(Debug, Clone, Deserialize)]
pub struct ExecInput {
    /// 要执行的整条 shell 命令（可用 `&&`、管道等）。
    pub command: String,
    /// 上一条命令结束时的目录；由前端回传，非法时退回 `/`。
    #[serde(default)]
    pub cwd: Option<String>,
}

/// 只接受「绝对路径且确实存在的目录」，其余一律退回 `/`。
fn resolve_cwd(cwd: Option<&str>) -> String {
    let Some(cwd) = cwd.map(str::trim).filter(|value| !value.is_empty()) else {
        return "/".to_owned();
    };
    if !cwd.starts_with('/') {
        return "/".to_owned();
    }
    if std::path::Path::new(cwd).is_dir() {
        let trimmed = cwd.trim_end_matches('/');
        if trimmed.is_empty() {
            "/".to_owned()
        } else {
            trimmed.to_owned()
        }
    } else {
        "/".to_owned()
    }
}

/// 把「命令输出 + 结尾的工作目录标记」拆开。
fn split_cwd(raw: &str, fallback: &str) -> (String, String) {
    let marker = format!("\n{CWD_MARKER}");
    match raw.rfind(&marker) {
        Some(index) => {
            let output = raw[..index].trim_end_matches('\n').to_owned();
            let cwd = raw[index + marker.len()..]
                .lines()
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned();
            let cwd = if cwd.is_empty() {
                fallback.to_owned()
            } else {
                cwd
            };
            (output, cwd)
        }
        // 命令自己 `exit` 了（或没走到标记行）：目录保持不变。
        None => (raw.trim_end_matches('\n').to_owned(), fallback.to_owned()),
    }
}

/// 执行一条 shell 命令，返回合并后的输出、退出码、是否被截断。
///
/// 工作目录**用 cd 在脚本里切**，而不是 Command::current_dir()：
/// 后者在 Linux 上走 posix_spawn_file_actions_addchdir_np，那是 musl 1.1.24
/// 才有的扩展，OpenWrt 18.06（musl 1.1.19）没有，静态链接下会 undefined
/// reference（minibox-v1 / zbt-we1526 实测）。改成脚本内 cd 后，老固件与
/// 新固件走完全相同的路径，也不需要在 libc 侧做任何特判。
async fn run_shell(script: &str, cwd: &str) -> Result<(String, Option<i32>, bool), String> {
    use tokio::io::AsyncReadExt;

    // cwd 已由 resolve_cwd 校验为「绝对路径且存在」；这里仍做一次转义，
    // 避免目录名里的单引号破坏脚本。
    let script = format!(
        "cd '{}' 2>/dev/null || cd /\n{}",
        cwd.replace('\'', ""),
        script
    );

    let mut child = tokio::process::Command::new("sh")
        .args(["-c", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        // 标准错误在脚本里 `exec 2>&1` 合并到标准输出，只需读一个管道。
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            tf(
                "Failed to start the shell: {error}",
                &[("error", &error.to_string())],
            )
        })?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| tr("Unable to read command output").to_owned())?;
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    let deadline = tokio::time::Instant::now() + EXEC_TIMEOUT;
    loop {
        match tokio::time::timeout_at(deadline, stdout.read(&mut chunk)).await {
            Err(_) => {
                let _ = child.kill().await;
                return Err(format!(
                    "命令执行超过 {} 秒，已终止",
                    EXEC_TIMEOUT.as_secs()
                ));
            }
            Ok(Ok(0)) => break,
            Ok(Ok(read)) => {
                let room = EXEC_MAX_BYTES.saturating_sub(buffer.len());
                if read > room {
                    buffer.extend_from_slice(&chunk[..room]);
                    truncated = true;
                    let _ = child.kill().await;
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
            }
            Ok(Err(error)) => {
                let _ = child.kill().await;
                return Err(format!("读取命令输出失败: {error}"));
            }
        }
    }
    let code = child.wait().await.ok().and_then(|status| status.code());
    Ok((
        String::from_utf8_lossy(&buffer).into_owned(),
        code,
        truncated,
    ))
}

/// 终端：在路由器上执行一条 shell 命令（root 权限）。
pub async fn exec(input: ExecInput) -> Result<Value, String> {
    let command = input.command.trim_end_matches('\r').to_owned();
    if command.trim().is_empty() {
        return Err("命令不能为空".to_owned());
    }
    if command.chars().count() > 8192 {
        return Err("命令过长（最多 8192 字符）".to_owned());
    }
    let cwd = resolve_cwd(input.cwd.as_deref());
    // 末尾补一行「打印当前目录」：这样 `cd /tmp` 对下一条命令也生效，
    let script = format!(
        "exec 2>&1\n{command}\n__rb_rc=$?\nprintf '\\n{CWD_MARKER}%s\\n' \"$PWD\"\nexit $__rb_rc"
    );
    let (raw, code, truncated) = run_shell(&script, &cwd).await?;
    let (mut output, next_cwd) = split_cwd(&raw, &cwd);
    if truncated {
        output.push_str("\n…（输出超过 256 KB，已截断）");
    }
    Ok(json!({
        "output": output,
        "cwd": next_cwd,
        "code": code,
        "truncated": truncated,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_validation_rejects_injection() {
        assert!(check_host("example.com").is_ok());
        assert!(check_host("198.18.1.1").is_ok());
        assert!(check_host("fe80::1").is_ok());
        assert!(check_host("-c").is_err(), "选项注入");
        assert!(check_host("a b").is_err());
        assert!(check_host("x;rm -rf /").is_err());
        assert!(check_host("").is_err());
    }

    #[test]
    fn ip_and_mac_validation() {
        assert!(check_ipv4("198.18.1.1").is_ok());
        assert!(check_ipv4("999.1.1.1").is_err());
        assert!(check_ipv4("::1").is_err(), "只接受 IPv4");
        assert!(check_netmask("255.255.255.0").is_ok());
        assert!(check_netmask("24").is_err());
        assert_eq!(check_mac("aa-bb-cc-dd-ee-ff").unwrap(), "AA:BB:CC:DD:EE:FF");
        assert!(check_mac("aa:bb:cc:dd:ee").is_err());
    }

    #[test]
    fn package_name_validation() {
        assert!(check_package_name("luci-app-firewall").is_ok());
        assert!(check_package_name("lib.c++").is_ok());
        assert!(check_package_name("pkg;reboot").is_err());
        assert!(check_package_name("").is_err());
    }

    #[test]
    fn ssid_validation() {
        assert!(!what_is_invalid_ssid("my-wifi"));
        assert!(what_is_invalid_ssid(""));
        assert!(what_is_invalid_ssid(&"x".repeat(33)));
    }

    #[test]
    fn section_names_accept_named_and_positional() {
        for ok in ["lan", "cfg0a1b2c", "@redirect[0]", "@route[12]", "@host[3]"] {
            assert!(check_section_name(ok).is_ok(), "{ok} 应被接受");
        }
        for bad in [
            "",
            "a b",
            "@redirect[x]",
            "@redirect",
            "@[0]",
            "firewall.name",
            "@Redirect[0]",
        ] {
            assert!(check_section_name(bad).is_err(), "{bad} 应被拒绝");
        }
    }

    #[test]
    fn scan_encryption_labels() {
        assert_eq!(scan_encryption_label(None), "");
        assert_eq!(
            scan_encryption_label(Some(&json!({ "enabled": false }))),
            "开放"
        );
        assert_eq!(
            scan_encryption_label(Some(&json!({ "enabled": true, "wpa": [2] }))),
            "WPA2"
        );
        assert_eq!(
            scan_encryption_label(Some(&json!({ "enabled": true, "wpa": [2, 3] }))),
            "WPA3"
        );
    }

    #[test]
    fn prefix_to_dotted_converts_masks() {
        assert_eq!(prefix_to_dotted(24), "255.255.255.0");
        assert_eq!(prefix_to_dotted(16), "255.255.0.0");
        assert_eq!(prefix_to_dotted(32), "255.255.255.255");
        assert_eq!(prefix_to_dotted(0), "");
        assert_eq!(prefix_to_dotted(33), "");
    }

    #[test]
    fn section_of_key_returns_section_not_config() {
        assert_eq!(
            section_of_key("wireless.sta_5g.mode", "wireless"),
            Some("sta_5g")
        );
        assert_eq!(
            section_of_key("wireless.default_radio0", "wireless"),
            Some("default_radio0")
        );
        assert_eq!(section_of_key("network.lan.proto", "network"), Some("lan"));
        assert_eq!(section_of_key("firewall.name", "network"), None);
        assert_eq!(section_of_key("wireless", "wireless"), None);
    }

    #[test]
    fn cwd_marker_is_split_off_the_output() {
        let (output, cwd) = split_cwd("hello\nworld\n\n__TAROMESH_CWD__:/etc/config\n", "/");
        assert_eq!(output, "hello\nworld");
        assert_eq!(cwd, "/etc/config");
        // 命令自己 exit 了：输出照旧，目录保持上一次的值。
        let (output, cwd) = split_cwd("boom\n", "/tmp");
        assert_eq!(output, "boom");
        assert_eq!(cwd, "/tmp");
        // 空输出只回目录。
        let (output, cwd) = split_cwd("\n__TAROMESH_CWD__:/\n", "/tmp");
        assert_eq!(output, "");
        assert_eq!(cwd, "/");
    }

    #[test]
    fn resolve_cwd_only_accepts_existing_absolute_dirs() {
        assert_eq!(resolve_cwd(None), "/");
        assert_eq!(resolve_cwd(Some("")), "/");
        assert_eq!(resolve_cwd(Some("tmp")), "/", "相对路径不接受");
        assert_eq!(resolve_cwd(Some("/definitely/not/here")), "/");
        // Windows 上没有 /tmp，这个断言只在类 Unix 主机上成立。
        #[cfg(unix)]
        assert_eq!(resolve_cwd(Some("/tmp/")), "/tmp");
    }

    #[test]
    fn iface_status_parses_ubus_json() {
        let value: Value = serde_json::from_str(
            r#"{
                "up": true,
                "proto": "static",
                "l3_device": "eth0.2",
                "uptime": 123,
                "ipv4-address": [{"address": "198.18.1.2", "mask": 24}],
                "route": [{"target": "0.0.0.0", "nexthop": "198.18.1.1"}],
                "dns-server": ["1.1.1.1", "8.8.8.8"]
            }"#,
        )
        .unwrap();
        let status = parse_iface(&value);
        assert!(status.up);
        assert_eq!(status.ip, "198.18.1.2");
        assert_eq!(status.netmask, "255.255.255.0", "前缀长度要转成点分掩码");
        assert_eq!(status.gateway, "198.18.1.1");
        assert_eq!(status.dns, vec!["1.1.1.1", "8.8.8.8"]);
        assert_eq!(status.device, "eth0.2");
    }
}
