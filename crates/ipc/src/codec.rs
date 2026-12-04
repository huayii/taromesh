//! 帧编解码：长度前缀 + JSON。

use bytes::{Bytes, BytesMut};
use tokio_util::codec::{Decoder, Encoder, LengthDelimitedCodec};

use crate::protocol::{IpcMessage, MAX_FRAME_LENGTH};

/// 长度前缀 + JSON 的帧编解码器。
#[derive(Debug)]
pub struct IpcCodec {
    inner: LengthDelimitedCodec,
}

impl Default for IpcCodec {
    fn default() -> Self {
        Self::new()
    }
}

impl IpcCodec {
    /// 构造编解码器（帧上限 [`MAX_FRAME_LENGTH`]）。
    pub fn new() -> Self {
        Self {
            inner: LengthDelimitedCodec::builder()
                .max_frame_length(MAX_FRAME_LENGTH)
                .new_codec(),
        }
    }
}

impl Decoder for IpcCodec {
    type Item = IpcMessage;
    type Error = std::io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<IpcMessage>, Self::Error> {
        // inner 解不出完整帧时返回 None（半包留在缓冲区里等下一批数据）。
        let Some(frame) = self.inner.decode(src)? else {
            return Ok(None);
        };
        serde_json::from_slice::<IpcMessage>(&frame)
            .map(Some)
            .map_err(|error| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("IPC 帧不是合法的消息: {error}"),
                )
            })
    }
}

impl Encoder<IpcMessage> for IpcCodec {
    type Error = std::io::Error;

    fn encode(&mut self, item: IpcMessage, dst: &mut BytesMut) -> Result<(), Self::Error> {
        let json = serde_json::to_vec(&item).map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("IPC 帧序列化失败: {error}"),
            )
        })?;
        self.inner.encode(Bytes::from(json), dst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{IpcCommand, IpcEvent};
    use bytes::BufMut;

    fn event(n: u64) -> IpcMessage {
        IpcMessage::Event(IpcEvent::Speed {
            bytes_up_per_sec: n,
            bytes_down_per_sec: n * 2,
        })
    }

    /// 粘包：一次写入两帧，必须被完整解成两条消息。
    #[test]
    fn decodes_two_frames_written_together() {
        let mut codec = IpcCodec::new();
        let mut buffer = BytesMut::new();
        let mut first = BytesMut::new();
        codec.encode(event(1), &mut first).expect("编码");
        let mut second = BytesMut::new();
        codec.encode(event(2), &mut second).expect("编码");
        buffer.put(first);
        buffer.put(second);

        assert_eq!(codec.decode(&mut buffer).expect("解码"), Some(event(1)));
        assert_eq!(codec.decode(&mut buffer).expect("解码"), Some(event(2)));
        assert_eq!(codec.decode(&mut buffer).expect("解码"), None);
    }

    /// 分包：一帧被拆成多段喂进来，必须等凑齐才解出消息。
    #[test]
    fn decodes_frame_split_across_chunks() {
        let mut codec = IpcCodec::new();
        let mut encoded = BytesMut::new();
        codec.encode(event(42), &mut encoded).expect("编码");
        assert!(encoded.len() > 4, "测试前提：帧本身不止长度前缀");

        // 逐字节喂入：除最后一字节外都应返回 None（半包）。
        let mut buffer = BytesMut::new();
        for index in 0..encoded.len() - 1 {
            buffer.put_u8(encoded[index]);
            assert_eq!(
                codec.decode(&mut buffer).expect("解码"),
                None,
                "第 {index} 字节时不应解出完整帧"
            );
        }
        buffer.put_u8(encoded[encoded.len() - 1]);
        assert_eq!(codec.decode(&mut buffer).expect("解码"), Some(event(42)));
    }

    /// 非法内容必须报"坏数据"而不是 panic 或静默吞掉。
    #[test]
    fn malformed_frame_is_reported() {
        let mut codec = IpcCodec::new();
        let mut buffer = BytesMut::new();
        buffer.put_u32(3);
        buffer.put_slice(b"{{{");
        let error = codec.decode(&mut buffer).expect_err("应报错");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    /// 超长帧必须被拒（长度前缀帧没有上限就能被一句畸形长度撑爆内存）。
    #[test]
    fn oversized_frame_is_rejected() {
        let mut codec = IpcCodec::new();
        let mut buffer = BytesMut::new();
        buffer.put_u32((MAX_FRAME_LENGTH + 1) as u32);
        let error = codec.decode(&mut buffer).expect_err("应报错");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    /// 命令帧往返（请求/应答同样走这条编解码路径）。
    #[test]
    fn command_frame_round_trips() {
        let mut codec = IpcCodec::new();
        let message = IpcMessage::request(9, IpcCommand::Status);
        let mut buffer = BytesMut::new();
        codec.encode(message.clone(), &mut buffer).expect("编码");
        assert_eq!(codec.decode(&mut buffer).expect("解码"), Some(message));
    }
}
