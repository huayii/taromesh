//! Process-wide RDP link metadata for the GUI connection lists.

use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RdpLinkInfo {
    pub peer_id: String,
    pub remote_ip: String,
    /// `p2p` / `turn` / empty when the path is not established yet.
    pub transport: String,
}

fn store() -> &'static Mutex<BTreeMap<String, RdpLinkInfo>> {
    static STORE: OnceLock<Mutex<BTreeMap<String, RdpLinkInfo>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub fn set(peer_id: &str, transport: &str, remote_ip: &str) {
    let mut guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    let entry = guard
        .entry(peer_id.to_owned())
        .or_insert_with(|| RdpLinkInfo {
            peer_id: peer_id.to_owned(),
            ..Default::default()
        });
    if !transport.is_empty() {
        entry.transport = transport.to_owned();
    }
    if !remote_ip.is_empty() {
        entry.remote_ip = remote_ip.to_owned();
    }
}

pub fn get(peer_id: &str) -> Option<RdpLinkInfo> {
    store()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(peer_id)
        .cloned()
}

pub fn remove(peer_id: &str) {
    store()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .remove(peer_id);
}
