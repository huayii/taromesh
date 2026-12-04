//! 基于**已有 fd** 的 TUN 设备（iOS / Android 沙箱与系统网络扩展）。

use std::{
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

/// Darwin utun 的地址族头长度。
#[cfg(target_vendor = "apple")]
const DARWIN_HEADER_LEN: usize = 4;

/// Darwin utun 写包前要补的 4 字节地址族头（网络字节序）。
#[cfg(target_vendor = "apple")]
fn darwin_family_header(packet: &[u8]) -> [u8; DARWIN_HEADER_LEN] {
    let family: u32 = match packet.first().map(|byte| byte >> 4) {
        Some(6) => 30,
        _ => 2,
    };
    family.to_be_bytes()
}

use gotatun::{
    packet::{Ip, Packet, PacketBufPool},
    tun::{IpRecv, IpSend, MtuWatcher},
};
use tokio::io::unix::AsyncFd;

/// 接管宿主传入的 TUN fd。
#[derive(Clone)]
pub struct FdTun {
    fd: std::sync::Arc<AsyncFd<OwnedFd>>,
    mtu: u16,
    /// Darwin 发送组帧缓冲（4 字节地址族头 + IP 包），避免逐包分配。
    #[cfg(target_vendor = "apple")]
    frame: Vec<u8>,
}

impl FdTun {
    /// 接管 fd（`TAROMESH_WIREGUARD_FD` 的值）。
    pub fn from_raw_fd(fd: i32, mtu: u16) -> io::Result<Self> {
        if fd < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "TUN fd 非法"));
        }
        // 继承来的 fd 可能是阻塞的，这里统一改成非阻塞。
        set_nonblocking(fd)?;
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };
        let async_fd = AsyncFd::new(owned)?;
        Ok(Self {
            fd: std::sync::Arc::new(async_fd),
            mtu,
            #[cfg(target_vendor = "apple")]
            frame: Vec::with_capacity(mtu as usize + DARWIN_HEADER_LEN),
        })
    }

    /// 原始 fd（诊断用）。
    pub fn raw_fd(&self) -> i32 {
        self.fd.get_ref().as_raw_fd()
    }
}

/// 把 fd 设为非阻塞。
fn set_nonblocking(fd: i32) -> io::Result<()> {
    #[cfg(unix)]
    {
        // `fcntl` 只改文件状态标志，不移动所有权。
        let flags = libc_fcntl_getfl(fd)?;
        if libc_fcntl_setfl(fd, flags | libc_o_nonblock())? {
            return Ok(());
        }
        Err(io::Error::last_os_error())
    }
    #[cfg(not(unix))]
    {
        let _ = fd;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "TUN fd 仅支持 Unix 平台",
        ))
    }
}

/// `fcntl(fd, F_GETFL)`。
#[cfg(unix)]
fn libc_fcntl_getfl(fd: i32) -> io::Result<i32> {
    const F_GETFL: i32 = 3;
    // SAFETY: F_GETFL 只返回标志位。
    let flags = unsafe { fcntl(fd, F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(flags)
}

/// `fcntl(fd, F_SETFL, flags)`。
#[cfg(unix)]
fn libc_fcntl_setfl(fd: i32, flags: i32) -> io::Result<bool> {
    const F_SETFL: i32 = 4;
    // SAFETY: 传入的 flags 来自 F_GETFL，只改文件状态标志。
    let result = unsafe { fcntl(fd, F_SETFL, flags) };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(true)
}

/// `O_NONBLOCK`。
#[cfg(unix)]
fn libc_o_nonblock() -> i32 {
    // Linux/Android: 0o4000；Darwin/iOS: 0x0004。两者数值不同，按平台区分。
    #[cfg(target_os = "linux")]
    {
        0o4000
    }
    #[cfg(not(target_os = "linux"))]
    {
        0x0004
    }
}

/// 读 TUN fd。
#[cfg(unix)]
fn read_fd(fd: i32, buffer: &mut [u8]) -> io::Result<usize> {
    // SAFETY: buffer 长度有效，fd 由调用方保证可读。
    // 指针按 C 的 `void *` 传：libc 的 `read`/`write` 签名就是 `*mut c_void`，
    let count = unsafe {
        read(
            fd,
            buffer.as_mut_ptr() as *mut std::ffi::c_void,
            buffer.len(),
        )
    };
    if count < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(count as usize)
}

/// 写 TUN fd。
#[cfg(unix)]
fn write_fd(fd: i32, buffer: &[u8]) -> io::Result<usize> {
    // SAFETY: buffer 长度有效，fd 由调用方保证可写。
    let count = unsafe { write(fd, buffer.as_ptr() as *const std::ffi::c_void, buffer.len()) };
    if count < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(count as usize)
}

#[cfg(unix)]
unsafe extern "C" {
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn read(fd: i32, buffer: *mut std::ffi::c_void, count: usize) -> isize;
    fn write(fd: i32, buffer: *const std::ffi::c_void, count: usize) -> isize;
}

impl IpSend for FdTun {
    async fn send(&mut self, packet: Packet<Ip>) -> io::Result<()> {
        let bytes = packet.into_bytes();
        let data = bytes.as_ref();
        let fd = self.fd.get_ref().as_raw_fd();
        #[cfg(target_vendor = "apple")]
        {
            // utun 要求每个包前带 4 字节地址族头；复用 frame 缓冲，不逐包分配。
            self.frame.clear();
            self.frame.reserve(DARWIN_HEADER_LEN + data.len());
            self.frame.extend_from_slice(&darwin_family_header(data));
            self.frame.extend_from_slice(data);
            let expected = self.frame.len();
            let mut written_total = 0usize;
            // 与 recv 同理：EWOULDBLOCK 后必须重新 `writable().await`，
            loop {
                let mut guard = self.fd.writable().await?;
                match guard.try_io(|_| write_fd(fd, &self.frame[written_total..])) {
                    Ok(Ok(written)) => {
                        written_total += written;
                        if written_total >= expected {
                            return Ok(());
                        }
                    }
                    Ok(Err(error)) => return Err(error),
                    Err(_would_block) => continue,
                }
            }
        }
        #[cfg(not(target_vendor = "apple"))]
        {
            let expected = data.len();
            let mut written_total = 0usize;
            // 同 recv：EWOULDBLOCK 后必须重新 `writable().await` 挂起等待，
            loop {
                let mut guard = self.fd.writable().await?;
                match guard.try_io(|_| write_fd(fd, &data[written_total..])) {
                    Ok(Ok(written)) => {
                        written_total += written;
                        if written_total >= expected {
                            return Ok(());
                        }
                    }
                    Ok(Err(error)) => return Err(error),
                    Err(_would_block) => continue,
                }
            }
        }
    }
}

impl IpRecv for FdTun {
    async fn recv<'a>(
        &'a mut self,
        pool: &mut PacketBufPool,
    ) -> io::Result<impl Iterator<Item = Packet<Ip>> + Send + 'a> {
        let fd = self.fd.get_ref().as_raw_fd();
        // 每次重试都必须重新 `readable().await`：`try_io` 遇到 EWOULDBLOCK
        loop {
            let mut guard = self.fd.readable().await?;
            let outcome = guard.try_io(|_| {
                let mut buffer = pool.get();
                let capacity = buffer.buf_mut().capacity();
                buffer.buf_mut().resize(capacity, 0);
                let read = read_fd(fd, buffer.buf_mut())?;
                if read == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "TUN fd 已被关闭",
                    ));
                }
                buffer.truncate(read);
                #[cfg(target_vendor = "apple")]
                {
                    // 剥掉 utun 的 4 字节地址族头。`split_to` 只移动起始
                    if read <= DARWIN_HEADER_LEN {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "TUN 包头不完整（缺少地址族头）",
                        ));
                    }
                    let _ = buffer.buf_mut().split_to(DARWIN_HEADER_LEN);
                }
                let packet = buffer.try_into_ip().map_err(|error| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("TUN 收到非 IP 包: {error:?}"),
                    )
                })?;
                Ok(std::iter::once(packet))
            });
            match outcome {
                Ok(Ok(packets)) => return Ok(packets),
                Ok(Err(error)) => return Err(error),
                // EWOULDBLOCK：回到循环顶部重新等待可读（会挂起任务）。
                Err(_would_block) => continue,
            }
        }
    }

    fn mtu(&self) -> MtuWatcher {
        MtuWatcher::new(self.mtu)
    }
}
