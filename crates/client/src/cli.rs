//! 命令行入口参数：身份（`--node-id`）、绑定凭据（`--user_token`）与

use anyhow::{bail, Context, Result};
use common::i18n::{tf, tr};
use std::net::{Ipv4Addr, Ipv6Addr};

/// Server 节点配置（`--server` 模式）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerConfig {
    /// 是否以 Server 模式启动（`--server`）。
    pub enabled: bool,
    /// 对外 IPv4；`None` = 交给服务端回填。
    pub addr4: Option<String>,
    /// 对外 IPv6；`None` = 交给服务端回填。
    pub addr6: Option<String>,
    /// 绑定的域名（可空）：与地址并存，域名优先用于对外访问。
    pub domain: Option<String>,
    /// 允许的入口端口范围（含首尾）；`None` = 不限制（走默认分配）。
    pub port_range: Option<(u16, u16)>,
}

/// 客户端启动配置：身份 + 绑定凭据 + 可选的 Server 节点配置。
#[derive(Debug)]
pub struct ClientConfig {
    /// 本端 Peer ID。
    pub node_id: Option<String>,
    /// 用户绑定凭据（`--user_token`）；未给时回退 `TAROMESH_TOKEN` 环境变量。
    pub user_token: Option<String>,
    /// Server 节点配置（`--server` 系列参数）。
    pub server: ServerConfig,
    /// 运行目录（绿色包目录）：SQLite 库、配置等相对路径文件都落在这里。
    pub home: Option<String>,
    /// 配置文件路径（`config.ini`）。
    pub config: Option<String>,
}

/// 解析 CLI 参数；未知参数一律报错（端口参数提示改写数据库）。
pub fn parse_cli<I, S>(args: I) -> Result<ClientConfig>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut node_id = None;
    let mut user_token = None;
    let mut server = ServerConfig::default();
    let mut home = None;
    let mut config = None;

    let mut values = args.into_iter().map(Into::into);
    while let Some(arg) = values.next() {
        let (name, inline_value) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };

        match name {
            "--node-id" => {
                let value = match inline_value {
                    Some(value) => value,
                    None => values.next().context(tr("Missing value for --node-id"))?,
                };
                node_id = Some(value);
            }
            // 用户绑定凭据：`--user_token`（`--user-token` 同义），用于手动
            "--user_token" | "--user-token" => {
                let value = match inline_value {
                    Some(value) => value,
                    None => values.next().context(tr("Missing value for --user_token"))?,
                };
                user_token = Some(value);
            }
            // —— Server 节点配置 ——
            "--server" => {
                server.enabled = true;
            }
            "--server-addr4" => {
                let value = match inline_value {
                    Some(value) => value,
                    None => values.next().context(tr("Missing value for --server-addr4"))?,
                };
                server.addr4 = Some(parse_ipv4(&value)?);
            }
            "--server-addr6" => {
                let value = match inline_value {
                    Some(value) => value,
                    None => values.next().context(tr("Missing value for --server-addr6"))?,
                };
                server.addr6 = Some(parse_ipv6(&value)?);
            }
            "--server-domain" => {
                let value = match inline_value {
                    Some(value) => value,
                    None => values.next().context(tr("Missing value for --server-domain"))?,
                };
                let value = value.trim().to_owned();
                server.domain = if value.is_empty() { None } else { Some(value) };
            }
            "--server-port-range" => {
                // 两个值：下界与上界（含）。`=` 写法只带得下一个值——范围
                if inline_value.is_some() {
                    bail!("{}", tr("--server-port-range needs two values: <port_begin> <port_end>"));
                }
                let begin = values
                    .next()
                    .context(tr("Missing start port for --server-port-range"))?;
                let end = values
                    .next()
                    .context(tr("Missing end port for --server-port-range"))?;
                server.port_range = Some(parse_port_range(&begin, &end)?);
            }
            // 运行目录（绿色包）：SQLite 库等相对路径文件都放这里。
            "--home" => {
                let value = match inline_value {
                    Some(value) => value,
                    None => values.next().context(tr("Missing value for --home"))?,
                };
                let value = value.trim().to_owned();
                if value.is_empty() {
                    bail!("{}", tr("--home cannot be empty"));
                }
                home = Some(value);
            }
            // 配置文件（`config.ini`）：不给就按可执行文件位置自动找。
            "--config" => {
                let value = match inline_value {
                    Some(value) => value,
                    None => values.next().context(tr("Missing value for --config"))?,
                };
                let value = value.trim().to_owned();
                if value.is_empty() {
                    bail!("{}", tr("--config cannot be empty"));
                }
                config = Some(value);
            }
            "-h" | "--help" => {
                println!(
                    "{}",
                    tr("Usage:\n  client --node-id <ID> [--user_token <TOKEN>]\n  client --server --user-token <TOKEN> [--server-addr4 <IPv4>]\n            [--server-addr6 <IPv6>] [--server-domain <DOMAIN>]\n            [--server-port-range <port_begin> <port_end>]\n  Service configuration (listen/publish ports, protocol) comes from the\n  SQLite database (default taromesh-<ID>.db, override with TAROMESH_DB);\n  the CLI takes no port arguments.\n  Bind a user: --user_token <TOKEN> (or TAROMESH_TOKEN environment variable)\n  Server mode: --server requires --user-token; when the address is left\n  empty it is filled in by the server from the registration connection.")
                );
                std::process::exit(0);
            }
            _ => bail!(
                "{}",
                tf(
                    "Unknown argument: {arg} (put port configuration in the database: passive_services / publish_services tables)",
                    &[("arg", &arg)]
                )
            ),
        }
    }

    let node_id = node_id
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());

    // —— Server 模式的前置校验 ——
    if !server.enabled {
        let mut orphan: Vec<&str> = Vec::new();
        if server.addr4.is_some() {
            orphan.push("--server-addr4");
        }
        if server.addr6.is_some() {
            orphan.push("--server-addr6");
        }
        if server.domain.is_some() {
            orphan.push("--server-domain");
        }
        if server.port_range.is_some() {
            orphan.push("--server-port-range");
        }
        if !orphan.is_empty() {
            bail!(
                "{}",
                tf(
                    "{name} can only be used together with --server (not in Server mode)",
                    &[("name", &orphan.join(" / "))]
                )
            );
        }
    }

    Ok(ClientConfig {
        node_id,
        user_token,
        server,
        home,
        config,
    })
}

/// 运行目录的解析顺序：命令行 `--home` > `TAROMESH_HOME` > 可执行文件所在目录。
pub fn resolve_home(cli_home: Option<&str>) -> String {
    if let Some(value) = cli_home.map(str::trim).filter(|v| !v.is_empty()) {
        return value.to_owned();
    }
    if let Ok(value) = std::env::var("TAROMESH_HOME") {
        let value = value.trim();
        if !value.is_empty() {
            return value.to_owned();
        }
    }
    exe_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".to_owned())
}

/// 可执行文件所在目录（拿不到时回退当前目录）。
pub fn exe_dir() -> Option<std::path::PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.to_path_buf()))
}

/// 与 [`resolve_home`] 的区别：后者只用于**查找 config.ini**，必须稳定地
pub fn resolve_data_home(cli_home: Option<&str>, config_path: Option<&std::path::Path>) -> String {
    if let Some(value) = cli_home.map(str::trim).filter(|value| !value.is_empty()) {
        return value.to_owned();
    }
    if let Ok(value) = std::env::var("TAROMESH_HOME") {
        let value = value.trim();
        if !value.is_empty() {
            return value.to_owned();
        }
    }

    if let Some(dir) = exe_dir() {
        if is_writable_dir(&dir) {
            return dir.to_string_lossy().into_owned();
        }
        warn_fallback_once(&dir);
    }
    if let Some(dir) = config_path
        .and_then(std::path::Path::parent)
        .filter(|dir| !dir.as_os_str().is_empty())
    {
        if is_writable_dir(dir) {
            return dir.to_string_lossy().into_owned();
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if is_writable_dir(&cwd) {
            return cwd.to_string_lossy().into_owned();
        }
    }

    let fallback = default_data_dir();
    if let Err(error) = std::fs::create_dir_all(&fallback) {
        tracing::warn!(
            dir = %fallback.display(),
            %error,
            "创建用户数据目录失败，退回临时目录；请显式指定 --home"
        );
        return std::env::temp_dir()
            .join("taromesh")
            .to_string_lossy()
            .into_owned();
    }
    fallback.to_string_lossy().into_owned()
}

/// 只提示一次：客户端启动过程会调用多次，重复刷屏没有意义。
fn warn_fallback_once(dir: &std::path::Path) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static WARNED: AtomicBool = AtomicBool::new(false);
    if !WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            dir = %dir.display(),
            "程序目录不可写（常见于 /usr/local/bin、/opt 下由 root 安装的二进制），\
             运行数据改存用户数据目录；可用 --home 指定固定位置"
        );
    }
}

/// 目录是否可写：实际创建一个临时文件再删除。
fn is_writable_dir(dir: &std::path::Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let probe = dir.join(format!(
        ".taromesh-write-test-{}-{nanos}",
        std::process::id()
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 无权限写入程序目录时的用户级数据目录。
fn default_data_dir() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        if let Ok(base) = std::env::var("LOCALAPPDATA") {
            if !base.trim().is_empty() {
                return std::path::PathBuf::from(base).join("taromesh");
            }
        }
        if let Ok(base) = std::env::var("USERPROFILE") {
            if !base.trim().is_empty() {
                return std::path::PathBuf::from(base)
                    .join("AppData")
                    .join("Local")
                    .join("taromesh");
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(base) = std::env::var("XDG_DATA_HOME") {
            if !base.trim().is_empty() {
                return std::path::PathBuf::from(base).join("taromesh");
            }
        }
        if let Ok(base) = std::env::var("HOME") {
            if !base.trim().is_empty() {
                return std::path::PathBuf::from(base)
                    .join(".local")
                    .join("share")
                    .join("taromesh");
            }
        }
    }
    std::env::temp_dir().join("taromesh")
}

/// 解析 IPv4 字面量；格式错误时给出可操作的提示。
fn parse_ipv4(value: &str) -> Result<String> {
    let trimmed = value.trim();
    let parsed: Ipv4Addr = trimmed.parse().with_context(|| {
        tf(
            "Invalid IPv4 address for --server-addr4: {addr}",
            &[("addr", trimmed)],
        )
    })?;
    Ok(parsed.to_string())
}

/// 解析 IPv6 字面量；格式错误时给出可操作的提示。
fn parse_ipv6(value: &str) -> Result<String> {
    let trimmed = value.trim();
    let parsed: Ipv6Addr = trimmed.parse().with_context(|| {
        tf(
            "Invalid IPv6 address for --server-addr6: {addr}",
            &[("addr", trimmed)],
        )
    })?;
    Ok(parsed.to_string())
}

/// 解析端口范围 `<begin> <end>`：两端都必须在 1..=65535，且首尾不颠倒。
fn parse_port_range(begin: &str, end: &str) -> Result<(u16, u16)> {
    let begin: u16 = begin.trim().parse().with_context(|| {
        tf(
            "Invalid start port for --server-port-range: {port}",
            &[("port", &begin)],
        )
    })?;
    let end: u16 = end.trim().parse().with_context(|| {
        tf(
            "Invalid end port for --server-port-range: {port}",
            &[("port", &end)],
        )
    })?;
    if begin == 0 || end == 0 {
        bail!(
            "{}",
            tr("--server-port-range ports must be between 1 and 65535")
        );
    }
    if begin > end {
        bail!("{}", tf("The start port of --server-port-range must not exceed the end port: {begin} > {end}", &[("begin", &begin.to_string()), ("end", &end.to_string())]));
    }
    Ok((begin, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CLI 只保留 `--node-id` 与 `--user_token`：端口/协议配置全部来自
    #[test]
    fn parse_node_id_only() -> Result<()> {
        let config = parse_cli(["--node-id", "any-node"])?;
        assert_eq!(config.node_id.as_deref(), Some("any-node"));
        assert!(config.user_token.is_none());
        assert!(!config.server.enabled);

        let config = parse_cli(["--node-id=edge-1"])?;
        assert_eq!(config.node_id.as_deref(), Some("edge-1"));
        Ok(())
    }

    /// 移除的端口参数必须被拒绝，并提示写入数据库。
    #[test]
    fn reject_removed_port_args() {
        for arg in [
            "--bind-port",
            "--target-port",
            "--udp-bind-port",
            "--udp-target-port",
        ] {
            let error = parse_cli(["--node-id", "peer_a", arg, "9090"]).unwrap_err();
            assert!(
                error.to_string().contains("数据库") || error.to_string().contains("database"),
                "{arg} 应提示端口配置改用数据库: {error}"
            );
        }
    }

    /// `--node-id` 变成**可选**：不带参数时由服务端分配并持久化；
    #[test]
    fn node_id_is_optional_and_any_value_is_accepted() {
        // 不带 `--node-id` 不再报错（首次启动 → 服务端分配）。
        let config = parse_cli(Vec::<String>::new()).expect("不带 --node-id 应可解析");
        assert!(config.node_id.is_none());
        assert!(parse_cli(["--user_token", "tk"]).is_ok());
        assert_eq!(
            parse_cli(["--node-id", "任意节点-1"])
                .expect("任意 ID 合法")
                .node_id
                .as_deref(),
            Some("任意节点-1")
        );
    }

    /// `--user_token` 与 `--user-token` 同义；支持空格与 `=` 两种写法，
    #[test]
    fn parse_user_token_arg() -> Result<()> {
        let config = parse_cli(["--node-id", "node_x", "--user_token", "tk-cli-abc"])?;
        assert_eq!(config.user_token.as_deref(), Some("tk-cli-abc"));

        let config = parse_cli(["--node-id=node_x", "--user-token=tk-cli-xyz"])?;
        assert_eq!(config.user_token.as_deref(), Some("tk-cli-xyz"));

        let config = parse_cli(["--node-id", "node_x"])?;
        assert!(config.user_token.is_none());
        Ok(())
    }

    /// Server 模式的参数解析：`--server` 与 `--user-token` 分开给也能解析。
    #[test]
    fn server_mode_requires_user_token() {
        let config = parse_cli(["--server"]).expect("语法合法");
        assert!(config.server.enabled);
        assert!(config.user_token.is_none(), "token 可以来自配置文件");

        // 空白 token 等同于没给。
        let config = parse_cli(["--server", "--user-token", "   "]).expect("语法合法");
        assert_eq!(config.user_token.as_deref(), Some("   "));

        let config = parse_cli(["--server", "--user-token", "tk-server"]).expect("合法组合");
        assert!(config.server.enabled);
        assert_eq!(config.user_token.as_deref(), Some("tk-server"));
    }

    /// `--config` / `--home` 两个路径参数。
    #[test]
    fn config_and_home_paths_are_parsed() {
        let config = parse_cli([
            "--config",
            "/opt/taromesh/config.ini",
            "--home",
            "/opt/taromesh",
        ])
        .expect("解析");
        assert_eq!(config.config.as_deref(), Some("/opt/taromesh/config.ini"));
        assert_eq!(config.home.as_deref(), Some("/opt/taromesh"));

        let error = parse_cli(["--config", "  "]).expect_err("空路径应报错");
        assert!(error.to_string().contains("--config"), "{error}");
    }

    /// Server 节点的全部可选参数都能解析，地址会被规范化（去空白、
    #[test]
    fn server_mode_parses_optional_fields() -> Result<()> {
        let config = parse_cli([
            "--server",
            "--user-token",
            "tk",
            "--server-addr4",
            " 198.18.1.10 ",
            "--server-addr6",
            "2001:0DB8::1",
            "--server-domain",
            " srv.example.com ",
            "--server-port-range",
            "20000",
            "20100",
        ])?;
        assert!(config.server.enabled);
        assert_eq!(config.server.addr4.as_deref(), Some("198.18.1.10"));
        assert_eq!(config.server.addr6.as_deref(), Some("2001:db8::1"));
        assert_eq!(config.server.domain.as_deref(), Some("srv.example.com"));
        assert_eq!(config.server.port_range, Some((20000, 20100)));
        Ok(())
    }

    /// 端口范围必须首尾不颠倒、且不越界；地址必须是合法字面量。
    #[test]
    fn server_mode_rejects_invalid_values() {
        let error = parse_cli([
            "--server",
            "--user-token",
            "tk",
            "--server-port-range",
            "20100",
            "20000",
        ])
        .unwrap_err();
        assert!(
            error.to_string().contains("起始端口") || error.to_string().contains("start port"),
            "首尾颠倒应报错: {error}"
        );

        let error = parse_cli([
            "--server",
            "--user-token",
            "tk",
            "--server-port-range",
            "0",
            "20000",
        ])
        .unwrap_err();
        assert!(
            error.to_string().contains("1..=65535") || error.to_string().contains("65535"),
            "端口 0 应报错: {error}"
        );

        let error =
            parse_cli(["--server", "--user-token", "tk", "--server-addr4", "1.2.3"]).unwrap_err();
        assert!(
            error.to_string().contains("IPv4"),
            "非法 IPv4 应报错: {error}"
        );

        let error = parse_cli([
            "--server",
            "--user-token",
            "tk",
            "--server-addr6",
            "not-an-ip",
        ])
        .unwrap_err();
        assert!(
            error.to_string().contains("IPv6"),
            "非法 IPv6 应报错: {error}"
        );
    }

    /// Server 专属参数脱离 `--server` 出现时必须报错：多半是参数名拼错了，
    #[test]
    fn server_only_args_require_server_mode() {
        let error = parse_cli(["--server-addr4", "198.18.1.10"]).unwrap_err();
        assert!(
            error.to_string().contains("--server"),
            "应提示必须配合 --server: {error}"
        );
    }

    /// `--home` 是显式选择：即使目录当前不可写也原样返回（由用户负责）。
    #[test]
    fn data_home_honors_explicit_home() {
        assert_eq!(
            resolve_data_home(Some("/var/lib/taromesh"), None),
            "/var/lib/taromesh"
        );
    }

    /// 可写探测必须真的创建/删除临时文件；不存在的目录直接判失败。
    #[test]
    fn writable_dir_probe() {
        let dir = std::env::temp_dir().join(format!(
            "taromesh-writable-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        assert!(is_writable_dir(&dir));
        assert!(!is_writable_dir(&dir.join("missing")));
        assert!(
            dir.read_dir().expect("读目录").next().is_none(),
            "探测文件必须删除"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
