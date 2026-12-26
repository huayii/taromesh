//! 桌面端自动更新器：检查 / 下载 / 应用 / 回滚。

use common::i18n::{tf, tr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(action) = args.first().map(String::as_str) else {
        eprintln!("{}", tr(USAGE));
        return ExitCode::from(2);
    };
    let opts = match Options::parse(&args[1..]) {
        Ok(opts) => opts,
        Err(error) => {
            eprintln!(
                "{}",
                tf(
                    "Invalid arguments: {error}",
                    &[("error", &error.to_string())]
                )
            );
            return ExitCode::from(2);
        }
    };
    let result = match action {
        "version" => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "check" => check(&opts),
        "download" => download(&opts),
        "apply" => apply(&opts),
        "rollback" => rollback(&opts),
        other => {
            eprintln!(
                "{}",
                tf(
                    "Unknown command: {other}\n{usage}",
                    &[("other", other), ("usage", tr(USAGE))]
                )
            );
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!(
                "{}",
                tf("Failed: {error}", &[("error", &error.to_string())])
            );
            ExitCode::FAILURE
        }
    }
}

const USAGE: &str = "Usage:\n  taromesh-updater check    [--config <path>] [--channel <c>] [--output json]\n  taromesh-updater download  --config <path> --stage <dir> [--channel <c>]\n  taromesh-updater apply     --root <dir> --stage <dir> [--config <path>] [--app <bundle>] [--relaunch-gui]\n  taromesh-updater rollback  --root <dir>\n  taromesh-updater version";

#[derive(Debug, Default)]
struct Options {
    config: Option<PathBuf>,
    stage: Option<PathBuf>,
    root: Option<PathBuf>,
    app: Option<PathBuf>,
    channel: Option<String>,
    output_json: bool,
    relaunch_gui: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut opts = Self::default();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--config" => opts.config = Some(PathBuf::from(next(&mut iter, arg)?)),
                "--stage" => opts.stage = Some(PathBuf::from(next(&mut iter, arg)?)),
                "--root" => opts.root = Some(PathBuf::from(next(&mut iter, arg)?)),
                "--app" => opts.app = Some(PathBuf::from(next(&mut iter, arg)?)),
                "--channel" => opts.channel = Some(next(&mut iter, arg)?),
                "--output" => {
                    let value = next(&mut iter, arg)?;
                    opts.output_json = value.eq_ignore_ascii_case("json");
                }
                "--relaunch-gui" => opts.relaunch_gui = true,
                other => return Err(tf("Unknown argument {other}", &[("other", other)])),
            }
        }
        Ok(opts)
    }
}

fn next(iter: &mut std::slice::Iter<'_, String>, flag: &str) -> Result<String, String> {
    iter.next()
        .cloned()
        .ok_or_else(|| tf("{flag} is missing a value", &[("flag", flag)]))
}

/// 从配置解析更新基地址（`TAROMESH_AUTO_UPDATE` > `auto_update_url` >
#[cfg(feature = "update")]
fn update_base(config: Option<&Path>) -> Option<String> {
    client::update::resolve_update_info(config).update_base_url
}

#[cfg(feature = "update")]
fn check(opts: &Options) -> Result<(), String> {
    let base = update_base(opts.config.as_deref()).ok_or_else(|| {
        tr("Failed to resolve the update URL (TAROMESH_AUTO_UPDATE / auto_update_url)").to_owned()
    })?;
    let channel = opts.channel.clone().unwrap_or_else(|| "stable".to_owned());
    let current = env!("CARGO_PKG_VERSION");
    let runtime = tokio::runtime::Runtime::new().map_err(|e| {
        tf(
            "Failed to create the runtime: {e}",
            &[("e", &e.to_string())],
        )
    })?;
    let manifest = runtime
        .block_on(client::update::check_update(&base, &channel, current))
        .map_err(|e| {
            tf(
                "Failed to check for updates: {e}",
                &[("e", &format!("{e:#}"))],
            )
        })?;
    match &manifest {
        Some(manifest) => {
            if opts.output_json {
                let value = serde_json::json!({
                    "update_available": true,
                    "latest_version": manifest.latest_version,
                    "min_version": manifest.min_version,
                    "version_code": manifest.version_code,
                    "url_type": manifest.url_type,
                    "url": manifest.url,
                    "sha256": manifest.sha256,
                    "size": manifest.size,
                    "notes": manifest.notes,
                    "mandatory": manifest.is_mandatory(current),
                });
                println!("{value}");
            } else {
                let forced = if manifest.is_mandatory(current) {
                    tr(" (forced update)")
                } else {
                    ""
                };
                println!(
                    "{}",
                    tf(
                        "New version {new} (current {current}){forced}",
                        &[
                            ("new", manifest.latest_version.as_deref().unwrap_or("?")),
                            ("current", current),
                            ("forced", forced),
                        ]
                    )
                );
                if let Some(notes) = manifest.notes.as_deref().filter(|n| !n.is_empty()) {
                    println!("{}", tf("Release notes:\n{notes}", &[("notes", notes)]));
                }
            }
        }
        None => {
            if opts.output_json {
                println!("{}", serde_json::json!({"update_available": false}));
            } else {
                println!(
                    "{}",
                    tf("Already up to date ({current})", &[("current", current)])
                );
            }
        }
    }
    Ok(())
}

#[cfg(not(feature = "update"))]
fn check(_opts: &Options) -> Result<(), String> {
    Err(tr("Auto-update is not enabled in this build (build with --features update)").to_owned())
}

#[cfg(feature = "update")]
fn download(opts: &Options) -> Result<(), String> {
    let stage = opts
        .stage
        .as_deref()
        .ok_or_else(|| tr("download requires --stage <directory>").to_owned())?;
    let base = update_base(opts.config.as_deref())
        .ok_or_else(|| tr("Auto-update is not configured").to_owned())?;
    let channel = opts.channel.clone().unwrap_or_else(|| "stable".to_owned());
    let current = env!("CARGO_PKG_VERSION");
    let runtime = tokio::runtime::Runtime::new().map_err(|e| {
        tf(
            "Failed to create the runtime: {e}",
            &[("e", &e.to_string())],
        )
    })?;
    let manifest = runtime
        .block_on(client::update::check_update(&base, &channel, current))
        .map_err(|e| {
            tf(
                "Failed to check for updates: {e}",
                &[("e", &format!("{e:#}"))],
            )
        })?
        .ok_or_else(|| tr("Already up to date; nothing to download").to_owned())?;
    // 失败时清掉半成品暂存目录（除非配置了 keep_update_files 便于排查）。
    let result = runtime.block_on(client::update::download_and_stage(&base, &manifest, stage));
    if result.is_err() && !keep_update_files(opts.config.as_deref()) {
        let _ = std::fs::remove_dir_all(stage);
    }
    let size = result.map_err(|e| {
        tf(
            "Download/verification failed: {e}",
            &[("e", &format!("{e:#}"))],
        )
    })?;
    println!(
        "{}",
        tf(
            "Downloaded and extracted to {path} ({bytes} bytes, sha256 verified)",
            &[
                ("path", &stage.display().to_string()),
                ("bytes", &size.to_string()),
            ]
        )
    );
    Ok(())
}

#[cfg(not(feature = "update"))]
fn download(_opts: &Options) -> Result<(), String> {
    Err(tr("Auto-update is not enabled in this build (build with --features update)").to_owned())
}

/// 自动更新完成（成功或自动回滚）后是否保留更新目录。
fn keep_update_files(config_path: Option<&Path>) -> bool {
    config_path
        .and_then(|path| appconfig::Config::load(path).ok())
        .map(|config| config.service.keep_update_files)
        .unwrap_or(false)
}

/// 清理下载暂存目录；`keep` 为真或 stage 已改名为 root 时不动作。
fn clean_stage(stage: &Path, root: &Path, keep: bool) {
    if keep || stage == root || !stage.is_dir() {
        return;
    }
    let _ = std::fs::remove_dir_all(stage);
}

fn apply(opts: &Options) -> Result<(), String> {
    let root = opts
        .root
        .as_deref()
        .ok_or_else(|| tr("apply requires --root <install directory>").to_owned())?;
    let stage = opts
        .stage
        .as_deref()
        .ok_or_else(|| tr("apply requires --stage <staging directory>").to_owned())?;
    if !root.is_dir() {
        return Err(tf(
            "Root directory does not exist: {path}",
            &[("path", &root.display().to_string())],
        ));
    }
    if !stage.is_dir() {
        return Err(tf(
            "Stage directory does not exist: {path}",
            &[("path", &stage.display().to_string())],
        ));
    }
    let config_path = opts
        .config
        .clone()
        .or_else(|| {
            let candidate = root.join(appconfig::CONFIG_FILE_NAME);
            candidate.exists().then_some(candidate)
        })
        .or_else(|| appconfig::system_config_path().filter(|path| path.exists()));
    let keep = keep_update_files(config_path.as_deref());
    let spec = build_spec(root, config_path.as_deref());
    let state = service::state(&spec).unwrap_or(service::ServiceState::Unknown);
    // 只处理"确实在跑"的服务：NotInstalled/Unknown/Stopped 一律不动
    let was_running = state.is_running();

    // 1. 停服务（释放 client.exe / wintun.dll 的文件锁）。
    if was_running {
        let _ = service::stop(&spec);
    }
    // 2. 结束托盘（它也在 service/ 下，锁 exe）。GUI 应先自行退出——但退出
    kill_tray();
    // 旧 GUI 可能阻塞在等待本更新器返回（Linux pkexec / macOS osascript），
    // Windows 回退路径的 GUI 也会锁住安装目录。必须主动结束它，不能只等：
    // 等待只会超时后 rename 失败（Windows）或留下旧窗口（Linux/macOS）。
    terminate_gui(root);
    wait_for_process_exit(
        if cfg!(windows) {
            "client-gui.exe"
        } else {
            "client-gui"
        },
        Duration::from_secs(5),
    );
    if cfg!(windows) {
        std::thread::sleep(Duration::from_millis(800));
    }

    #[cfg(target_os = "macos")]
    let mac_app = if stage.join("TaroMesh.app").is_dir() {
        let install = install_macos_app_bundle(stage, opts.app.as_deref())?;
        if let Err(error) = extract_macos_runtime_resources(&install.target, stage) {
            rollback_macos_app(&install);
            clean_stage(stage, root, keep);
            return Err(error);
        }
        Some(install)
    } else {
        None
    };

    // 3. 把旧目录里的用户态（配置/库/证书）并入 stage。
    if let Err(error) = preserve_user_state(root, stage) {
        #[cfg(target_os = "macos")]
        if let Some(install) = &mac_app {
            rollback_macos_app(install);
        }
        clean_stage(stage, root, keep);
        return Err(error);
    }
    #[cfg(target_os = "macos")]
    let mac_app_update = mac_app.is_some();
    #[cfg(not(target_os = "macos"))]
    let mac_app_update = false;
    if !mac_app_update {
        remove_shadowing_template_config(root, stage, config_path.as_deref());
    }
    if let Err(error) = prepare_installed_update(root, stage, config_path.as_deref()) {
        #[cfg(target_os = "macos")]
        if let Some(install) = &mac_app {
            rollback_macos_app(install);
        }
        clean_stage(stage, root, keep);
        return Err(error);
    }

    // 4. 原子交换（stage 必须是 root 的同卷兄弟目录）。
    let parent = root
        .parent()
        .ok_or_else(|| tr("root has no parent directory").to_owned())?;
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| tr("root has no directory name").to_owned())?;
    let ts = unix_now();
    let backup = parent.join(format!("{name}.update-backup-{ts}"));
    if let Err(error) = std::fs::rename(root, &backup) {
        #[cfg(target_os = "macos")]
        if let Some(install) = &mac_app {
            rollback_macos_app(install);
        }
        clean_stage(stage, root, keep);
        return Err(tf(
            "Failed to back up the old directory (is a program still using it?): {error}",
            &[("error", &error.to_string())],
        ));
    }
    if let Err(error) = std::fs::rename(stage, root) {
        // 换回旧目录，保持可用；stage 原样保留由调用方（或此处的默认清理）处理。
        let _ = std::fs::rename(&backup, root);
        #[cfg(target_os = "macos")]
        if let Some(install) = &mac_app {
            rollback_macos_app(install);
        }
        clean_stage(stage, root, keep);
        return Err(tf(
            "Failed to switch to the new version: {error}",
            &[("error", &error.to_string())],
        ));
    }
    // 安装版：把旧更新器可能删掉的卸载器从新版模板补回，并移走模板配置。
    client::install_layout::repair_installed_layout(root, config_path.as_deref());
    // 记下回滚点，供 rollback 使用。
    let _ = std::fs::write(
        root.join(".taromesh-update-backup"),
        backup.to_string_lossy().as_ref(),
    );

    // 5. 重启服务；失败则自动回滚。
    if was_running {
        if let Err(error) = service::restart(&spec) {
            let _ = std::fs::write(
                root.join("service-update-failed.json"),
                serde_json::json!({ "error": error.to_string() }).to_string(),
            );
            let failed = parent.join(format!("{name}.update-failed-{ts}"));
            let _ = std::fs::rename(root, &failed);
            let _ = std::fs::rename(&backup, root);
            if !keep {
                let _ = std::fs::remove_dir_all(&failed);
            }
            #[cfg(target_os = "macos")]
            if let Some(install) = &mac_app {
                rollback_macos_app(install);
            }
            let _ = service::restart(&spec);
            return Err(tf(
                "The new version failed to start; rolled back to the old version: {error}",
                &[("error", &error.to_string())],
            ));
        }
    }

    // 6. 清理更早的回滚/失败目录。
    cleanup_old_backups(parent, &name, &backup);

    // 7. 更新完成：默认删除本次回滚备份（不再支持 rollback）；调试时由
    if !keep {
        let _ = std::fs::remove_dir_all(&backup);
        let _ = std::fs::remove_file(root.join(".taromesh-update-backup"));
        #[cfg(target_os = "macos")]
        if let Some(install) = &mac_app {
            let _ = std::fs::remove_dir_all(&install.backup);
        }
    }

    if opts.relaunch_gui {
        #[cfg(target_os = "macos")]
        if let Some(install) = &mac_app {
            relaunch_macos_app(&install.target);
        } else {
            relaunch_gui(root, config_path.as_deref());
        }
        #[cfg(not(target_os = "macos"))]
        relaunch_gui(root, config_path.as_deref());
    }
    println!(
        "{}",
        tf(
            "Update complete: {path}",
            &[("path", &root.display().to_string())]
        )
    );
    Ok(())
}

fn rollback(opts: &Options) -> Result<(), String> {
    let root = opts
        .root
        .as_deref()
        .ok_or_else(|| tr("rollback requires --root <install directory>").to_owned())?;
    let marker = root.join(".taromesh-update-backup");
    let backup = std::fs::read_to_string(&marker)
        .map_err(|_| tr("No rollback point found (.taromesh-update-backup)").to_owned())?;
    let backup = PathBuf::from(backup.trim());
    if !backup.is_dir() {
        return Err(tf(
            "Rollback directory does not exist: {path}",
            &[("path", &backup.display().to_string())],
        ));
    }
    let config_path = opts.config.clone().or_else(|| {
        let candidate = root.join(appconfig::CONFIG_FILE_NAME);
        candidate.exists().then_some(candidate)
    });
    let keep = keep_update_files(config_path.as_deref());
    let spec = build_spec(root, config_path.as_deref());
    let state = service::state(&spec).unwrap_or(service::ServiceState::Unknown);
    let was_running = state.is_running();
    if was_running {
        let _ = service::stop(&spec);
    }
    kill_tray();
    terminate_gui(root);
    wait_for_process_exit(
        if cfg!(windows) {
            "client-gui.exe"
        } else {
            "client-gui"
        },
        Duration::from_secs(5),
    );

    let parent = root
        .parent()
        .ok_or_else(|| tr("root has no parent directory").to_owned())?;
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| tr("root has no directory name").to_owned())?;
    let failed = parent.join(format!("{name}.update-rolledback-{}", unix_now()));
    std::fs::rename(root, &failed).map_err(|e| {
        tf(
            "Failed to move the current version: {e}",
            &[("e", &e.to_string())],
        )
    })?;
    if let Err(error) = std::fs::rename(&backup, root) {
        let _ = std::fs::rename(&failed, root);
        return Err(tf(
            "Failed to restore the old version: {error}",
            &[("error", &error.to_string())],
        ));
    }
    let _ = std::fs::remove_file(root.join(".taromesh-update-backup"));
    // 默认删除被替换下来的新版本目录；调试时用 keep_update_files=1 保留。
    if !keep {
        let _ = std::fs::remove_dir_all(&failed);
    }
    if state != service::ServiceState::NotInstalled {
        let _ = service::restart(&spec);
    }
    println!(
        "{}",
        tf(
            "Rolled back to the old version: {path}",
            &[("path", &root.display().to_string())]
        )
    );
    Ok(())
}

/// 从绿色目录构造系统服务注册项（与 `service-installer` 的派生规则一致）。
fn build_spec(root: &Path, config_path: Option<&Path>) -> service::ServiceSpec {
    let service_dir = root.join("service");
    let mut spec = service::ServiceSpec::from_dir(&service_dir, None);
    spec.name = client::service_name::for_config(config_path);
    spec
}

/// 安装版（配置在 ProgramData / /etc）升级时，新包根目录的模板 `config.ini`
/// 会被 GUI 的 `appconfig::discover` 优先发现，遮蔽用户的系统配置，看起来像配置丢失。
/// 删除 stage 里的模板，让 GUI / 服务继续使用原来的系统配置。
fn remove_shadowing_template_config(root: &Path, stage: &Path, config_path: Option<&Path>) {
    let Some(config) = config_path else {
        return;
    };
    if config.starts_with(root) {
        return;
    }
    let staged = stage.join(appconfig::CONFIG_FILE_NAME);
    if staged.is_file() {
        let _ = std::fs::remove_file(&staged);
    }
}

/// 安装程序布局（Program Files / opt）的更新前整理：
///
/// - Windows：保留安装程序生成的 `uninstall.exe`，避免目录交换后卸载入口消失；
/// - Linux 桌面版：把绿色 zip 的扁平布局改回安装布局（bin/ + service/ 符号
///   链接 + 卸载脚本/安装清单），保留卸载入口和既有目录约定。
fn prepare_installed_update(
    root: &Path,
    stage: &Path,
    config_path: Option<&Path>,
) -> Result<(), String> {
    let installed = config_path.is_some_and(|path| !path.starts_with(root))
        || appconfig::installed_program_dir().is_some_and(|dir| same_dir(&dir, root))
        || root.join("uninstall.exe").is_file()
        || root.join("uninstall.sh").is_file();
    if !installed {
        return Ok(());
    }
    #[cfg(windows)]
    {
        copy_file_if_exists(&root.join("uninstall.exe"), &stage.join("uninstall.exe"));
    }
    #[cfg(target_os = "linux")]
    {
        adapt_linux_installed_stage(root, stage)?;
    }
    let _ = (stage, config_path);
    Ok(())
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

#[cfg(target_os = "linux")]
fn adapt_linux_installed_stage(root: &Path, stage: &Path) -> Result<(), String> {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let bin = stage.join("bin");
    std::fs::create_dir_all(&bin).map_err(|e| format!("create bin dir: {e}"))?;
    let service = stage.join("service");
    let mut linked = Vec::new();
    for name in ["client", "service-installer", "taromesh-tray"] {
        let from = service.join(name);
        if from.is_file() {
            let to = bin.join(name);
            std::fs::rename(&from, &to).map_err(|e| format!("move {name}: {e}"))?;
            linked.push(name);
        }
    }
    if stage.join("ipc-probe").is_file() {
        std::fs::rename(stage.join("ipc-probe"), bin.join("ipc-probe"))
            .map_err(|e| format!("move ipc-probe: {e}"))?;
    }
    let updater = stage.join("taromesh-updater");
    if updater.is_file() {
        std::fs::rename(&updater, bin.join("taromesh-updater"))
            .map_err(|e| format!("move taromesh-updater: {e}"))?;
        symlink("bin/taromesh-updater", &updater).map_err(|e| format!("link updater: {e}"))?;
    }
    for name in linked {
        let link = service.join(name);
        symlink(Path::new("..").join("bin").join(name), &link)
            .map_err(|e| format!("link service/{name}: {e}"))?;
    }
    for name in ["uninstall.sh", "install.ini"] {
        let from = root.join(name);
        if from.is_file() {
            let to = stage.join(name);
            std::fs::copy(&from, &to).map_err(|e| format!("preserve {name}: {e}"))?;
            if name == "uninstall.sh" {
                let _ = std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o755));
            }
        }
    }
    Ok(())
}

/// 把旧目录里的用户态文件并入 stage（覆盖模板），确保升级后配置/账号不丢。
fn preserve_user_state(root: &Path, stage: &Path) -> Result<(), String> {
    copy_file_if_exists(
        &root.join(appconfig::CONFIG_FILE_NAME),
        &stage.join(appconfig::CONFIG_FILE_NAME),
    );
    let old_service = root.join("service");
    let new_service = stage.join("service");
    if old_service.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&old_service) {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() {
                    // 证书目录与 RDP 共享目录。
                    if name == "certs" {
                        // dev-ca.crt 例外：以**新包**里的为准（重新签发/轮换
                        // 后旧 CA 会让信令 wss 握手失败）；其余证书（用户自
                        // 备的私有化 CA/证书）照旧保留。
                        copy_dir_keep_new_certs(
                            &path,
                            &new_service.join("certs"),
                            &new_service.join("certs").join("dev-ca.crt"),
                        )
                        .map_err(|e| {
                            tf(
                                "Failed to copy {name}: {e}",
                                &[("name", name.as_str()), ("e", &e.to_string())],
                            )
                        })?;
                    } else if name == "rdp-shared" {
                        copy_dir_if_exists(&path, &new_service.join(&name)).map_err(|e| {
                            tf(
                                "Failed to copy {name}: {e}",
                                &[("name", name.as_str()), ("e", &e.to_string())],
                            )
                        })?;
                    }
                    continue;
                }
                let is_data = name.ends_with(".db")
                    || name.ends_with(".db-wal")
                    || name.ends_with(".db-shm")
                    || name == "service-install.log";
                if is_data {
                    copy_file_if_exists(&path, &new_service.join(&name));
                }
            }
        }
    }
    Ok(())
}

fn copy_file_if_exists(from: &Path, to: &Path) {
    if !from.is_file() {
        return;
    }
    if let Some(parent) = to.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 覆盖式复制；失败只告警（尽力保留用户态）。
    if let Err(error) = std::fs::copy(from, to) {
        eprintln!(
            "{}",
            tf(
                "Warning: failed to keep {path}: {error}",
                &[
                    ("path", &from.display().to_string()),
                    ("error", &error.to_string())
                ]
            )
        );
    }
}

fn copy_dir_if_exists(from: &Path, to: &Path) -> std::io::Result<()> {
    if !from.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)?.flatten() {
        let path = entry.path();
        let dest = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir_if_exists(&path, &dest)?;
        } else {
            std::fs::copy(&path, &dest)?;
        }
    }
    Ok(())
}

/// 复制旧 certs/ 目录到新版本，但 `dev-ca.crt` 以新包（`keep` 路径，已随
/// stage 解压出来）为准：旧文件存在且内容不同时不覆盖新包版本。
/// 其余证书文件照旧从旧目录保留（私有化部署的自备证书）。
fn copy_dir_keep_new_certs(from: &Path, to: &Path, keep: &Path) -> std::io::Result<()> {
    if !from.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)?.flatten() {
        let path = entry.path();
        let dest = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir_keep_new_certs(&path, &dest, keep)?;
            continue;
        }
        // 新包里没有这个文件 → 旧文件照搬；有且就是 keep 指向的 CA →
        // 内容一致则无所谓，不一致则保留新包版本（跳过复制）。
        if !dest.exists() {
            std::fs::copy(&path, &dest)?;
        } else if !paths_content_equal(&path, &dest) {
            // 旧目录与"新包里的同名文件"不同：若是 dev-ca.crt，新包优先；
            // 其它文件以旧目录为准（preserve 语义）。
            if path == *keep || dest == *keep {
                continue;
            }
            std::fs::copy(&path, &dest)?;
        }
    }
    // 旧目录没有、但新包里已有的 dev-ca.crt 已随 stage 就位，无需处理。
    Ok(())
}

fn paths_content_equal(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// 轮询等待进程退出（最多 `timeout`）。用于等 GUI 释放对绿色目录的占用。
fn wait_for_process_exit(image: &str, timeout: Duration) {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if !process_running(image) {
            return;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn process_running(image: &str) -> bool {
    #[cfg(windows)]
    {
        let filter = format!("IMAGENAME eq {image}");
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &filter, "/NH"])
            .output();
        match output {
            Ok(output) => String::from_utf8_lossy(&output.stdout)
                .to_ascii_lowercase()
                .contains(&image.to_ascii_lowercase()),
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        use std::process::Stdio;
        std::process::Command::new("pgrep")
            .arg("-f")
            .arg(image)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
}

/// 结束托盘进程（它在 service/ 下，会锁住 exe）。
fn kill_tray() {
    use std::process::Stdio;
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/IM", "taromesh-tray.exe", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("pkill")
            .args(["-f", "taromesh-tray"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// 结束旧 GUI 进程，让目录交换不被运行中的可执行文件锁住。
fn terminate_gui(root: &Path) {
    use std::process::Stdio;
    #[cfg(windows)]
    {
        let _ = root;
        let _ = std::process::Command::new("taskkill")
            .args(["/IM", "client-gui.exe", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        // 只结束同名 GUI；更新器自身是 taromesh-updater。
        let _ = root;
        let _ = std::process::Command::new("pkill")
            .args(["-x", "client-gui"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// 重启 GUI（绿色目录根下的 client-gui）；Windows 同时恢复刚被 updater
/// 结束的管理员托盘，保证升级后托盘常驻（后续自动更新仍可走管理员通道）。
fn relaunch_gui(root: &Path, config: Option<&Path>) {
    let gui = if cfg!(windows) {
        root.join("client-gui.exe")
    } else {
        root.join("client-gui")
    };
    if gui.exists() {
        let _ = std::process::Command::new(&gui).spawn();
    }
    #[cfg(windows)]
    {
        let service_dir = root.join("service");
        let tray = service_dir.join("taromesh-tray.exe");
        if tray.is_file() {
            let mut command = std::process::Command::new(&tray);
            command.arg("--dir").arg(&service_dir);
            if let Some(path) = config {
                command.arg("--config").arg(path);
            }
            let _ = command.spawn();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = config;
    }
}

/// macOS 更新包是完整 `.app` 时安装的记录：目标 /Applications/TaroMesh.app 与旧包备份。
#[cfg(target_os = "macos")]
struct MacAppInstall {
    target: PathBuf,
    backup: PathBuf,
    had_old: bool,
}

#[cfg(target_os = "macos")]
fn install_macos_app_bundle(
    stage: &Path,
    requested: Option<&Path>,
) -> Result<MacAppInstall, String> {
    let staged = stage.join("TaroMesh.app");
    let target = requested
        .map(Path::to_path_buf)
        .or_else(|| {
            let system = PathBuf::from("/Applications/TaroMesh.app");
            if system.is_dir() {
                return Some(system);
            }
            std::env::var_os("HOME").map(|home| {
                PathBuf::from(home)
                    .join("Applications")
                    .join("TaroMesh.app")
            })
        })
        .unwrap_or_else(|| PathBuf::from("/Applications/TaroMesh.app"));
    let parent = target
        .parent()
        .ok_or_else(|| tr("App bundle has no parent directory").to_owned())?;
    std::fs::create_dir_all(parent).map_err(|error| {
        tf(
            "Failed to create Applications directory: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    let file_name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "TaroMesh.app".to_owned());
    let backup = parent.join(format!("{file_name}.update-backup-{}", unix_now()));
    let had_old = target.exists();
    if had_old {
        std::fs::rename(&target, &backup).map_err(|error| {
            tf(
                "Failed to back up the installed app bundle (is it running?): {error}",
                &[("error", &error.to_string())],
            )
        })?;
    }
    if let Err(error) = std::fs::rename(&staged, &target) {
        if had_old {
            let _ = std::fs::rename(&backup, &target);
        }
        return Err(tf(
            "Failed to install the new app bundle: {error}",
            &[("error", &error.to_string())],
        ));
    }
    Ok(MacAppInstall {
        target,
        backup,
        had_old,
    })
}

#[cfg(target_os = "macos")]
fn rollback_macos_app(install: &MacAppInstall) {
    let _ = std::fs::remove_dir_all(&install.target);
    if install.had_old {
        let _ = std::fs::rename(&install.backup, &install.target);
    }
}

#[cfg(target_os = "macos")]
fn extract_macos_runtime_resources(target: &Path, stage: &Path) -> Result<(), String> {
    let resources = target.join("Contents/Resources/taromesh");
    if !resources.is_dir() {
        return Err(tf(
            "New app bundle is missing runtime resources: {path}",
            &[("path", &resources.display().to_string())],
        ));
    }
    let launcher = stage.join("client-gui");
    if launcher.is_file() {
        let _ = std::fs::remove_file(&launcher);
    }
    copy_dir_overwrite(&resources, stage).map_err(|error| {
        tf(
            "Failed to refresh macOS runtime resources: {error}",
            &[("error", &error.to_string())],
        )
    })
}

#[cfg(target_os = "macos")]
fn copy_dir_overwrite(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        let dest = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir_overwrite(&path, &dest)?;
        } else {
            let _ = std::fs::remove_file(&dest);
            std::fs::copy(&path, &dest)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn relaunch_macos_app(app: &Path) {
    let _ = std::process::Command::new("/usr/bin/open")
        .args(["-na"])
        .arg(app)
        .status();
}

/// 删除更早的回滚/失败目录，保留当前备份。
fn cleanup_old_backups(parent: &Path, name: &str, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let keep_path = keep.to_path_buf();
    for entry in entries.flatten() {
        let path = entry.path();
        if path == keep_path {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if (file_name.starts_with(&format!("{name}.update-backup-"))
            || file_name.starts_with(&format!("{name}.update-failed-"))
            || file_name.starts_with(&format!("{name}.update-rolledback-")))
            && path.is_dir()
        {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_base(name: &str) -> PathBuf {
        let base =
            std::env::temp_dir().join(format!("taromesh-updater-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn install_layout_drops_stage_template_config() {
        let base = temp_base("install");
        let root = base.join("opt");
        let stage = base.join("stage");
        let system = base.join("etc").join("config.ini");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::create_dir_all(system.parent().unwrap()).unwrap();
        std::fs::write(&system, "user").unwrap();
        std::fs::write(stage.join("config.ini"), "template").unwrap();
        remove_shadowing_template_config(&root, &stage, Some(&system));
        assert!(!stage.join("config.ini").exists());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn green_layout_keeps_stage_config() {
        let base = temp_base("green");
        let root = base.join("green");
        let stage = base.join("stage");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::write(stage.join("config.ini"), "user").unwrap();
        let user_cfg = root.join("config.ini");
        remove_shadowing_template_config(&root, &stage, Some(&user_cfg));
        assert_eq!(
            std::fs::read_to_string(stage.join("config.ini")).unwrap(),
            "user"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[cfg(windows)]
    #[test]
    fn installed_update_preserves_uninstaller() {
        let base = temp_base("installed-uninstaller");
        let root = base.join("TaroMesh");
        let stage = base.join("stage");
        let system = base.join("ProgramData").join("config.ini");
        std::fs::create_dir_all(root.join("service")).unwrap();
        std::fs::create_dir_all(stage.join("service")).unwrap();
        std::fs::create_dir_all(system.parent().unwrap()).unwrap();
        std::fs::write(&root.join("uninstall.exe"), "nsis-uninstaller").unwrap();
        std::fs::write(&system, "user").unwrap();
        prepare_installed_update(&root, &stage, Some(&system)).unwrap();
        assert_eq!(
            std::fs::read_to_string(stage.join("uninstall.exe")).unwrap(),
            "nsis-uninstaller"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn installed_linux_update_keeps_layout_and_uninstaller() {
        let base = temp_base("installed-linux");
        let root = base.join("opt").join("taromesh");
        let stage = base.join("stage");
        let system = base.join("etc").join("config.ini");
        std::fs::create_dir_all(root.join("service")).unwrap();
        for name in ["client", "service-installer", "taromesh-tray"] {
            std::fs::create_dir_all(stage.join("service")).unwrap();
            std::fs::write(stage.join("service").join(name), format!("new-{name}")).unwrap();
        }
        std::fs::create_dir_all(system.parent().unwrap()).unwrap();
        std::fs::write(&system, "user").unwrap();
        std::fs::write(root.join("uninstall.sh"), "#!/bin/sh\n").unwrap();
        std::fs::write(root.join("install.ini"), "[Install]\n").unwrap();
        std::fs::write(stage.join("taromesh-updater"), "updater").unwrap();
        std::fs::write(stage.join("client-gui"), "gui").unwrap();
        prepare_installed_update(&root, &stage, Some(&system)).unwrap();
        assert!(stage.join("service").join("client").is_symlink());
        assert!(stage.join("taromesh-updater").is_symlink());
        assert_eq!(
            std::fs::read_to_string(stage.join("bin").join("client")).unwrap(),
            "new-client"
        );
        assert_eq!(
            std::fs::read_to_string(stage.join("uninstall.sh")).unwrap(),
            "#!/bin/sh\n"
        );
        assert!(stage.join("install.ini").is_file());
        let _ = std::fs::remove_dir_all(base);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_app_bundle_is_replaced_rolled_back_and_resources_extracted() {
        let base = temp_base("macos-app");
        let root = base.join("runtime");
        let stage = base.join("stage");
        let target = base.join("Applications/TaroMesh.app");
        std::fs::create_dir_all(stage.join("TaroMesh.app/Contents/Resources/taromesh/service"))
            .unwrap();
        std::fs::create_dir_all(target.join("Contents")).unwrap();
        std::fs::write(target.join("Contents/version"), "old").unwrap();
        std::fs::write(stage.join("TaroMesh.app/Contents/version"), "new").unwrap();
        std::fs::write(
            stage.join("TaroMesh.app/Contents/Resources/taromesh/taromesh-updater"),
            "new-updater",
        )
        .unwrap();
        let install = install_macos_app_bundle(&stage, Some(&target)).unwrap();
        assert_eq!(
            std::fs::read_to_string(target.join("Contents/version")).unwrap(),
            "new"
        );
        assert!(install.backup.is_dir());
        rollback_macos_app(&install);
        assert_eq!(
            std::fs::read_to_string(target.join("Contents/version")).unwrap(),
            "old"
        );
        // 第二次安装并提取运行资源（同时清掉旧过渡启动器）。
        std::fs::create_dir_all(stage.join("TaroMesh.app/Contents/Resources/taromesh/service"))
            .unwrap();
        std::fs::write(
            stage.join("TaroMesh.app/Contents/Resources/taromesh/taromesh-updater"),
            "new-updater",
        )
        .unwrap();
        std::fs::write(stage.join("client-gui"), "#!/bin/sh").unwrap();
        let install = install_macos_app_bundle(&stage, Some(&target)).unwrap();
        extract_macos_runtime_resources(&install.target, &stage).unwrap();
        assert_eq!(
            std::fs::read_to_string(stage.join("taromesh-updater")).unwrap(),
            "new-updater"
        );
        assert!(!stage.join("client-gui").exists());
        let _ = root;
        let _ = std::fs::remove_dir_all(base);
    }
}
