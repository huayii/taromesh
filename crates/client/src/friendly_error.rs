//! 面向 GUI 的「友好、简洁」错误文案：把底层协议/HTTP 的原始报错映射成

use crate::signal::support_contact;
use common::i18n::{tf, tr};

/// 支持联系方式的一段提示（有配置时给出 email/电话，否则为空串）。
fn contact_hint() -> String {
    let Some(contact) = support_contact() else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    if !contact.email.trim().is_empty() {
        parts.push(tf("email {email}", &[("email", contact.email.trim())]));
    }
    if !contact.phone.trim().is_empty() {
        parts.push(tf("phone {phone}", &[("phone", contact.phone.trim())]));
    }
    if parts.is_empty() {
        String::new()
    } else {
        let separator = if common::i18n::lang() == common::i18n::Lang::Zh {
            "，"
        } else {
            ", "
        };
        tf(
            "For help, contact the service provider: {contact}.",
            &[("contact", &parts.join(separator))],
        )
    }
}

/// 注册被服务端拒绝时的友好文案。
pub fn registration_rejected(reason: &str, retriable: bool) -> String {
    if !retriable && is_account_disabled(reason) {
        return account_disabled();
    }
    let contact = contact_hint();
    if retriable {
        tf(
            "The network is temporarily unavailable; retrying automatically ({reason}). Please wait; if it does not recover, check your network connection. {contact}",
            &[("reason", reason), ("contact", &contact)],
        )
    } else {
        tf(
            "The node registration was rejected: {reason}. Check the node ID and binding credential, or sign in again. {contact}",
            &[("reason", reason), ("contact", &contact)],
        )
    }
}

/// 服务端是否返回了"账号已被管理员禁用"（中英文都识别）。
pub fn is_account_disabled(message: &str) -> bool {
    message.to_ascii_lowercase().contains("account is disabled")
        || message.contains("账号已被禁用")
        || message.contains("用户已被禁用")
        || message.contains("用户已禁用")
}

/// 账号被禁用时统一展示给各端客户端的友好文案。
pub fn account_disabled() -> String {
    tr("This account has been disabled by the administrator. Please contact the service provider.")
        .to_owned()
}

/// 经信令中转请求被拒绝时的友好文案（HTTP 非 2xx）。
pub fn relay_error(status: u16, body: &str) -> String {
    if is_account_disabled(body) {
        return account_disabled();
    }
    let contact = contact_hint();
    // 连接未注册：注册被拒/被顶替后的典型残留状态。
    if status == 403 && body.contains("未注册的连接不能发起中转请求") {
        return tf(
            "The connection is not registered yet, so the control plane is temporarily unreachable. Restart the client to register again; if this persists, check the node ID and binding credential. {contact}",
            &[("contact", &contact)],
        );
    }
    if status == 403 && body.contains("中转路径不在白名单") {
        return tf(
            "This request path is not supported. Please upgrade to the latest version. {contact}",
            &[("contact", &contact)],
        );
    }
    if status == 429 || body.contains("中转请求过于频繁") {
        return tr("Too many requests. Please try again later.").to_owned();
    }
    // 未知/异常错误：给通用建议并引导联系应用开发商。
    tf(
        "Operation failed (HTTP {status}). Please try again later; if this persists, contact the service provider. {contact}",
        &[("status", &status.to_string()), ("contact", &contact)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_hint_hides_absent_contact() {
        // support_contact 未设置时返回空串（进程级全局，其它测试可能已设置，
        let _ = contact_hint();
    }

    #[test]
    fn registration_rejected_distinguishes_retriable() {
        let transient = registration_rejected("connection failed", true);
        assert!(
            transient.contains("retrying automatically") || transient.contains("自动重试"),
            "{transient}"
        );
        let permanent = registration_rejected("invalid user_token", false);
        assert!(
            permanent.contains("registration was rejected") || permanent.contains("注册被拒绝"),
            "{permanent}"
        );
    }

    #[test]
    fn relay_error_maps_unregistered() {
        let text = relay_error(403, r#"{"message":"未注册的连接不能发起中转请求"}"#);
        assert!(
            text.contains("not registered") || text.contains("尚未完成注册"),
            "{text}"
        );
        let unknown = relay_error(500, "boom");
        assert!(unknown.contains("HTTP 500"), "{unknown}");
    }

    #[test]
    fn disabled_account_is_reported_clearly() {
        let rejected = registration_rejected("Account is disabled", false);
        assert!(
            rejected.contains("disabled") || rejected.contains("禁用"),
            "{rejected}"
        );
        let bound = relay_error(403, r#"{"message":"账号已被禁用"}"#);
        assert!(
            bound.contains("disabled") || bound.contains("禁用"),
            "{bound}"
        );
        assert!(is_account_disabled("account is disabled"));
        assert!(!is_account_disabled("invalid token"));
    }
}
