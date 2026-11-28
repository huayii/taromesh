//! TaroMesh 守护进程 ↔ GUI 的 IPC 库。

pub mod client;
pub mod codec;
pub mod protocol;
pub mod server;
pub mod transport;

pub use client::IpcClient;
pub use codec::IpcCodec;
pub use protocol::{
    IpcCommand, IpcEvent, IpcMessage, IpcRequest, IpcResponse, IPC_PROTOCOL_VERSION,
};
pub use server::{HandlerFuture, IpcHandler, IpcResult, IpcServer};
pub use transport::{
    default_endpoints, tray_endpoint_for, IpcEndpoint, IpcListener, IpcStream, TransportKind,
    PIPE_NAME, SOCKET_FILE_NAME,
};
