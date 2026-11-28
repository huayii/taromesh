//! Peer 身份的持有证明（proof-of-possession）。

use subtle::ConstantTimeEq;

/// 签名请求头（小写，供 HeaderMap::get 使用）。
pub const SIGNATURE_HEADER: &str = "x-peer-signature";

/// 域分隔前缀：同一把密钥将来若还有别的签名用途，消息空间不会串。
const DOMAIN: &str = "taromesh-peer-id-v1:";

/// 计算 `peer_id` 的持有证明签名（64 位小写十六进制）。
pub fn sign(internal_token: &str, peer_id: &str) -> Option<String> {
    if internal_token.is_empty() || peer_id.is_empty() {
        return None;
    }
    let message = format!("{DOMAIN}{peer_id}");
    Some(hex_encode(&hmac_sha256(
        internal_token.as_bytes(),
        message.as_bytes(),
    )))
}

/// 校验调用方提供的签名。
pub fn verify(internal_token: &str, peer_id: &str, provided: &str) -> bool {
    let Some(expected) = sign(internal_token, peer_id) else {
        return false;
    };
    let expected = expected.as_bytes();
    let provided = provided.as_bytes();
    expected.len() == provided.len() && expected.ct_eq(provided).into()
}

/// HMAC-SHA256（复用 sha2，与 `web-server` 的会话票据同一套实现）。
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    const BLOCK: usize = 64;
    let mut key_block = [0u8; BLOCK];
    if key.len() > BLOCK {
        key_block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let (mut inner_key, mut outer_key) = ([0x36u8; BLOCK], [0x5cu8; BLOCK]);
    for index in 0..BLOCK {
        inner_key[index] ^= key_block[index];
        outer_key[index] ^= key_block[index];
    }
    let mut inner = Sha256::new();
    inner.update(inner_key);
    inner.update(message);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_key);
    outer.update(inner_digest);
    outer.finalize().into()
}

/// 小写十六进制编码（32 字节 → 64 字符）。
fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_then_verify_round_trips() {
        let signature = sign("internal-secret", "a20001").expect("应能签发");
        assert_eq!(signature.len(), 64);
        assert!(signature.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(verify("internal-secret", "a20001", &signature));
    }

    #[test]
    fn signature_is_bound_to_peer_id_and_key() {
        let signature = sign("internal-secret", "a20001").expect("应能签发");
        assert!(
            !verify("internal-secret", "a20002", &signature),
            "换 peer_id 必须失效"
        );
        assert!(
            !verify("other-secret", "a20001", &signature),
            "换密钥必须失效"
        );
    }

    #[test]
    fn empty_inputs_fail_closed() {
        assert!(sign("", "a20001").is_none(), "没配置密钥不能签发");
        assert!(sign("internal-secret", "").is_none());
        assert!(!verify("", "a20001", "anything"), "没配置密钥必须一律拒绝");
        assert!(!verify("internal-secret", "a20001", ""), "空签名必须拒绝");
        assert!(
            !verify("internal-secret", "a20001", "deadbeef"),
            "长度不符必须拒绝"
        );
    }

    #[test]
    fn domain_separation_changes_digest() {
        // 同一把密钥、同一个 peer_id，域前缀不同结果必然不同——防止与
        let signed = sign("internal-secret", "a20001").expect("应能签发");
        let raw = hex_encode(&hmac_sha256(b"internal-secret", b"a20001"));
        assert_ne!(signed, raw);
    }
}
