//! Passive (`_rdp` host) connection snapshot for the GUI "已经连接" list.

use std::{
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, Default)]
pub struct PassiveSession {
    pub service_id: String,
    pub peer_id: String,
    pub connected_at: i64,
    pub up_bytes: u64,
    pub down_bytes: u64,
}

fn store() -> &'static Mutex<Option<PassiveSession>> {
    static STORE: OnceLock<Mutex<Option<PassiveSession>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(None))
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs() as i64)
        .unwrap_or(0)
}

pub fn set(service_id: &str, peer_id: &str) {
    let mut guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    *guard = Some(PassiveSession {
        service_id: service_id.to_owned(),
        peer_id: peer_id.to_owned(),
        connected_at: now(),
        up_bytes: 0,
        down_bytes: 0,
    });
}

pub fn clear() {
    *store().lock().unwrap_or_else(|poison| poison.into_inner()) = None;
}

pub fn set_traffic(up_bytes: u64, down_bytes: u64) {
    if let Some(session) = store()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_mut()
    {
        session.up_bytes = up_bytes;
        session.down_bytes = down_bytes;
    }
}

pub fn get() -> Option<PassiveSession> {
    store()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
}
