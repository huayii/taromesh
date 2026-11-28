//! 应用品牌信息缓存（About 页面 / 动态图标）。

use std::sync::Mutex;

use common::Branding;

static BRANDING: Mutex<Option<Branding>> = Mutex::new(None);

/// 内置默认品牌信息（Web Server 未配置/离线时使用）。
pub fn defaults() -> Branding {
    let (email, phone) = crate::signal::support_contact()
        .map(|contact| (contact.email, contact.phone))
        .unwrap_or_default();
    Branding {
        name: "TaroMesh".to_owned(),
        email,
        phone,
        text: "安全组网 · 远程桌面".to_owned(),
        logo_base64: String::new(),
    }
}

/// 记录服务端下发的品牌信息。
pub fn record(branding: Branding) {
    if let Ok(mut slot) = BRANDING.lock() {
        *slot = Some(branding);
    }
}

/// 取当前已知的品牌信息（未下发时为 `None`）。
pub fn get() -> Option<Branding> {
    BRANDING.lock().ok().and_then(|slot| slot.clone())
}
