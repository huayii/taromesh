//! 管理命令在本机的执行器（Web-Server 经 Signal 的 `PeerCommand` 下发）。

use std::sync::Arc;
use std::time::Duration;

use client::bandwidth::{BandwidthSupervisor, BandwidthTracker, MIN_INTERVAL};
use client::storage::Database;
use common::i18n::{tf, tr};

/// 管理命令执行器依赖。
pub struct CommandDeps<'a> {
    pub database: &'a Database,
    pub bandwidth: Option<&'a Arc<BandwidthSupervisor>>,
}

/// 执行一条管理命令，返回（是否成功, 可展示的结果文本）。
pub async fn execute(deps: CommandDeps<'_>, command: &str, args: &[String]) -> (bool, String) {
    match command {
        "bandwidth_set" => execute_bandwidth_set(deps.bandwidth, args).await,
        "bandwidth_status" => execute_bandwidth_status(deps.bandwidth).await,
        other => execute_database_command(deps.database, other, args).await,
    }
}

/// 黑名单类命令（纯数据库操作）。
async fn execute_database_command(
    database: &Database,
    command: &str,
    args: &[String],
) -> (bool, String) {
    match command {
        "blacklist_add" => match require_target(args) {
            Ok(target) => match database.add_to_blacklist(target, "manual").await {
                Ok(()) => (
                    true,
                    tf(
                        "Added {target} to the local blacklist",
                        &[("target", target)],
                    ),
                ),
                Err(error) => (
                    false,
                    tf(
                        "Failed to write the local blacklist: {error}",
                        &[("error", &error.to_string())],
                    ),
                ),
            },
            Err(message) => (false, message),
        },
        "blacklist_remove" => match require_target(args) {
            Ok(target) => match database.remove_from_blacklist(target).await {
                Ok(true) => (
                    true,
                    tf(
                        "Removed {target} from the local blacklist",
                        &[("target", target)],
                    ),
                ),
                // 本来就不在名单里同样算成功：调用方要的是"最终不在黑名单"。
                Ok(false) => (
                    true,
                    tf(
                        "{target} is not in the local blacklist",
                        &[("target", target)],
                    ),
                ),
                Err(error) => (
                    false,
                    tf(
                        "Failed to delete from the local blacklist: {error}",
                        &[("error", &error.to_string())],
                    ),
                ),
            },
            Err(message) => (false, message),
        },
        "blacklist_list" => match database.list_blacklist().await {
            Ok(entries) if entries.is_empty() => {
                (true, tr("The local blacklist is empty").to_owned())
            }
            Ok(entries) => {
                let text = entries
                    .iter()
                    .map(|entry| {
                        tf(
                            "{peer} (reason: {reason})",
                            &[("peer", &entry.peer_id), ("reason", &entry.reason)],
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (true, text)
            }
            Err(error) => (
                false,
                tf(
                    "Failed to read the local blacklist: {error}",
                    &[("error", &error.to_string())],
                ),
            ),
        },
        "whitelist_add" => match require_target(args) {
            Ok(target) => match database.add_to_whitelist(target, "manual").await {
                Ok(()) => (
                    true,
                    tf(
                        "Added {target} to the local whitelist",
                        &[("target", target)],
                    ),
                ),
                Err(error) => (
                    false,
                    tf(
                        "Failed to write the local whitelist: {error}",
                        &[("error", &error.to_string())],
                    ),
                ),
            },
            Err(message) => (false, message),
        },
        "whitelist_remove" => match require_target(args) {
            Ok(target) => match database.remove_from_whitelist(target).await {
                Ok(true) => (
                    true,
                    tf(
                        "Removed {target} from the local whitelist",
                        &[("target", target)],
                    ),
                ),
                Ok(false) => (
                    true,
                    tf(
                        "{target} is not in the local whitelist",
                        &[("target", target)],
                    ),
                ),
                Err(error) => (
                    false,
                    tf(
                        "Failed to delete from the local whitelist: {error}",
                        &[("error", &error.to_string())],
                    ),
                ),
            },
            Err(message) => (false, message),
        },
        "whitelist_list" => match database.list_whitelist().await {
            Ok(entries) if entries.is_empty() => {
                (true, tr("The local whitelist is empty").to_owned())
            }
            Ok(entries) => {
                let text = entries
                    .iter()
                    .map(|entry| {
                        tf(
                            "{peer} (reason: {reason})",
                            &[("peer", &entry.peer_id), ("reason", &entry.reason)],
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (true, text)
            }
            Err(error) => (
                false,
                tf(
                    "Failed to read the local whitelist: {error}",
                    &[("error", &error.to_string())],
                ),
            ),
        },
        "access_control_set" => {
            let Some(mode) = args
                .first()
                .map(String::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                return (
                    false,
                    tr("Missing argument: <blacklist|whitelist|off>").to_owned(),
                );
            };
            let (blacklist, whitelist) =
                match mode {
                    "blacklist" | "black" => (true, false),
                    "whitelist" | "white" => (false, true),
                    "off" | "disabled" | "none" => (false, false),
                    other => return (
                        false,
                        tf(
                            "Unknown mode {other}; only blacklist / whitelist / off are supported",
                            &[("other", other)],
                        ),
                    ),
                };
            match database.set_access_control(blacklist, whitelist).await {
                Ok(()) => (
                    true,
                    tf("Access policy switched to {mode}", &[("mode", mode)]),
                ),
                Err(error) => (
                    false,
                    tf(
                        "Failed to switch the access policy: {error}",
                        &[("error", &error.to_string())],
                    ),
                ),
            }
        }
        "access_control_status" => match database.access_control().await {
            Ok(control) if control.whitelist_enabled => (
                true,
                tr("Current access policy: whitelist (only listed peers may mesh/publish)")
                    .to_owned(),
            ),
            Ok(control) if control.blacklist_enabled => (
                true,
                tr("Current access policy: blacklist (listed peers are rejected)").to_owned(),
            ),
            Ok(_) => (
                true,
                tr("Current access policy: off (all peers are allowed)").to_owned(),
            ),
            Err(error) => (
                false,
                tf(
                    "Failed to read the access policy: {error}",
                    &[("error", &error.to_string())],
                ),
            ),
        },
        other => (false, tf("Unknown command: {other}", &[("other", other)])),
    }
}

/// `bandwidth_set <on|off|秒>`：切换开关或调整反馈间隔。
async fn execute_bandwidth_set(
    supervisor: Option<&Arc<BandwidthSupervisor>>,
    args: &[String],
) -> (bool, String) {
    let Some(supervisor) = supervisor else {
        return (
            false,
            tr("No bandwidth supervisor is attached on this node").to_owned(),
        );
    };
    let Some(arg) = args
        .first()
        .map(String::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty())
    else {
        return (
            false,
            tr("Missing argument: <on|off|seconds> (e.g. bandwidth_set on / bandwidth_set off / bandwidth_set 10)")
                .to_owned(),
        );
    };
    // 先按"纯数字"解析：解析失败才按开关关键字处理，反过来会让 `on` 被
    if let Ok(seconds) = arg.parse::<u64>() {
        if seconds == 0 {
            return (
                false,
                tr("The interval must be a positive whole number of seconds").to_owned(),
            );
        }
        let interval = Duration::from_secs(seconds);
        if interval < MIN_INTERVAL {
            return (
                false,
                tf(
                    "The interval must be at least {ms} ms",
                    &[("ms", &MIN_INTERVAL.as_millis().to_string())],
                ),
            );
        }
        supervisor.tracker().set_interval(interval);
        return (
            true,
            tf(
                "Bandwidth feedback interval set to {seconds} s (currently {state})",
                &[
                    ("seconds", &seconds.to_string()),
                    ("state", state_text(supervisor)),
                ],
            ),
        );
    }
    match arg.to_ascii_lowercase().as_str() {
        "on" | "1" | "enable" => {
            supervisor.set_enabled(true).await;
            (
                true,
                tf(
                    "Bandwidth statistics enabled (interval {seconds} s)",
                    &[(
                        "seconds",
                        &supervisor.tracker().interval().as_secs().to_string(),
                    )],
                ),
            )
        }
        "off" | "0" | "disable" => {
            supervisor.set_enabled(false).await;
            (
                true,
                tr("Bandwidth statistics disabled (totals are kept and resume when re-enabled)")
                    .to_owned(),
            )
        }
        other => (
            false,
            tf(
                "Unrecognized argument {other}: expected on / off / seconds",
                &[("other", other)],
            ),
        ),
    }
}

/// `bandwidth_status`：开关 + 间隔 + 各服务实时速率。
async fn execute_bandwidth_status(supervisor: Option<&Arc<BandwidthSupervisor>>) -> (bool, String) {
    let Some(supervisor) = supervisor else {
        return (
            false,
            tr("No bandwidth supervisor is attached on this node").to_owned(),
        );
    };
    let tracker: &BandwidthTracker = supervisor.tracker();
    let mut lines = vec![tf(
        "Bandwidth statistics: {state}, interval {seconds} s",
        &[
            ("state", state_text(supervisor)),
            ("seconds", &tracker.interval().as_secs().to_string()),
        ],
    )];
    if !tracker.is_enabled() {
        lines.push(tr("(statistics are off; any entries below are cumulative totals)").to_owned());
        return (true, lines.join("\n"));
    }
    // `drain_samples` 是结算式的：拿它看"当前值"会把增量吃掉。所以这里
    let tracked = tracker.tracked();
    if tracked.is_empty() {
        lines.push("当前没有任何服务产生流量".to_owned());
        return (true, lines.join("\n"));
    }
    lines.push(format!("正在统计 {} 条服务：", tracked.len()));
    for (kind, service_id) in tracked {
        lines.push(format!(
            "  {}",
            client::bandwidth::describe(kind, &service_id)
        ));
    }
    lines.push("（实时速率请看周期性反馈日志）".to_owned());
    (true, lines.join("\n"))
}

fn state_text(supervisor: &Arc<BandwidthSupervisor>) -> &'static str {
    if supervisor.tracker().is_enabled() {
        tr("enabled")
    } else {
        tr("disabled")
    }
}

/// 取非空的目标 `peer_id` 参数；缺失时给出可展示的用法提示。
fn require_target(args: &[String]) -> Result<&str, String> {
    args.first()
        .map(String::as_str)
        .filter(|target| !target.trim().is_empty())
        .ok_or_else(|| "缺少参数：<peer_id>".to_owned())
}

#[cfg(test)]
mod tests {
    use super::{execute, CommandDeps};
    use client::bandwidth::{BandwidthSupervisor, BandwidthTracker, ServiceKind};
    use client::storage::Database;
    use std::sync::Arc;

    fn deps<'a>(
        database: &'a Database,
        bandwidth: Option<&'a Arc<BandwidthSupervisor>>,
    ) -> CommandDeps<'a> {
        CommandDeps {
            database,
            bandwidth,
        }
    }

    /// 命令执行器完整往返：加→列→移→列空，且未知命令/缺参数一律 fail-closed。
    #[tokio::test]
    async fn command_roundtrip_and_fail_closed() {
        let database = Database::init(":memory:").await.expect("打开内存库失败");

        let (ok, _) = execute(deps(&database, None), "blacklist_list", &[]).await;
        assert!(ok, "空列表也是成功");

        let (ok, text) = execute(deps(&database, None), "blacklist_add", &["edge-x".into()]).await;
        assert!(ok, "拉黑应成功: {text}");
        let (ok, text) = execute(deps(&database, None), "blacklist_list", &[]).await;
        assert!(
            ok && text.contains("edge-x"),
            "列表应包含刚拉黑的节点: {text}"
        );

        let (ok, text) = execute(
            deps(&database, None),
            "blacklist_remove",
            &["edge-x".into()],
        )
        .await;
        assert!(ok, "解拉黑应成功: {text}");
        let (ok, text) = execute(deps(&database, None), "blacklist_list", &[]).await;
        assert!(ok && !text.contains("edge-x"), "移出后不应再出现: {text}");

        // 重复解拉黑不报错：语义是"最终不在名单里"。
        let (ok, _) = execute(
            deps(&database, None),
            "blacklist_remove",
            &["edge-x".into()],
        )
        .await;
        assert!(ok, "重复移出也应成功");

        let (ok, text) = execute(deps(&database, None), "rm -rf /", &[]).await;
        assert!(
            !ok && text.contains("未知命令") || text.contains("Unknown command"),
            "未知命令必须拒绝: {text}"
        );
        let (ok, _) = execute(deps(&database, None), "blacklist_add", &[]).await;
        assert!(!ok, "缺参数必须拒绝");

        // 白名单增删与准入策略切换。
        let (ok, text) = execute(deps(&database, None), "whitelist_add", &["edge-ok".into()]).await;
        assert!(ok, "加白名单应成功: {text}");
        let (ok, text) = execute(deps(&database, None), "whitelist_list", &[]).await;
        assert!(ok && text.contains("edge-ok"), "白名单应包含节点: {text}");

        let (ok, text) = execute(
            deps(&database, None),
            "access_control_set",
            &["whitelist".into()],
        )
        .await;
        assert!(ok, "切换白名单应成功: {text}");
        let control = database.access_control().await.expect("读策略");
        assert!(control.whitelist_enabled && !control.blacklist_enabled);
        let (ok, text) = execute(deps(&database, None), "access_control_status", &[]).await;
        assert!(
            ok && text.contains("白名单") || text.contains("whitelist"),
            "状态应为白名单: {text}"
        );

        let (ok, text) =
            execute(deps(&database, None), "access_control_set", &["off".into()]).await;
        assert!(ok, "关闭策略应成功: {text}");
        let control = database.access_control().await.expect("读策略");
        assert!(!control.blacklist_enabled && !control.whitelist_enabled);

        let (ok, text) = execute(
            deps(&database, None),
            "access_control_set",
            &["nonsense".into()],
        )
        .await;
        assert!(
            !ok && text.contains("未知模式") || text.contains("Unknown mode"),
            "非法模式必须拒绝: {text}"
        );

        let (ok, text) = execute(
            deps(&database, None),
            "whitelist_remove",
            &["edge-ok".into()],
        )
        .await;
        assert!(ok, "移出白名单应成功: {text}");
        let (ok, text) = execute(deps(&database, None), "whitelist_list", &[]).await;
        assert!(ok && !text.contains("edge-ok"), "移出后不应再出现: {text}");
    }

    // ---------- 带宽命令 ----------

    fn supervisor() -> Arc<BandwidthSupervisor> {
        Arc::new(BandwidthSupervisor::new(BandwidthTracker::new(), |_| {}))
    }

    #[tokio::test]
    async fn bandwidth_set_toggles_at_runtime() {
        let database = Database::init(":memory:").await.expect("内存库");
        let supervisor = supervisor();
        assert!(!supervisor.tracker().is_enabled(), "必须默认关闭");

        let (ok, text) = execute(
            deps(&database, Some(&supervisor)),
            "bandwidth_set",
            &["on".into()],
        )
        .await;
        assert!(ok, "开启应成功: {text}");
        assert!(supervisor.tracker().is_enabled(), "运行时开启必须生效");

        let (ok, text) = execute(
            deps(&database, Some(&supervisor)),
            "bandwidth_set",
            &["off".into()],
        )
        .await;
        assert!(ok, "关闭应成功: {text}");
        assert!(!supervisor.tracker().is_enabled(), "运行时关闭必须生效");
        assert!(
            text.contains("累计值保留") || text.contains("totals are kept"),
            "文案应说明累计值保留: {text}"
        );
    }

    #[tokio::test]
    async fn bandwidth_set_configures_interval() {
        let database = Database::init(":memory:").await.expect("内存库");
        let supervisor = supervisor();

        let (ok, text) = execute(
            deps(&database, Some(&supervisor)),
            "bandwidth_set",
            &["10".into()],
        )
        .await;
        assert!(ok, "设间隔应成功: {text}");
        assert_eq!(
            supervisor.tracker().interval(),
            std::time::Duration::from_secs(10)
        );

        // 间隔可在关闭状态下单独调整（下次开启就按新间隔走）。
        assert!(!supervisor.tracker().is_enabled());
        let (ok, _) = execute(
            deps(&database, Some(&supervisor)),
            "bandwidth_set",
            &["3".into()],
        )
        .await;
        assert!(ok);
        assert_eq!(
            supervisor.tracker().interval(),
            std::time::Duration::from_secs(3)
        );
    }

    #[tokio::test]
    async fn bandwidth_set_rejects_bad_input() {
        let database = Database::init(":memory:").await.expect("内存库");
        let supervisor = supervisor();
        for bad in [
            vec![],
            vec!["".into()],
            vec!["0".into()],
            vec!["maybe".into()],
            vec!["-5".into()],
        ] {
            let (ok, text) =
                execute(deps(&database, Some(&supervisor)), "bandwidth_set", &bad).await;
            assert!(!ok, "{bad:?} 应被拒绝: {text}");
        }
        // 被拒绝的输入不得改变任何状态。
        assert!(!supervisor.tracker().is_enabled());
        assert_eq!(
            supervisor.tracker().interval(),
            client::bandwidth::DEFAULT_INTERVAL,
            "非法输入不应改动间隔"
        );
    }

    #[tokio::test]
    async fn bandwidth_status_reports_state_and_services() {
        let database = Database::init(":memory:").await.expect("内存库");
        let supervisor = supervisor();

        let (ok, text) = execute(deps(&database, Some(&supervisor)), "bandwidth_status", &[]).await;
        assert!(
            ok && text.contains("已关闭") || text.contains("disabled"),
            "默认应显示关闭: {text}"
        );

        supervisor.set_enabled(true).await;
        supervisor
            .tracker()
            .record_upload(ServiceKind::Access, "svc-1", 900);
        let (ok, text) = execute(deps(&database, Some(&supervisor)), "bandwidth_status", &[]).await;
        assert!(
            ok && text.contains("已开启") || text.contains("enabled"),
            "应显示开启: {text}"
        );
        assert!(text.contains("access:svc-1"), "应列出在统计的服务: {text}");

        // status 不得吃掉下一次反馈的增量（drain 是结算式的）。
        supervisor
            .tracker()
            .set_interval(std::time::Duration::from_secs(1));
        let samples = supervisor.tracker().drain_samples();
        assert_eq!(samples[0].bytes_up, 900, "status 不应把累计吞掉");
    }

    #[tokio::test]
    async fn bandwidth_commands_report_missing_supervisor() {
        let database = Database::init(":memory:").await.expect("内存库");
        for command in ["bandwidth_set", "bandwidth_status"] {
            let (ok, text) = execute(deps(&database, None), command, &["on".into()]).await;
            assert!(!ok, "{command} 在没有监管器时必须失败");
            assert!(
                text.contains("未挂载") || text.contains("No bandwidth supervisor"),
                "应说明原因: {text}"
            );
        }
    }
}
