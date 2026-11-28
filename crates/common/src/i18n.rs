//! 轻量多语言（中文/英文），供客户端、clientd、web-server 与 signal 共用。

use std::sync::Once;
use std::sync::atomic::{AtomicU8, Ordering};

#[path = "i18n_zh.rs"]
mod i18n_zh;

/// 支持的语言。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    /// 英文（默认/回退）。
    En,
    /// 中文。
    Zh,
}

impl Lang {
    /// 从语言标签（`zh-CN`、`en-US`、`zh`）解析；无法识别返回 `None`。
    pub fn from_tag(tag: &str) -> Option<Self> {
        let tag = tag.trim().to_ascii_lowercase();
        if tag.is_empty() {
            return None;
        }
        let primary = tag.split(['-', '_']).next().unwrap_or("");
        match primary {
            "zh" => Some(Self::Zh),
            "en" => Some(Self::En),
            _ => None,
        }
    }
}

const EN: u8 = 0;
const ZH: u8 = 1;

static GLOBAL: AtomicU8 = AtomicU8::new(EN);
static INIT: Once = Once::new();

fn load_global() -> Lang {
    INIT.call_once(|| {
        let lang = detect_os_lang();
        GLOBAL.store(encode(lang), Ordering::Relaxed);
    });
    decode(GLOBAL.load(Ordering::Relaxed))
}

fn encode(lang: Lang) -> u8 {
    match lang {
        Lang::En => EN,
        Lang::Zh => ZH,
    }
}

fn decode(value: u8) -> Lang {
    if value == ZH { Lang::Zh } else { Lang::En }
}

/// 按环境变量/操作系统选择语言（进程级默认值）。
pub fn detect_os_lang() -> Lang {
    if let Some(lang) = env_lang() {
        return lang;
    }
    #[cfg(windows)]
    if let Some(lang) = windows_ui_lang() {
        return lang;
    }
    #[cfg(target_os = "macos")]
    if let Some(lang) = macos_ui_lang() {
        return lang;
    }
    Lang::En
}

fn env_lang() -> Option<Lang> {
    // 显式覆盖优先。
    if let Ok(value) = std::env::var("TAROMESH_LANG")
        && let Some(lang) = Lang::from_tag(&value)
    {
        return Some(lang);
    }
    for key in ["LC_ALL", "LC_MESSAGES", "LANGUAGE", "LANG"] {
        if let Ok(value) = std::env::var(key)
            && let Some(lang) = Lang::from_tag(&value)
        {
            return Some(lang);
        }
    }
    None
}

#[cfg(windows)]
fn windows_ui_lang() -> Option<Lang> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // LANGID 的低 10 位是主语言 ID；0x04 = 中文。
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    if (lang_id & 0x3ff) == 0x04 {
        Some(Lang::Zh)
    } else {
        Some(Lang::En)
    }
}

#[cfg(target_os = "macos")]
fn macos_ui_lang() -> Option<Lang> {
    // GUI/daemon 由 launchd 拉起时通常没有 LANG；读系统偏好里的首选语言。
    let output = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let text = text.to_ascii_lowercase();
    if text.contains("\"zh") {
        Some(Lang::Zh)
    } else {
        Some(Lang::En)
    }
}

/// 当前语言（请求作用域优先，其次进程级默认值）。
pub fn lang() -> Lang {
    #[cfg(feature = "request-lang")]
    if let Ok(lang) = REQ_LANG.try_with(|value| *value) {
        return lang;
    }
    load_global()
}

/// 覆盖进程级默认语言（配置文件 `[Service] language=zh|en` 等场景）。
pub fn set_lang(lang: Lang) {
    INIT.call_once(|| {});
    GLOBAL.store(encode(lang), Ordering::Relaxed);
}

/// 静态文案翻译：中文查词典，缺失/英文原样返回。
pub fn tr(message: &'static str) -> &'static str {
    match lang() {
        Lang::En => message,
        Lang::Zh => i18n_zh::lookup(message).unwrap_or(message),
    }
}

/// 带占位符的翻译：`tf("Deleted {name}", &[("name", name)])`。
pub fn tf(message: &'static str, vars: &[(&str, &str)]) -> String {
    let template = tr(message);
    if vars.is_empty() {
        return template.to_owned();
    }
    let mut text = template.to_owned();
    for (key, value) in vars {
        text = text.replace(&format!("{{{key}}}"), value);
    }
    text
}

/// 按 `Accept-Language` 选择语言（q 值降序；无法识别的一律英文）。
pub fn from_accept_language(header: Option<&str>) -> Lang {
    let Some(header) = header else {
        return Lang::En;
    };
    // 先按 q 值排序（缺省 1.0，q=0 表示显式拒绝）。
    let mut tags: Vec<(&str, f32)> = header
        .split(',')
        .filter_map(|part| {
            let mut pieces = part.trim().split(';');
            let tag = pieces.next()?.trim();
            if tag.is_empty() {
                return None;
            }
            let mut q = 1.0_f32;
            for piece in pieces {
                if let Some(value) = piece.trim().strip_prefix("q=")
                    && let Ok(parsed) = value.parse::<f32>()
                {
                    q = parsed;
                }
            }
            Some((tag, q))
        })
        .collect();
    tags.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (tag, q) in tags {
        if q <= 0.0 {
            continue;
        }
        // 只支持中文/英文：其它语言继续找，最终回退英文。
        if let Some(lang) = Lang::from_tag(tag) {
            return lang;
        }
    }
    Lang::En
}

#[cfg(feature = "request-lang")]
tokio::task_local! {
    static REQ_LANG: Lang;
}

/// 在请求作用域内执行（Web 服务按 `Accept-Language` 选择语言）。
#[cfg(feature = "request-lang")]
pub async fn scope_lang<F: std::future::Future>(lang: Lang, future: F) -> F::Output {
    REQ_LANG.scope(lang, future).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tags() {
        assert_eq!(Lang::from_tag("zh-CN"), Some(Lang::Zh));
        assert_eq!(Lang::from_tag("en_US"), Some(Lang::En));
        assert_eq!(Lang::from_tag("fr"), None);
    }

    #[test]
    fn accept_language_prefers_q_value() {
        assert_eq!(
            from_accept_language(Some("en-US;q=0.4, zh-CN;q=0.9")),
            Lang::Zh
        );
        assert_eq!(
            from_accept_language(Some("zh-CN;q=0.2, en;q=0.8")),
            Lang::En
        );
        assert_eq!(from_accept_language(Some("fr-FR, de;q=0.5")), Lang::En);
        assert_eq!(from_accept_language(None), Lang::En);
    }

    #[test]
    fn unknown_message_falls_back_to_english() {
        // 词典里没有的 msgid 原样返回；断言不依赖进程语言。
        assert!(tr("__no_such_message__").contains("__no_such_message__"));
    }
}
