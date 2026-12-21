//! 应用品牌信息缓存（About 页面 / 动态图标）。

use std::sync::Mutex;

use base64::Engine as _;
use common::Branding;

/// 内置 logo（PNG）。编译期嵌入，运行期零 I/O：About 页、侧边栏、
/// 窗口/任务栏图标都直接用它，不再退化成首字母占位。
///
/// 由 `scripts/gen-icons.py --brand-logo` 从 `assets/branding/taromesh-icon.svg`
/// 生成，和各平台应用图标同源。
const LOGO_PNG: &[u8] = include_bytes!("../assets/brand-logo-256.png");

static BRANDING: Mutex<Option<Branding>> = Mutex::new(None);

/// 内置 logo 的 base64（PNG）。首次调用后由 [`defaults`] 复用。
fn default_logo_base64() -> String {
    base64::engine::general_purpose::STANDARD.encode(LOGO_PNG)
}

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
        logo_base64: default_logo_base64(),
    }
}

/// 记录服务端下发的品牌信息。
///
/// 服务端没配 logo 时（`logo_base64` 为空）沿用内置 logo：商业用户想把
/// 品牌换成自己的，但绝大多数部署根本没配——留空会让界面退化成首字母。
pub fn record(mut branding: Branding) {
    if branding.logo_base64.trim().is_empty() {
        branding.logo_base64 = default_logo_base64();
    }
    if let Ok(mut slot) = BRANDING.lock() {
        *slot = Some(branding);
    }
}

/// 取当前已知的品牌信息（未下发时为 `None`）。
pub fn get() -> Option<Branding> {
    BRANDING.lock().ok().and_then(|slot| slot.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_carry_the_builtin_logo() {
        let branding = defaults();
        assert_eq!(branding.name, "TaroMesh");
        assert!(!branding.logo_base64.is_empty(), "内置 logo 不能为空");
        // 必须是合法 PNG：界面直接放进 <img src="data:image/png;base64,...">。
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&branding.logo_base64)
            .expect("内置 logo 是合法 base64");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "内置 logo 必须是 PNG");
    }

    #[test]
    fn record_keeps_builtin_logo_when_server_sends_none() {
        // 模拟服务端只下发文字、没配 logo 的情况。
        record(Branding {
            name: "Acme".to_owned(),
            email: String::new(),
            phone: String::new(),
            text: "custom".to_owned(),
            logo_base64: String::new(),
        });
        let branding = get().expect("record 之后应能取到");
        assert_eq!(branding.name, "Acme");
        assert!(
            !branding.logo_base64.is_empty(),
            "空 logo 应回落到内置 logo"
        );
    }
}
