//! 独立 Web 管理界面进程（Linux 服务器 / 无桌面环境）。

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use ipc::{HandlerFuture, IpcClient, IpcHandler, IpcRequest, IpcResult};
use tokio::sync::broadcast;
use tracing::info;

/// IPC → HTTP 代理：把 Web 的每条 `/api/call` 转发给 clientd。
struct IpcProxy {
    client: IpcClient,
}

impl IpcHandler for IpcProxy {
    fn handle(&self, request: IpcRequest) -> HandlerFuture {
        let client = self.client.clone();
        Box::pin(async move {
            let result: IpcResult = client.call(request.command).await;
            result
        })
    }
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // `--listen` 是 client-web 专属参数（systemd 可覆盖 [Web] listen）；
    let listen_override = extract_listen(&mut args)?;
    let cli = client::cli::parse_cli(args)?;

    let home = client::cli::resolve_home(cli.home.as_deref());
    let config_path = appconfig::discover(cli.config.as_deref(), Path::new(&home));
    let config = match config_path.as_ref() {
        Some(path) => appconfig::Config::load(path)
            .with_context(|| format!("读取配置文件失败: {}", path.display()))?,
        None => {
            // 此时 tracing 尚未初始化，直接用 stderr 保证这条提示可见。
            eprintln!(
                "未找到 config.ini（搜索目录 {home}）：管理界面照常启动，\
                 但无法读写配置、登录凭据也不落盘"
            );
            appconfig::Config::default()
        }
    };
    init_tracing(&config);

    let listen_addr = resolve_listen(listen_override, &config)?;
    let instance = config_path
        .as_ref()
        .map(|path| appconfig::instance_id(path))
        .unwrap_or_default();
    let endpoints = ipc::transport::endpoints_for(&instance, config.service.ipc_port);
    info!(
        listen = %listen_addr,
        config = ?config_path.as_ref().map(|path| path.display().to_string()),
        instance = %instance,
        endpoints = ?endpoints.iter().map(|endpoint| endpoint.describe()).collect::<Vec<_>>(),
        "client-web 启动"
    );

    // IPC 客户端：自动重连，连接状态直接喂给 /api/connected。
    let client = IpcClient::with_endpoints(endpoints);
    let (event_tx, _event_rx) = broadcast::channel::<ipc::IpcEvent>(64);
    let event_sink = event_tx.clone();
    let connected_client = client.clone();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("创建 Tokio 运行时失败")?;
    runtime.block_on(async move {
        // spawn 必须在 Tokio 运行时上下文里调用（tokio::spawn）。
        client.spawn(move |event| {
            // 浏览器处理慢时广播会 Lagged，这里只尽力投递，不阻塞 IPC 会话。
            let _ = event_sink.send(event);
        });
        let handler: Arc<dyn IpcHandler> = Arc::new(IpcProxy { client });
        client::web::start(
            listen_addr,
            handler,
            event_tx,
            config_path,
            Some(Arc::new(move || connected_client.is_connected_now())),
        )
        .await;
    });
    Ok(())
}

/// 从参数里摘出 `--listen <addr>` / `--listen=<addr>`。
fn extract_listen(args: &mut Vec<String>) -> Result<Option<String>> {
    let mut listen = None;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].clone();
        let value = if arg == "--listen" {
            if index + 1 >= args.len() {
                anyhow::bail!("--listen 缺少监听地址（例如 0.0.0.0:7081）");
            }
            let value = args[index + 1].clone();
            args.drain(index..=index + 1);
            value
        } else if let Some(value) = arg.strip_prefix("--listen=") {
            let value = value.to_owned();
            args.remove(index);
            value
        } else {
            index += 1;
            continue;
        };
        listen = Some(value);
    }
    Ok(listen)
}

/// 监听地址优先级：`--listen` > `TAROMESH_WEB_LISTEN` > `[Web] listen` > 7081。
fn resolve_listen(
    override_value: Option<String>,
    config: &appconfig::Config,
) -> Result<std::net::SocketAddr> {
    let parse = |value: &str, source: &str| {
        value
            .trim()
            .parse::<std::net::SocketAddr>()
            .with_context(|| format!("{source} 不是合法的监听地址（应为 IP:端口）: {value}"))
    };
    if let Some(value) = override_value {
        return parse(&value, "--listen");
    }
    if let Ok(value) = std::env::var("TAROMESH_WEB_LISTEN") {
        if !value.trim().is_empty() {
            return parse(&value, "TAROMESH_WEB_LISTEN");
        }
    }
    let configured = config.web.listen.trim();
    if !configured.is_empty() {
        return parse(configured, "[Web] listen");
    }
    Ok(std::net::SocketAddr::from(([0, 0, 0, 0], 7081)))
}

/// 日志过滤：`TAROMESH_LOG` > `[Service] loglevel` > `[Gui] loglevel` > info。
fn init_tracing(config: &appconfig::Config) {
    let filter = std::env::var("TAROMESH_LOG")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            let value = config.service.loglevel.trim();
            (!value.is_empty()).then(|| value.to_owned())
        })
        .or_else(|| {
            let value = config.gui.loglevel.trim();
            (!value.is_empty()).then(|| value.to_owned())
        })
        .unwrap_or_else(|| "info".to_owned());
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
        .try_init();
}
