// TaroMesh 客户端入口：Windows 服务分发与 Tokio 运行时引导。

use anyhow::{Context, Result};
use common::i18n::tr;

fn main() -> Result<()> {
    // Hidden entry point used by the Windows Session 0 helper. It must be
    if let Some(config) = client::rdp::worker::WorkerConfig::from_args() {
        return tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .context(tr("Failed to create the remote desktop worker runtime"))?
            .block_on(client::rdp::worker::run(config));
    }
    #[cfg(windows)]
    {
        // 服务模式没有控制台：任何 panic 先落 `service-daemon.log` 再走默认钩子。
        client::service_mode::install_panic_hook();
        if client::service_mode::try_run_as_service() {
            // 服务上下文里 dispatcher 已返回。若本次退出是 GUI 的"重启"
            if client::daemon::restart_requested() {
                return Err(anyhow::anyhow!(
                    "{}", tr("Restart requested by the GUI (non-zero exit code triggers service recovery)")
                ));
            }
            return Ok(());
        }
    }
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context(tr("Failed to create the Tokio runtime"))?
        .block_on(client::daemon::run_daemon(
            env!("CARGO_BIN_NAME") == "clientd",
            &std::env::args().skip(1).collect::<Vec<String>>(),
        ));
    // 重启请求：**跳过析构**直接退出。普通返回会 drop Tokio 运行时与
    if client::daemon::restart_requested() {
        #[cfg(windows)]
        client::service_mode::service_log(
            "按请求重启：硬退出（跳过析构，避免设备/运行时收尾卡死）",
        );
        std::process::exit(1);
    }
    // 普通路径的失败同样要留痕：被 SCM 拉起、dispatcher 却没连上的进程
    #[cfg(windows)]
    if let Err(error) = &result {
        client::service_mode::service_log(&format!("普通模式退出异常: {error:#}"));
    }
    result
}
