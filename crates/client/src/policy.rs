//! 客户端策略查询和按字节计费的全局带宽限制。

use std::{
    num::NonZeroU32,
    sync::{Arc, RwLock},
};

use common::{StunServer, UserPolicy};
use governor::{DefaultDirectRateLimiter, Quota, RateLimiter};
use tracing::warn;

/// 策略与令牌桶的当前值；外层持锁读、更新时整体替换。
struct PolicyState {
    policy: UserPolicy,
    limiter: Option<Arc<DefaultDirectRateLimiter>>,
}

/// 有效策略及对应的字节令牌桶。同一个管理器的所有连接共享该桶。
pub struct PolicyManager {
    state: RwLock<PolicyState>,
}

impl PolicyManager {
    pub fn new(policy: UserPolicy) -> Self {
        let limiter = make_limiter(policy.rate_limit_kbps);
        Self {
            state: RwLock::new(PolicyState { policy, limiter }),
        }
    }

    /// 当前策略的快照（克隆出去，不把锁暴露给调用方）。
    pub fn policy(&self) -> UserPolicy {
        self.read().policy.clone()
    }

    /// 当前策略下发的 STUN 服务器列表快照；主线程取走它配置 `RtcEngine`
    pub fn stun_servers(&self) -> Vec<StunServer> {
        self.read().policy.stuns.clone()
    }

    /// 更新策略时重建令牌桶，立即应用新的带宽配额。
    pub fn update_policy(&self, policy: UserPolicy) {
        let limiter = make_limiter(policy.rate_limit_kbps);
        *self.write() = PolicyState { policy, limiter };
    }

    /// 判断是否还能新增一条连接；达到上限时不允许再建立连接。
    pub fn check_connection_limit(&self, current_active_conns: u32) -> bool {
        let max_connections = self.read().policy.max_connections;
        // 当成「一条都不许连」。
        if max_connections == 0 {
            return true;
        }
        if current_active_conns >= max_connections {
            warn!(
                current_active_conns,
                max_connections, "连接数已达到策略上限"
            );
            false
        } else {
            true
        }
    }

    /// 消耗指定数量的字节令牌。请求超过桶容量时分块等待，避免永久无法通过。
    pub async fn consume_bytes(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        // 先把需要的值克隆出锁再 await，绝不持锁跨 await。
        let (limiter, rate_limit_kbps) = {
            let state = self.read();
            (state.limiter.clone(), state.policy.rate_limit_kbps)
        };
        let Some(limiter) = limiter else {
            if rate_limit_kbps == Some(0) {
                std::future::pending::<()>().await;
            }
            return;
        };

        let burst = limiter_quota(rate_limit_kbps.unwrap()).get() as usize;
        let mut remaining = bytes;
        while remaining > 0 {
            let chunk = remaining.min(burst);
            // 1 <= chunk <= burst <= u32::MAX，故不会超过 governor 的桶容量。
            let n = NonZeroU32::new(chunk as u32).expect("非空分块");
            limiter.until_n_ready(n).await.expect("分块不超过桶容量");
            remaining -= chunk;
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, PolicyState> {
        self.state.read().expect("策略锁中毒")
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, PolicyState> {
        self.state.write().expect("策略锁中毒")
    }
}

/// 1 kbps = 1000 bit/s = 125 byte/s。将秒内配额直接用作桶的最大突发量。
fn limiter_quota(kbps: u32) -> NonZeroU32 {
    // governor 的精度为纳秒：每秒超过 10^9 个令牌时无法表达更高的补充速率，
    let bytes_per_second = u64::from(kbps) * 125;
    NonZeroU32::new(bytes_per_second.min(1_000_000_000) as u32).expect("正带宽配额")
}

fn make_limiter(rate_limit_kbps: Option<u32>) -> Option<Arc<DefaultDirectRateLimiter>> {
    rate_limit_kbps.and_then(NonZeroU32::new).map(|kbps| {
        Arc::new(RateLimiter::direct(Quota::per_second(limiter_quota(
            kbps.get(),
        ))))
    })
}

/// 解析经信令中转拿到的策略应答（`GET /api/v1/policy` 的状态码与正文）。
pub fn parse_policy_response(status: u16, body: &str) -> UserPolicy {
    if !(200..300).contains(&status) {
        warn!(status, "策略服务返回错误，降级为 no_user");
        return no_user_policy();
    }
    match serde_json::from_str::<UserPolicy>(body) {
        Ok(mut policy) => {
            // 服务端返回空 stuns（老版本/显式清空）时回退全局默认：
            if policy.stuns.is_empty() {
                warn!("策略服务未下发 STUN 列表，回退全局默认");
                policy.stuns = common::default_stun_servers();
            }
            policy
        }
        Err(error) => {
            warn!(%error, "策略响应无法解析，降级为 no_user");
            no_user_policy()
        }
    }
}

fn no_user_policy() -> UserPolicy {
    UserPolicy {
        // 与服务端默认值保持一致（需求 #1）：no_user 100 连接；
        max_connections: 100,
        max_publish_ports: 1,
        // 兜底策略**不限速**。
        rate_limit_kbps: None,
        relays: vec![
            common::RelayServer {
                url: "turn:198.18.243.149:3478?transport=udp".into(),
                username: "taromesh_user".into(),
                credential: "taromesh_password".into(),
            },
            common::RelayServer {
                url: "turns:198.18.243.149:443?transport=tcp".into(),
                username: "taromesh_user".into(),
                credential: "taromesh_password".into(),
            },
        ],
        stuns: common::default_stun_servers(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;

    /// 正常应答：状态码 200 + JSON → 完整解析；STUN 列表随正文一起生效。
    #[test]
    fn parse_policy_response_reads_json() {
        let body = serde_json::to_string(&no_user_policy()).expect("序列化");
        let policy = parse_policy_response(200, &body);
        assert_eq!(policy.max_connections, 100);
        // 策略里的 STUN 列表必须随报文一起到达，主线程靠它配置探测。
        assert_eq!(policy.stuns, common::default_stun_servers());
    }

    /// 服务端没下发 stuns（老版本）或下发空列表时，解析出的策略也必须
    #[test]
    fn empty_stuns_from_server_falls_back_to_defaults() {
        let body = r#"{"max_connections":1,"max_publish_ports":1,"rate_limit_kbps":null,"relays":[],"stuns":[]}"#;
        let policy = parse_policy_response(200, body);
        assert_eq!(policy.stuns, common::default_stun_servers());
        let manager = PolicyManager::new(policy);
        assert!(!manager.stun_servers().is_empty());
    }

    /// 非 2xx / 无法解析的正文 / 传输失败一律降级为最严格的游客策略
    #[test]
    fn failed_responses_default_to_guest_policy() {
        for (status, body) in [
            (502u16, "无法连接 Web Server".to_owned()),
            (403u16, r#"{"success":false}"#.to_owned()),
            (200u16, "not-json".to_owned()),
        ] {
            let policy = parse_policy_response(status, &body);
            assert_eq!(
                policy.max_connections, 100,
                "status={status} 应降级游客策略"
            );
            // 兜底策略**不限速**：连不上策略服务等于「不限制」，而不是
            assert_eq!(
                policy.rate_limit_kbps, None,
                "兜底策略不得限速（512kbps = 64KB/s 会把降级变成不可用）"
            );
            assert_eq!(policy.relays.len(), 2);
            assert!(policy.relays[1].url.starts_with("turns:"));
        }
        let policy = parse_policy_response(502, "");
        assert_eq!(policy.relays.len(), 2);
        let manager = PolicyManager::new(policy);
        assert!(manager.check_connection_limit(99));
        assert!(!manager.check_connection_limit(100));
    }

    /// VIP 的 `max_connections = 0` 表示不限，而不是「一条都不许连」。
    #[test]
    fn zero_max_connections_means_unlimited() {
        let mut policy = no_user_policy();
        policy.max_connections = 0;
        let manager = PolicyManager::new(policy);
        assert!(manager.check_connection_limit(0));
        assert!(manager.check_connection_limit(10_000_000));
    }

    #[tokio::test]
    async fn limiter_waits_and_policy_can_change() {
        let mut policy = no_user_policy();
        policy.rate_limit_kbps = Some(1); // 125 bytes/s
        let manager = PolicyManager::new(policy);
        manager.consume_bytes(125).await;
        assert!(
            timeout(Duration::from_millis(2), manager.consume_bytes(125))
                .await
                .is_err()
        );

        let mut vip = no_user_policy();
        vip.rate_limit_kbps = None;
        manager.update_policy(vip);
        timeout(Duration::from_millis(50), manager.consume_bytes(1_000_000))
            .await
            .expect("VIP 无带宽限制");
    }
}
