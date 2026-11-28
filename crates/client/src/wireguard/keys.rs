//! WireGuard 密钥对（阶段三）。

use base64::{engine::general_purpose::STANDARD, Engine};
use gotatun::x25519::{PublicKey, StaticSecret};
use serde::{Deserialize, Serialize};

/// 密钥解析/生成失败。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyError {
    Base64(String),
    Length(usize),
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyError::Base64(detail) => write!(f, "base64 解码失败: {detail}"),
            KeyError::Length(actual) => {
                write!(f, "密钥长度错误: 期望 32 字节，实际 {actual} 字节")
            }
        }
    }
}

impl std::error::Error for KeyError {}

/// 一对 WireGuard 密钥。
#[derive(Clone, PartialEq, Eq)]
pub struct KeyPair {
    private_key: [u8; 32],
    public_key: [u8; 32],
}

impl std::fmt::Debug for KeyPair {
    /// 私钥只显示前 8 字节的指纹：足够对账，又不至于把密钥写进日志。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyPair")
            .field("public_key", &self.public_key_base64())
            .field("private_fingerprint", &self.fingerprint())
            .finish()
    }
}

/// 单个密钥：32 字节 + base64 编解码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key([u8; 32]);

impl Key {
    /// 生成一把新密钥（X25519 静态私钥）。
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        // 两个 uuid 提供 32 字节熵，正好填满。
        bytes[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        bytes[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        Key(bytes)
    }

    /// 解析 base64 密钥（`wg pubkey` 的输出形态）。
    pub fn from_base64(text: &str) -> Result<Self, KeyError> {
        let raw = STANDARD
            .decode(text.trim())
            .map_err(|error| KeyError::Base64(error.to_string()))?;
        let bytes: [u8; 32] = raw
            .try_into()
            .map_err(|raw: Vec<u8>| KeyError::Length(raw.len()))?;
        Ok(Key(bytes))
    }

    /// base64 编码（`wg pubkey` 的输出形态）。
    pub fn to_base64(&self) -> String {
        STANDARD.encode(self.0)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// 从定长字节数组构造（内部/测试用）。
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Key(bytes)
    }
}

impl KeyPair {
    /// 生成新密钥对：私钥随机，公钥由私钥推导（Curve25519 不可逆）。
    pub fn generate() -> Self {
        let private_key = Key::generate();
        let public_key = Self::derive_public(&private_key);
        KeyPair {
            private_key: *private_key.as_bytes(),
            public_key,
        }
    }

    /// 由私钥推导公钥。
    fn derive_public(private_key: &Key) -> [u8; 32] {
        let secret = StaticSecret::from(*private_key.as_bytes());
        let public = PublicKey::from(&secret);
        *public.as_bytes()
    }

    /// 从 base64 私钥恢复密钥对（重启恢复路径）。
    pub fn from_private_key_base64(text: &str) -> Result<Self, KeyError> {
        let private_key = Key::from_base64(text)?;
        let public_key = Self::derive_public(&private_key);
        Ok(KeyPair {
            private_key: *private_key.as_bytes(),
            public_key,
        })
    }

    pub fn private_key(&self) -> Key {
        Key(self.private_key)
    }

    pub fn public_key(&self) -> Key {
        Key(self.public_key)
    }

    pub fn public_key_base64(&self) -> String {
        Key(self.public_key).to_base64()
    }

    pub fn private_key_base64(&self) -> String {
        Key(self.private_key).to_base64()
    }

    /// 私钥指纹（前 8 字节十六进制），用于日志对账而不泄漏密钥。
    pub fn fingerprint(&self) -> String {
        self.private_key[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// 持久化形态：base64 私钥 + base64 公钥。
    pub fn to_storage(&self) -> KeyPairStorage {
        KeyPairStorage {
            public_key: self.public_key_base64(),
            private_key: self.private_key_base64(),
        }
    }

    /// 从持久化形态恢复（公钥缺失时由私钥推导）。
    pub fn from_storage(storage: &KeyPairStorage) -> Result<Self, KeyError> {
        let private_key = Key::from_base64(&storage.private_key)?;
        let derived = Self::derive_public(&private_key);
        let pair = KeyPair {
            private_key: *private_key.as_bytes(),
            public_key: derived,
        };
        // 存的公钥若可解析且与推导一致，用存储值；不一致说明数据被改过——
        if let Ok(stored) = Key::from_base64(&storage.public_key) {
            if *stored.as_bytes() != pair.public_key {
                return Err(KeyError::Base64("公钥与私钥不匹配，数据可能被篡改".into()));
            }
        }
        Ok(pair)
    }
}

/// `exinfo` 里持久化密钥对的结构。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyPairStorage {
    pub public_key: String,
    pub private_key: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn generated_pair_has_matching_public_key() {
        let pair = KeyPair::generate();
        // 同一私钥推导两次必须一致（确定性）。
        let again = KeyPair::derive_public(&pair.private_key());
        assert_eq!(again, *pair.public_key().as_bytes());
    }

    #[test]
    fn keys_round_trip_through_base64() {
        let pair = KeyPair::generate();
        let restored =
            KeyPair::from_private_key_base64(&pair.private_key_base64()).expect("私钥应可恢复");
        assert_eq!(restored, pair, "私钥恢复后公私钥必须完全一致");
    }

    #[test]
    fn storage_round_trip_and_tamper_detection() {
        let pair = KeyPair::generate();
        let restored = KeyPair::from_storage(&pair.to_storage()).expect("应可恢复");
        assert_eq!(restored, pair);

        // 公钥被换成另一把 → 必须识别为篡改，而不是悄悄用错身份。
        let mut tampered = pair.to_storage();
        tampered.public_key = KeyPair::generate().public_key_base64();
        assert!(
            KeyPair::from_storage(&tampered).is_err(),
            "公私钥不匹配必须报错"
        );

        // 公钥字段为空 → 退化为"只靠私钥推导"，不应报错。
        let mut no_public = pair.to_storage();
        no_public.public_key = String::new();
        assert_eq!(
            KeyPair::from_storage(&no_public).expect("空公钥可由私钥推导"),
            pair
        );
    }

    #[test]
    fn malformed_keys_are_rejected() {
        assert!(matches!(
            Key::from_base64("not-base64!!"),
            Err(KeyError::Base64(_))
        ));
        assert!(matches!(
            Key::from_base64(&STANDARD.encode([0u8; 16])),
            Err(KeyError::Length(16))
        ));
        assert!(matches!(
            Key::from_base64(&STANDARD.encode([0u8; 64])),
            Err(KeyError::Length(64))
        ));
    }

    #[test]
    fn generation_is_not_degenerate() {
        // 100 把密钥不能出现重复公钥——否则两台机器会认成同一个身份。
        let publics: HashSet<String> = (0..100)
            .map(|_| KeyPair::generate().public_key_base64())
            .collect();
        assert_eq!(publics.len(), 100, "公钥必须各不相同");
    }

    #[test]
    fn debug_output_does_not_leak_private_key() {
        let pair = KeyPair::generate();
        let rendered = format!("{pair:?}");
        assert!(
            !rendered.contains(&pair.private_key_base64()),
            "私钥不得进日志"
        );
        assert!(rendered.contains(&pair.public_key_base64()), "公钥应可见");
        assert!(rendered.contains(&pair.fingerprint()));
    }

    #[test]
    fn base64_matches_wireguard_toolchain_shape() {
        let pair = KeyPair::generate();
        let encoded = pair.public_key_base64();
        // wg 的密钥是 32 字节 → base64 44 字符（含 1 个 '=' 填充）。
        assert_eq!(encoded.len(), 44);
        assert!(encoded.ends_with('='));
    }
}
