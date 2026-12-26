//! 服务实例名的唯一推导规则（service-installer / tray / updater / daemon 共用）。

use std::path::Path;

/// 配置路径 → 系统服务名。
///
/// 有配置时按配置路径派生实例后缀；配置里 `[Service] name` 非空则以它为准。
/// 没有配置时退回基名。
pub fn for_config(config_path: Option<&Path>) -> String {
    let Some(path) = config_path else {
        return service::SERVICE_NAME.to_owned();
    };
    let instance = appconfig::instance_id(path);
    let mut name = format!("{}-{instance}", service::SERVICE_NAME);
    if let Ok(config) = appconfig::Config::load(path) {
        let custom = config.service.service_name.trim();
        if !custom.is_empty() {
            name = custom.to_owned();
        }
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config(name: &str, body: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "taromesh-service-name-{name}-{}.ini",
            std::process::id()
        ));
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn no_config_uses_base_name() {
        assert_eq!(for_config(None), service::SERVICE_NAME);
    }

    #[test]
    fn config_path_and_custom_name_follow_same_rule() {
        let plain = temp_config("plain", "[Service]\n");
        let name = for_config(Some(&plain));
        assert_eq!(
            name,
            format!(
                "{}-{}",
                service::SERVICE_NAME,
                appconfig::instance_id(&plain)
            )
        );
        let custom = temp_config("custom", "[Service]\nname=taromesh-custom\n");
        assert_eq!(for_config(Some(&custom)), "taromesh-custom");
        let _ = std::fs::remove_file(plain);
        let _ = std::fs::remove_file(custom);
    }
}
