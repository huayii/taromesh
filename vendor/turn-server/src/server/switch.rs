use std::sync::Arc;

use ahash::{HashMap, HashMapExt};
use parking_lot::RwLock;
use tokio::sync::mpsc::{Receiver, Sender, channel};

use crate::{server::buffer::Buffer, service::session::Identifier};

pub type SwitchSender = Sender<Buffer>;

/// 每条中继连接的业务转发队列上限。
///
/// 队列满时直接丢弃：TURN 转发的都是 UDP 语义的业务数据，丢失由上层
/// （DTLS/SCTP/应用）重传兜底；绝不能用无界队列或阻塞发送，否则一条
/// 慢连接就会把整个 TURN 进程的内存撑爆，或反压住控制报文的处理。
const SWITCH_QUEUE: usize = 1024;

/// Handles packet forwarding between transport protocols.
#[derive(Clone)]
pub struct Switch(Arc<RwLock<HashMap<Identifier, SwitchSender>>>);

impl Default for Switch {
    fn default() -> Self {
        Self(Arc::new(RwLock::new(HashMap::with_capacity(1024))))
    }
}

impl Switch {
    /// Get the socket reader for the route.
    ///
    /// Each transport protocol is layered according to its own socket, and
    /// the data forwarded to this socket can be obtained by routing.
    pub fn get_receiver(&self, id: Identifier) -> Receiver<Buffer> {
        let (sender, receiver) = channel(SWITCH_QUEUE);
        self.0.write().insert(id, sender);

        receiver
    }

    /// Send data to dispatcher.
    ///
    /// By specifying the socket identifier and destination address, the route
    /// is forwarded to the corresponding socket. However, it should be noted
    /// that calling this function will not notify whether the socket exists.
    /// If it does not exist, the data will be discarded by default.
    ///
    /// 队列满时丢弃本帧，绝不阻塞路由路径。
    pub fn send(&self, id: &Identifier, bytes: Buffer) {
        let mut is_destroy = false;

        {
            if let Some(sender) = self.0.read().get(id) {
                match sender.try_send(bytes) {
                    Ok(()) => {}
                    Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {}
                    Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                        is_destroy = true;
                    }
                }
            }
        }

        if is_destroy {
            self.remove(id);
        }
    }

    /// delete socket.
    pub fn remove(&self, id: &Identifier) {
        drop(self.0.write().remove(id))
    }
}
