//! 传输层：Windows 命名管道 / Unix 域套接字 / 本地 TCP 回环。

use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Windows 命名管道名。
pub const PIPE_NAME: &str = r"\\.\pipe\taromesh-daemon";

/// Unix 域套接字文件名（放在用户主目录，见 [`socket_path`]）。
pub const SOCKET_FILE_NAME: &str = ".taromesh.sock";

/// TCP 回环兜底端口。
pub const DEFAULT_TCP_PORT: u16 = 7420;

/// 环境变量：自定义 Unix 套接字路径。
pub const SOCKET_ENV: &str = "TAROMESH_IPC_SOCKET";

/// 环境变量：自定义 TCP 回环端口。
pub const TCP_PORT_ENV: &str = "TAROMESH_IPC_PORT";

/// 传输方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    /// Windows 命名管道。
    NamedPipe,
    /// Unix 域套接字。
    UnixSocket,
    /// 本地 TCP 回环（兜底）。
    Tcp,
}

impl TransportKind {
    /// 传输方式的名字（日志用）。
    pub fn as_str(self) -> &'static str {
        match self {
            TransportKind::NamedPipe => "named-pipe",
            TransportKind::UnixSocket => "unix-socket",
            TransportKind::Tcp => "tcp-loopback",
        }
    }
}

/// IPC 端点：传输方式 + 目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcEndpoint {
    /// 传输方式。
    pub kind: TransportKind,
    /// 目标：命名管道全名 / 套接字路径 / `host:port`。
    pub target: String,
}

impl IpcEndpoint {
    /// 构造一个端点。
    pub fn new(kind: TransportKind, target: impl Into<String>) -> Self {
        Self {
            kind,
            target: target.into(),
        }
    }

    /// 端点的可读描述（日志用）。
    pub fn describe(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.target)
    }
}

/// Unix 域套接字路径（默认实例）。
pub fn socket_path() -> PathBuf {
    socket_path_for("")
}

/// 按实例派生 Unix 域套接字路径：`~/.taromesh-<实例>.sock`。
pub fn socket_path_for(instance: &str) -> PathBuf {
    let suffix = if instance.trim().is_empty() {
        String::new()
    } else {
        format!("-{}", instance.trim())
    };
    if let Ok(value) = std::env::var(SOCKET_ENV) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let file_name = format!(".taromesh{suffix}.sock");
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(file_name);
        }
    }
    PathBuf::from(".").join(file_name)
}

/// 托盘控制通道的 Unix 域套接字路径：`~/.taromesh-tray-<实例>.sock`。
pub fn tray_socket_path_for(instance: &str) -> PathBuf {
    let suffix = if instance.trim().is_empty() {
        String::new()
    } else {
        format!("-{}", instance.trim())
    };
    let file_name = format!(".taromesh-tray{suffix}.sock");
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(file_name);
        }
    }
    PathBuf::from(".").join(file_name)
}

/// 托盘控制端点（`client-gui` → `taromesh-tray` 的单次命令通道）。
pub fn tray_endpoint_for(instance: &str) -> IpcEndpoint {
    #[cfg(windows)]
    {
        let suffix = if instance.trim().is_empty() {
            String::new()
        } else {
            format!("-{}", instance.trim())
        };
        IpcEndpoint::new(
            TransportKind::NamedPipe,
            format!(r"\\.\pipe\taromesh-tray{suffix}"),
        )
    }
    #[cfg(unix)]
    {
        IpcEndpoint::new(
            TransportKind::UnixSocket,
            tray_socket_path_for(instance)
                .to_string_lossy()
                .into_owned(),
        )
    }
}

/// TCP 回环地址（`127.0.0.1:<port>`）。
pub fn tcp_address() -> String {
    let port = std::env::var(TCP_PORT_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
        .filter(|port| *port > 0)
        .unwrap_or(DEFAULT_TCP_PORT);
    format!("127.0.0.1:{port}")
}

/// 本机可用的端点列表（按优先级）。
pub fn default_endpoints() -> Vec<IpcEndpoint> {
    endpoints_for("", DEFAULT_TCP_PORT)
}

/// 按**实例**派生本机端点。
pub fn endpoints_for(instance: &str, tcp_port: u16) -> Vec<IpcEndpoint> {
    let mut endpoints = Vec::new();
    #[cfg(windows)]
    {
        // 管道名带实例标识：两个实例不抢同一个管道。
        let suffix = if instance.trim().is_empty() {
            String::new()
        } else {
            format!("-{}", instance.trim())
        };
        endpoints.push(IpcEndpoint::new(
            TransportKind::NamedPipe,
            format!(r"{PIPE_NAME}{suffix}"),
        ));
    }
    #[cfg(unix)]
    endpoints.push(IpcEndpoint::new(
        TransportKind::UnixSocket,
        socket_path_for(instance).to_string_lossy().into_owned(),
    ));
    endpoints.push(IpcEndpoint::new(
        TransportKind::Tcp,
        format!("127.0.0.1:{tcp_port}"),
    ));
    endpoints
}

/// Windows 命名管道的安全描述符。
#[cfg(windows)]
mod pipe_security {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

    /// SYSTEM 与管理员完全控制；已认证用户读 + 写。
    const SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)";

    /// 持有安全描述符的内存（在管道创建期间必须活着）。
    pub struct PipeSecurity {
        attributes: SECURITY_ATTRIBUTES,
    }

    impl PipeSecurity {
        /// 构造安全属性；失败返回 `None`（调用方退回默认 DACL）。
        pub fn new() -> Option<Self> {
            use std::os::windows::ffi::OsStrExt;
            let wide: Vec<u16> = std::ffi::OsStr::new(SDDL)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let mut descriptor: *mut c_void = std::ptr::null_mut();
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || descriptor.is_null() {
                return None;
            }
            Some(Self {
                attributes: SECURITY_ATTRIBUTES {
                    nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: descriptor,
                    bInheritHandle: 0,
                },
            })
        }

        /// 传给 `CreateNamedPipeW` 的属性指针。
        pub fn attributes(&self) -> *mut c_void {
            &self.attributes as *const SECURITY_ATTRIBUTES as *mut c_void
        }
    }

    impl Drop for PipeSecurity {
        fn drop(&mut self) {
            unsafe {
                LocalFree(self.attributes.lpSecurityDescriptor as *mut c_void);
            }
        }
    }
}

/// 创建命名管道实例（含显式 DACL）。`first_pipe_instance` 只在首次绑定置位；
/// 接受连接后补充的下一实例必须复用同一份安全描述符，否则普通用户 GUI 的
/// 第二次 IPC 请求会被拒绝访问。
#[cfg(windows)]
fn create_pipe_instance(
    name: &str,
    first: bool,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let mut options = ServerOptions::new();
    if first {
        options.first_pipe_instance(true);
    }
    match pipe_security::PipeSecurity::new() {
        Some(security) => {
            let attributes = security.attributes();
            unsafe { options.create_with_security_attributes_raw(name, attributes) }
        }
        None => options.create(name),
    }
}

/// 一条已建立的 IPC 连接（读写两侧统一成字节流）。
#[derive(Debug)]
pub enum IpcStream {
    /// Windows 命名管道（服务端侧）。
    #[cfg(windows)]
    NamedPipeServer(tokio::net::windows::named_pipe::NamedPipeServer),
    /// Windows 命名管道（客户端侧）。
    #[cfg(windows)]
    NamedPipeClient(tokio::net::windows::named_pipe::NamedPipeClient),
    /// Unix 域套接字。
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
    /// TCP 回环。
    Tcp(tokio::net::TcpStream),
}

impl AsyncRead for IpcStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(windows)]
            IpcStream::NamedPipeServer(stream) => Pin::new(stream).poll_read(cx, buf),
            #[cfg(windows)]
            IpcStream::NamedPipeClient(stream) => Pin::new(stream).poll_read(cx, buf),
            #[cfg(unix)]
            IpcStream::Unix(stream) => Pin::new(stream).poll_read(cx, buf),
            IpcStream::Tcp(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for IpcStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            #[cfg(windows)]
            IpcStream::NamedPipeServer(stream) => Pin::new(stream).poll_write(cx, buf),
            #[cfg(windows)]
            IpcStream::NamedPipeClient(stream) => Pin::new(stream).poll_write(cx, buf),
            #[cfg(unix)]
            IpcStream::Unix(stream) => Pin::new(stream).poll_write(cx, buf),
            IpcStream::Tcp(stream) => Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(windows)]
            IpcStream::NamedPipeServer(stream) => Pin::new(stream).poll_flush(cx),
            #[cfg(windows)]
            IpcStream::NamedPipeClient(stream) => Pin::new(stream).poll_flush(cx),
            #[cfg(unix)]
            IpcStream::Unix(stream) => Pin::new(stream).poll_flush(cx),
            IpcStream::Tcp(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(windows)]
            IpcStream::NamedPipeServer(stream) => Pin::new(stream).poll_shutdown(cx),
            #[cfg(windows)]
            IpcStream::NamedPipeClient(stream) => Pin::new(stream).poll_shutdown(cx),
            #[cfg(unix)]
            IpcStream::Unix(stream) => Pin::new(stream).poll_shutdown(cx),
            IpcStream::Tcp(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

/// IPC 监听端（服务端侧）。
#[derive(Debug)]
pub enum IpcListener {
    /// Windows 命名管道：持有当前实例，等待客户端连接。
    #[cfg(windows)]
    NamedPipe {
        /// 管道名（下一个实例复用它）。
        name: String,
        /// 当前待连接的实例（`None` = 正在等待下一个客户端）。
        server: Option<tokio::net::windows::named_pipe::NamedPipeServer>,
    },
    /// Unix 域套接字。
    #[cfg(unix)]
    Unix(tokio::net::UnixListener),
    /// TCP 回环。
    Tcp(tokio::net::TcpListener),
}

impl IpcListener {
    /// 在给定端点上监听。
    pub async fn bind(endpoint: &IpcEndpoint) -> io::Result<Self> {
        match endpoint.kind {
            #[cfg(windows)]
            TransportKind::NamedPipe => {
                let server = create_pipe_instance(&endpoint.target, true)?;
                Ok(IpcListener::NamedPipe {
                    name: endpoint.target.clone(),
                    server: Some(server),
                })
            }
            #[cfg(unix)]
            TransportKind::UnixSocket => {
                use tokio::net::UnixListener;
                let path = PathBuf::from(&endpoint.target);
                // 上次异常退出留下的套接字文件会让 bind 失败：确认没有
                if path.exists() {
                    if tokio::net::UnixStream::connect(&path).await.is_ok() {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            format!("已有实例在监听 {}", path.display()),
                        ));
                    }
                    let _ = std::fs::remove_file(&path);
                }
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                }
                let listener = UnixListener::bind(&path)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::{MetadataExt, PermissionsExt};
                    // 守护进程常以 root 运行（建 TUN 需要），socket 默认属
                    if let Some(home) = std::env::var_os("HOME") {
                        if let Ok(meta) = std::fs::metadata(&home) {
                            let _ =
                                std::os::unix::fs::chown(&path, Some(meta.uid()), Some(meta.gid()));
                        }
                    }
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                }
                Ok(IpcListener::Unix(listener))
            }
            TransportKind::Tcp => {
                let listener = tokio::net::TcpListener::bind(&endpoint.target).await?;
                Ok(IpcListener::Tcp(listener))
            }
            #[cfg(windows)]
            TransportKind::UnixSocket => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows 不支持 Unix 域套接字",
            )),
            #[cfg(unix)]
            TransportKind::NamedPipe => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unix 不支持 Windows 命名管道",
            )),
        }
    }

    /// 接受一条连接。
    pub async fn accept(&mut self) -> io::Result<IpcStream> {
        match self {
            #[cfg(windows)]
            IpcListener::NamedPipe { name, server } => {
                let current = server
                    .take()
                    .ok_or_else(|| io::Error::other("命名管道实例已被取走"))?;
                // 等待客户端连接（阻塞在此，直到有客户端连上）。
                current.connect().await?;
                // 为下一个客户端准备新的实例：命名管道是"一次一个实例"的，
                // 必须沿用同一份显式 DACL，否则第二个客户端（普通用户 GUI）
                // 会被默认 DACL 拒绝访问。
                *server = Some(create_pipe_instance(name, false)?);
                Ok(IpcStream::NamedPipeServer(current))
            }
            #[cfg(unix)]
            IpcListener::Unix(listener) => {
                let (stream, _) = listener.accept().await?;
                Ok(IpcStream::Unix(stream))
            }
            IpcListener::Tcp(listener) => {
                let (stream, _) = listener.accept().await?;
                Ok(IpcStream::Tcp(stream))
            }
        }
    }
}

/// 连接到一个端点。
pub async fn connect(endpoint: &IpcEndpoint) -> io::Result<IpcStream> {
    match endpoint.kind {
        #[cfg(windows)]
        TransportKind::NamedPipe => {
            use tokio::net::windows::named_pipe::ClientOptions;
            let client = ClientOptions::new().open(&endpoint.target)?;
            Ok(IpcStream::NamedPipeClient(client))
        }
        #[cfg(unix)]
        TransportKind::UnixSocket => {
            let stream = tokio::net::UnixStream::connect(&endpoint.target).await?;
            Ok(IpcStream::Unix(stream))
        }
        TransportKind::Tcp => {
            let stream = tokio::net::TcpStream::connect(&endpoint.target).await?;
            Ok(IpcStream::Tcp(stream))
        }
        #[cfg(windows)]
        TransportKind::UnixSocket => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows 不支持 Unix 域套接字",
        )),
        #[cfg(unix)]
        TransportKind::NamedPipe => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Unix 不支持 Windows 命名管道",
        )),
    }
}

/// 测试专用端点：名字带进程号，避免与**真实运行的守护进程**（固定
#[cfg(test)]
pub(crate) fn test_endpoint(kind: TransportKind) -> IpcEndpoint {
    // 每个测试端点必须**全局唯一**：只用进程号会让同一测试二进制里的并行
    static SEQUENCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let suffix = format!("{}-{sequence}", std::process::id());
    match kind {
        #[cfg(windows)]
        TransportKind::NamedPipe => {
            IpcEndpoint::new(kind, format!(r"\\.\pipe\taromesh-test-{suffix}"))
        }
        #[cfg(unix)]
        TransportKind::UnixSocket => IpcEndpoint::new(
            kind,
            format!("{}-{suffix}", socket_path().to_string_lossy()),
        ),
        other => IpcEndpoint::new(
            other,
            format!(
                "127.0.0.1:{}",
                17000 + ((std::process::id() + sequence) % 500) as u16
            ),
        ),
    }
}

/// 测试专用：当前平台**原生**的本地传输端点（Windows 命名管道 /
#[cfg(test)]
pub(crate) fn native_test_endpoint() -> IpcEndpoint {
    #[cfg(windows)]
    {
        test_endpoint(TransportKind::NamedPipe)
    }
    #[cfg(unix)]
    {
        test_endpoint(TransportKind::UnixSocket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 端点列表必须包含平台原生的本地 IPC 与 TCP 回环兜底。
    #[test]
    fn default_endpoints_cover_native_and_fallback() {
        let endpoints = default_endpoints();
        assert!(
            endpoints
                .iter()
                .any(|endpoint| endpoint.kind == TransportKind::Tcp),
            "必须保留 TCP 回环兜底"
        );
        #[cfg(windows)]
        assert!(endpoints
            .iter()
            .any(|endpoint| endpoint.kind == TransportKind::NamedPipe
                && endpoint.target == PIPE_NAME));
        #[cfg(unix)]
        assert!(endpoints
            .iter()
            .any(|endpoint| endpoint.kind == TransportKind::UnixSocket
                && endpoint.target.ends_with(SOCKET_FILE_NAME)));
    }

    /// 套接字路径：环境变量优先，其次主目录，最后当前目录。
    #[test]
    fn socket_path_prefers_env_then_home() {
        // 环境变量优先（本测试不改动全局环境，只验证"没设置时"的形态）。
        if std::env::var(SOCKET_ENV).is_err() {
            let path = socket_path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            assert_eq!(name, SOCKET_FILE_NAME, "文件名固定为 .taromesh.sock");
        }
    }

    /// 回环地址必须是 127.0.0.1（绝不能监听 0.0.0.0：那是把控制面暴露到
    #[test]
    fn tcp_address_is_loopback_only() {
        let address = tcp_address();
        assert!(
            address.starts_with("127.0.0.1:"),
            "回环地址必须是 127.0.0.1: {address}"
        );
    }

    /// 按实例派生的端点：同一实例恒定，不同实例不撞名。
    #[test]
    fn endpoints_are_per_instance() {
        let a = endpoints_for("abcd1234", 7420);
        let b = endpoints_for("abcd1234", 7420);
        assert_eq!(a, b, "同一实例应得到同一套端点");
        let c = endpoints_for("ffff0000", 7420);
        assert_ne!(a, c, "不同实例应错开");
        // 回环端口可配：不同实例可以用不同端口。
        let d = endpoints_for("abcd1234", 7500);
        assert_ne!(a, d, "端口不同应得到不同端点");
        // 回环永远只监听 127.0.0.1。
        assert!(a.iter().any(|endpoint| endpoint.kind == TransportKind::Tcp
            && endpoint.target.starts_with("127.0.0.1:")));
        // 实例标识只出现一次（拼两遍会让两端算出的路径对不上）。
        #[cfg(unix)]
        {
            let socket = a
                .iter()
                .find(|endpoint| endpoint.kind == TransportKind::UnixSocket)
                .expect("应有套接字端点");
            assert_eq!(
                socket.target.matches("abcd1234").count(),
                1,
                "实例标识不应重复出现: {}",
                socket.target
            );
        }
    }
}
