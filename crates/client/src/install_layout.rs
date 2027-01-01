//! 安装程序布局（Program Files / opt + ProgramData / etc）的更新后自修复。
//!
//! 旧版自动更新器把整个程序目录替换成绿色 zip 布局，会：
//! - 丢掉安装程序生成的卸载器；
//! - 把 zip 里的模板 config.ini 留在程序目录，遮蔽系统配置并让 GUI
//!   派生出另一个服务实例名。
//!
//! 新托盘（管理员）和更新器在升级后调用这里，把卸载器补回并移走模板。

use std::path::Path;

/// 修复安装版目录（幂等）。失败只记录，不阻断更新/启动。
pub fn repair_installed_layout(root: &Path, config_path: Option<&Path>) {
    let Some(root) = install_root(root) else {
        return;
    };
    if !is_installed_layout(&root, config_path) {
        return;
    }
    remove_shadow_template(&root, config_path);
    restore_uninstaller(&root);
}

fn install_root(dir: &Path) -> Option<&Path> {
    if dir.file_name().and_then(|name| name.to_str()) == Some("service") {
        return dir.parent();
    }
    Some(dir)
}

/// 当前程序目录是否是安装程序布局（Program Files / /opt + 系统配置/数据目录）。
pub fn is_installed_layout(root: &Path, config_path: Option<&Path>) -> bool {
    config_path.is_some_and(|path| !path.starts_with(root))
        || appconfig::installed_program_dir().is_some_and(|dir| same_dir(&dir, root))
        || root.join("uninstall.exe").is_file()
        || root.join("uninstall.sh").is_file()
}

/// 客户端安装形态：macOS 统一为 app；Windows/Linux 区分安装版和绿色版。
pub fn install_kind(root: &Path, config_path: Option<&Path>) -> &'static str {
    if cfg!(target_os = "macos") {
        return "app";
    }
    let root = install_root(root).unwrap_or(root);
    if is_installed_layout(root, config_path) {
        "installed"
    } else {
        "portable"
    }
}

/// 与当前安装形态对应的包变体（服务端选择时可按 install_kind 匹配，variant 仅作辅助）。
pub fn install_variant(root: &Path, config_path: Option<&Path>) -> &'static str {
    if cfg!(target_os = "macos") {
        return "app";
    }
    if install_kind(root, config_path) == "installed" {
        if cfg!(windows) {
            "nsis"
        } else if cfg!(target_os = "linux") {
            "run"
        } else {
            ""
        }
    } else {
        "zip"
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |path: &Path| {
        std::fs::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('/', "\\")
            .to_ascii_lowercase()
    };
    norm(a) == norm(b)
}

fn remove_shadow_template(root: &Path, config_path: Option<&Path>) {
    let Some(system) = config_path.filter(|path| !path.starts_with(root)) else {
        return;
    };
    if !system.is_file() {
        return;
    }
    let shadow = root.join(appconfig::CONFIG_FILE_NAME);
    if !shadow.is_file() {
        return;
    }
    let backup = root.join("config.ini.update-shadow-backup");
    let _ = std::fs::remove_file(&backup);
    if let Err(error) = std::fs::rename(&shadow, &backup) {
        eprintln!(
            "Warning: failed to move shadow config {}: {error}",
            shadow.display()
        );
    }
}

#[cfg(windows)]
fn restore_uninstaller(root: &Path) {
    let target = root.join("uninstall.exe");
    if target.is_file() {
        return;
    }
    let template = root.join("service").join("TaroMeshUninstall.exe.template");
    if template.is_file() {
        if let Err(error) = std::fs::copy(&template, &target) {
            eprintln!(
                "Warning: failed to restore installer-owned uninstaller {}: {error}",
                target.display()
            );
        }
    }
}

#[cfg(target_os = "linux")]
fn restore_uninstaller(root: &Path) {
    let target = root.join("uninstall.sh");
    if target.is_file() {
        return;
    }
    let template = root.join("service").join("TaroMeshUninstall.sh.template");
    if template.is_file() {
        if let Err(error) = std::fs::copy(&template, &target) {
            eprintln!(
                "Warning: failed to restore installer-owned uninstaller {}: {error}",
                target.display()
            );
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn restore_uninstaller(_root: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "taromesh-install-repair-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn installed_layout_moves_shadow_and_restores_uninstaller() {
        let base = temp_dir("installed");
        let root = base.join("ProgramFiles").join("TaroMesh");
        let service = root.join("service");
        let system = base.join("ProgramData").join("config.ini");
        std::fs::create_dir_all(&service).unwrap();
        std::fs::create_dir_all(system.parent().unwrap()).unwrap();
        std::fs::write(&system, "user").unwrap();
        std::fs::write(root.join("config.ini"), "template").unwrap();
        let template = if cfg!(windows) {
            "TaroMeshUninstall.exe.template"
        } else {
            "TaroMeshUninstall.sh.template"
        };
        std::fs::write(service.join(template), "uninstaller").unwrap();
        repair_installed_layout(&root, Some(&system));
        assert!(!root.join("config.ini").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("config.ini.update-shadow-backup")).unwrap(),
            "template"
        );
        let restored = if cfg!(windows) {
            root.join("uninstall.exe")
        } else {
            root.join("uninstall.sh")
        };
        assert_eq!(std::fs::read_to_string(restored).unwrap(), "uninstaller");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn portable_layout_is_not_touched() {
        let base = temp_dir("portable");
        let root = base.join("green");
        std::fs::create_dir_all(root.join("service")).unwrap();
        std::fs::write(root.join("config.ini"), "portable").unwrap();
        repair_installed_layout(&root, Some(&root.join("config.ini")));
        assert_eq!(
            std::fs::read_to_string(root.join("config.ini")).unwrap(),
            "portable"
        );
        assert!(!root.join("config.ini.update-shadow-backup").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn install_profile_matches_layout_and_variant() {
        let base = temp_dir("profile");
        let portable = base.join("green");
        std::fs::create_dir_all(&portable).unwrap();
        let local_config = portable.join("config.ini");
        std::fs::write(&local_config, "portable").unwrap();

        let installed = base.join("installed");
        std::fs::create_dir_all(&installed).unwrap();
        let system_config = base.join("ProgramData").join("config.ini");
        std::fs::create_dir_all(system_config.parent().unwrap()).unwrap();
        std::fs::write(&system_config, "user").unwrap();

        if cfg!(target_os = "macos") {
            assert_eq!(install_kind(&portable, Some(&local_config)), "app");
            assert_eq!(install_variant(&portable, Some(&local_config)), "app");
            assert_eq!(install_kind(&installed, Some(&system_config)), "app");
            assert_eq!(install_variant(&installed, Some(&system_config)), "app");
        } else {
            assert_eq!(install_kind(&portable, Some(&local_config)), "portable");
            assert_eq!(install_variant(&portable, Some(&local_config)), "zip");
            assert_eq!(install_kind(&installed, Some(&system_config)), "installed");
            let expected_variant = if cfg!(windows) { "nsis" } else { "run" };
            assert_eq!(
                install_variant(&installed, Some(&system_config)),
                expected_variant
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
