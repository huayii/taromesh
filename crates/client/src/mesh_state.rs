//! 组网对端的运行期快照。

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// 一条组网对端关系。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MeshPeer {
    pub peer_id: String,
    /// `active` = 本机主动加入；`passive` = 对端加入本机。
    pub role: String,
    /// 组网关系对应的 9 位服务 ID（被动方是自己的 `_wireguard` ID）。
    pub service_id: String,
    /// 对端 WireGuard 公钥（更新允许网段时用）。
    pub public_key: String,
    /// 对端虚拟 IP。
    pub virtual_ip: String,
    /// 对端在 ICE 上的地址（公网/内网 IP）。
    pub public_ip: String,
    /// `p2p` / `turn` / 空（尚未建立数据路径）。
    pub transport: String,
    /// 允许通过该对端路由的网段（CIDR）。
    pub allowips: Vec<String>,
    /// 最近一轮采样出的上传/下载速率（字节/秒，WireGuard 对端计数）。
    pub up_per_sec: u64,
    pub down_per_sec: u64,
    /// 当前是否有活跃会话。
    pub live: bool,
    /// 最近一次更新时间（Unix 秒）。
    pub updated_at: i64,
}

fn store() -> &'static Mutex<BTreeMap<String, MeshPeer>> {
    static STORE: OnceLock<Mutex<BTreeMap<String, MeshPeer>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// 当前 Unix 秒。
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs() as i64)
        .unwrap_or(0)
}

/// 去掉虚拟 IP 的 CIDR 前缀（`100.105.92.153/10` → `100.105.92.153`）。
pub fn bare_ip(value: &str) -> String {
    value.split('/').next().unwrap_or(value).trim().to_owned()
}

/// 登记/更新一条对端。已存在的记录会保留未提供的字段（允许网段由调用方
pub fn record(peer: MeshPeer) {
    let mut guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    match guard.get_mut(&peer.peer_id) {
        Some(existing) => {
            existing.role = peer.role;
            if !peer.service_id.is_empty() {
                existing.service_id = peer.service_id;
            }
            if !peer.public_key.is_empty() {
                existing.public_key = peer.public_key;
            }
            if !peer.virtual_ip.is_empty() {
                existing.virtual_ip = peer.virtual_ip;
            }
            if !peer.public_ip.is_empty() {
                existing.public_ip = peer.public_ip;
            }
            if !peer.transport.is_empty() {
                existing.transport = peer.transport;
            }
            if !peer.allowips.is_empty() {
                existing.allowips = peer.allowips;
            }
            existing.live = peer.live || existing.live;
            existing.updated_at = now();
        }
        None => {
            let mut fresh = peer;
            fresh.updated_at = now();
            guard.insert(fresh.peer_id.clone(), fresh);
        }
    }
}

/// 更新实时链路信息。
pub fn set_live(peer_id: &str, live: bool, transport: &str, public_ip: &str) {
    let mut guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(existing) = guard.get_mut(peer_id) {
        existing.live = live;
        if !transport.is_empty() {
            existing.transport = transport.to_owned();
        }
        if !public_ip.is_empty() {
            existing.public_ip = public_ip.to_owned();
        }
        existing.updated_at = now();
    }
}

pub fn set_offline(peer_id: &str) {
    let mut guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(existing) = guard.get_mut(peer_id) {
        existing.live = false;
        existing.transport.clear();
        existing.updated_at = now();
    }
}

/// 更新允许网段（GUI 设置成功后调用，保证列表立即反映新值）。
pub fn set_allowips(peer_id: &str, allowips: Vec<String>) {
    let mut guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(existing) = guard.get_mut(peer_id) {
        existing.allowips = allowips;
        existing.updated_at = now();
    }
}

/// 更新最近一轮速率（字节/秒）。
pub fn set_rates(peer_id: &str, up_per_sec: u64, down_per_sec: u64) {
    let mut guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(existing) = guard.get_mut(peer_id) {
        existing.up_per_sec = up_per_sec;
        existing.down_per_sec = down_per_sec;
    }
}

/// 取一条记录。
pub fn get(peer_id: &str) -> Option<MeshPeer> {
    store()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(peer_id)
        .cloned()
}

/// 全部记录（按对端 ID 排序，供 IPC 展示）。
pub fn snapshot() -> Vec<MeshPeer> {
    store()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .values()
        .cloned()
        .collect()
}

/// 删除一条记录（彻底遗忘组网关系时调用）。
pub fn forget(peer_id: &str) {
    store()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .remove(peer_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_ip_strips_cidr_prefix() {
        assert_eq!(bare_ip("100.105.92.153/10"), "100.105.92.153");
        assert_eq!(bare_ip("100.105.92.153"), "100.105.92.153");
        assert_eq!(bare_ip(" 100.64.0.1/32 "), "100.64.0.1");
    }

    #[test]
    fn upsert_keeps_existing_values_and_updates_live_state() {
        let peer_id = format!("peer-{}", uuid::Uuid::new_v4().simple());
        record(MeshPeer {
            peer_id: peer_id.clone(),
            role: "active".into(),
            service_id: "123456789".into(),
            public_key: "key".into(),
            virtual_ip: "100.64.0.2".into(),
            allowips: vec!["198.18.10.0/24".into()],
            ..MeshPeer::default()
        });
        record(MeshPeer {
            peer_id: peer_id.clone(),
            role: "active".into(),
            live: true,
            ..MeshPeer::default()
        });
        let peer = get(&peer_id).expect("应已登记");
        assert_eq!(peer.service_id, "123456789");
        assert_eq!(peer.virtual_ip, "100.64.0.2");
        assert_eq!(peer.allowips, vec!["198.18.10.0/24"]);
        assert!(peer.live);

        set_live(&peer_id, true, "turn", "203.0.113.7");
        let peer = get(&peer_id).expect("应已登记");
        assert_eq!(peer.transport, "turn");
        assert_eq!(peer.public_ip, "203.0.113.7");

        set_offline(&peer_id);
        assert!(!get(&peer_id).expect("应已登记").live);

        forget(&peer_id);
        assert!(get(&peer_id).is_none());
    }
}
