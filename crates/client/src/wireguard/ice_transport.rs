//! 把 gotatun 的 UDP 传输**直接接到会话的 ICE 路径**上。

use std::{
    collections::{HashMap, VecDeque},
    io,
    net::SocketAddr,
    sync::{Arc, Mutex as StdMutex},
};

use gotatun::{
    packet::{Packet, PacketBufPool},
    udp::{UdpRecv, UdpSend, UdpTransportFactory, UdpTransportFactoryParams},
};
use tokio::sync::Notify;

use crate::quic::ice_socket::IceUdpSocket;

/// 入站队列上限：WG 自己会重传，堆太多只会增加延迟。
const INBOX_MAX: usize = 4096;

/// 一个节点共享的 ICE 传输状态（多 Peer 时按目标地址选 socket）。
pub struct IceTransport {
    /// 对端 ICE 地址 → 该会话的 ICE 发送器。
    routes: StdMutex<HashMap<SocketAddr, Arc<IceUdpSocket>>>,
    /// 事件循环解复用出的原始 WG 包。
    inbox: StdMutex<VecDeque<(Vec<u8>, SocketAddr)>>,
    notify: Notify,
}

impl IceTransport {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            routes: StdMutex::new(HashMap::new()),
            inbox: StdMutex::new(VecDeque::new()),
            notify: Notify::new(),
        })
    }

    /// 登记/更新某个 Peer 的 ICE 发送器。
    /// 路径切换后移除旧端点：只 set 不 remove 会让路由表随抖动增长，
    /// 且旧键可能继续命中已关闭的 socket。
    pub fn remove_route(&self, peer: SocketAddr) {
        self.routes
            .lock()
            .expect("ICE 路由锁中毒")
            .remove(&peer);
    }

    pub fn set_route(&self, peer: SocketAddr, ice: Arc<IceUdpSocket>) {
        self.routes
            .lock()
            .expect("ICE 路由锁中毒")
            .insert(peer, ice);
    }

    /// 事件循环把原始 WG 包投递进来。
    pub fn deliver(&self, from: SocketAddr, data: &[u8]) {
        let mut inbox = self.inbox.lock().expect("WG 入站队列锁中毒");
        if inbox.len() >= INBOX_MAX {
            inbox.pop_front();
        }
        inbox.push_back((data.to_vec(), from));
        drop(inbox);
        self.notify.notify_one();
    }

    fn send(&self, dest: SocketAddr, data: &[u8]) {
        let routes = self.routes.lock().expect("ICE 路由锁中毒");
        // 精确命中优先；未命中时**仅在只有一条路由时**兜底：gotatun 会按收到的
        // 报文漫游 peer endpoint（宿主机 NAT/杂包会被误认），此时目标地址已不是
        // 登记过的那个，按旧逻辑会**静默丢包**（表现就是组网 ping 长时间不通）。
        // ponytail: 多 Peer 时不兜底（会把包发到别的会话 socket），需要时改成按
        // peer 公钥分表。
        let ice = match routes.get(&dest) {
            Some(ice) => Some(Arc::clone(ice)),
            None if routes.len() == 1 => routes.values().next().cloned(),
            None => None,
        };
        drop(routes);
        if let Some(ice) = ice {
            ice.send_raw(dest, data);
        }
    }

    async fn recv(&self) -> (Vec<u8>, SocketAddr) {
        loop {
            if let Some(item) = self.inbox.lock().expect("WG 入站队列锁中毒").pop_front() {
                return item;
            }
            self.notify.notified().await;
        }
    }
}

/// `UdpTransportFactory` 句柄（gotatun 在每次 `Connection::set_up` 时 bind）。
#[derive(Clone)]
pub struct IceFactory(pub Arc<IceTransport>);

#[derive(Clone)]
pub struct IceSend(Arc<IceTransport>);

pub struct IceRecv(Arc<IceTransport>);

impl UdpTransportFactory for IceFactory {
    type Send = IceSend;
    type Recv = IceRecv;

    async fn bind(
        &mut self,
        _params: &UdpTransportFactoryParams,
    ) -> io::Result<(Self::Send, Self::Recv)> {
        Ok((IceSend(self.0.clone()), IceRecv(self.0.clone())))
    }
}

impl UdpSend for IceSend {
    type SendManyBuf = ();

    async fn send_to(&self, packet: Packet, destination: SocketAddr) -> io::Result<()> {
        self.0.send(destination, packet.as_ref());
        Ok(())
    }
}

impl UdpRecv for IceRecv {
    type RecvManyBuf = ();

    async fn recv_from(&mut self, pool: &mut PacketBufPool) -> io::Result<(Packet, SocketAddr)> {
        let (data, from) = self.0.recv().await;
        Ok((pool.get().overwrite_with(data.as_slice()), from))
    }
}
