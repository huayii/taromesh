//! 账号名保留词校验。
//!
//! **只用于自助注册**（client-gui / 移动端客户端经 `/api/v1/users/register`
//! 建号）：含 `admin`、`root`、`system` 等片段的名字容易与管理员/系统身份
//! 混淆。管理员在 Web 控制台手动添加用户走的是另一条路径，不受此限制。

/// 自助注册时禁止出现的片段（大小写不敏感的子串匹配）。
pub const RESERVED_ACCOUNT_FRAGMENTS: &[&str] = &[
    "admin",
    "administrator",
    "root",
    "system",
    "sysadmin",
    "superuser",
];

/// 账号名中出现的第一个保留词；没有则返回 `None`。
///
/// 子串匹配：`myadmin`、`rooter`、`system01` 都会被拒绝。
pub fn reserved_account_fragment(account: &str) -> Option<&'static str> {
    let lower = account.trim().to_ascii_lowercase();
    RESERVED_ACCOUNT_FRAGMENTS
        .iter()
        .copied()
        .find(|fragment| lower.contains(fragment))
}

/// 自助注册时该账号名是否命中保留词。
pub fn is_reserved_account_name(account: &str) -> bool {
    reserved_account_fragment(account).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_words_are_matched_case_insensitively_as_substrings() {
        for account in [
            "admin",
            "Admin",
            "superadmin",
            "my-admin",
            "root",
            "ROOTER",
            "system",
            "sysadmin",
            "system01",
            "superuser",
        ] {
            assert!(
                is_reserved_account_name(account),
                "{account} 含保留词，应被拒绝"
            );
        }
    }

    #[test]
    fn ordinary_account_names_are_accepted() {
        for account in ["alice", "bob_2026", "team-lead", "guest", "manager"] {
            assert!(
                !is_reserved_account_name(account),
                "{account} 不含保留词，应被接受"
            );
        }
        assert_eq!(reserved_account_fragment("  Alice  "), None);
        assert_eq!(reserved_account_fragment("MySystem"), Some("system"));
        // 子串命中：长名字里带保留词同样拒绝。
        assert_eq!(reserved_account_fragment("administratorx"), Some("admin"));
    }
}
