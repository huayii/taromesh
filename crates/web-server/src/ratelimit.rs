//! 进程内固定窗口限流（控制面滥用防护）。

use std::{collections::HashMap, sync::Mutex};

use axum::{
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};

/// 默认窗口长度：1 分钟。
pub const WINDOW_SECS: i64 = 60;

/// 单 key 的固定窗口计数。
#[derive(Debug, Clone, Copy)]
struct Window {
    start: i64,
    count: u32,
}

/// 固定窗口限流器：`per_window` 次 / `window_secs` 秒 / key。
#[derive(Debug)]
pub struct RateLimiter {
    limit: u32,
    window_secs: i64,
    buckets: Mutex<HashMap<String, Window>>,
}

impl RateLimiter {
    /// 每分钟 `limit` 次。
    pub fn per_minute(limit: u32) -> Self {
        Self::new(limit, WINDOW_SECS)
    }

    /// 每 `window_secs` 秒 `limit` 次（`limit == 0` 视作不限制）。
    pub fn new(limit: u32, window_secs: i64) -> Self {
        Self {
            limit,
            window_secs: window_secs.max(1),
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// 尝试消费一次配额。
    pub fn check(&self, key: &str, now: i64) -> Option<i64> {
        if self.limit == 0 {
            return None;
        }
        let mut buckets = match self.buckets.lock() {
            Ok(buckets) => buckets,
            // 锁毒化时宁可放行（限流不该因为另一个线程 panic 把服务锁死）。
            Err(_) => return None,
        };
        // 惰性清理：只在明显膨胀时做，摊销到多次调用上。
        if buckets.len() > 4096 {
            let window_secs = self.window_secs;
            buckets.retain(|_, window| now.saturating_sub(window.start) < window_secs * 5);
        }
        let window = buckets.entry(key.to_owned()).or_insert(Window {
            start: now,
            count: 0,
        });
        if now.saturating_sub(window.start) >= self.window_secs {
            *window = Window {
                start: now,
                count: 0,
            };
        }
        if window.count >= self.limit {
            let elapsed = now.saturating_sub(window.start);
            return Some((self.window_secs - elapsed).max(1));
        }
        window.count = window.count.saturating_add(1);
        None
    }
}

/// 统一的 429 应答：JSON 说明 + `Retry-After` 头。
pub fn too_many_requests(retry_after_secs: i64) -> Response {
    let retry_after_secs = retry_after_secs.max(1);
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(serde_json::json!({
            "message": format!("请求过于频繁，请在 {retry_after_secs} 秒后再试"),
            "retry_after_secs": retry_after_secs,
        })),
    )
        .into_response();
    if let Ok(value) = HeaderValue::from_str(&retry_after_secs.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

/// 限流 key：已登录身份（Signal 注入的 `X-Peer-Id`）优先，否则按来源 IP。
pub fn caller_key(headers: &HeaderMap, connect: Option<std::net::SocketAddr>) -> String {
    let peer_id = headers
        .get("x-peer-id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 128);
    match peer_id {
        Some(peer_id) => format!("peer:{peer_id}"),
        None => format!("ip:{}", crate::audit::request_ip(headers, connect)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_limit_then_rejects_with_retry_after() {
        let limiter = RateLimiter::per_minute(2);
        let now = 1_700_000_000;
        assert_eq!(limiter.check("a", now), None);
        assert_eq!(limiter.check("a", now + 1), None);
        let retry = limiter.check("a", now + 2).expect("第三次必须被限流");
        assert!((1..=60).contains(&retry), "retry_after 应在窗口内: {retry}");
        // 另一个 key 不受影响。
        assert_eq!(limiter.check("b", now + 2), None);
    }

    #[test]
    fn window_resets_after_elapsed() {
        let limiter = RateLimiter::new(1, 10);
        assert_eq!(limiter.check("k", 100), None);
        assert!(limiter.check("k", 105).is_some());
        assert_eq!(limiter.check("k", 111), None, "跨过窗口后必须重新放行");
    }

    #[test]
    fn zero_limit_disables_throttling() {
        let limiter = RateLimiter::per_minute(0);
        for _ in 0..1000 {
            assert_eq!(limiter.check("k", 1), None);
        }
    }

    #[test]
    fn caller_key_prefers_peer_id_and_falls_back_to_ip() {
        let mut headers = HeaderMap::new();
        headers.insert("x-peer-id", "peer-1".parse().expect("header"));
        assert_eq!(
            caller_key(&headers, Some("10.0.0.1:1234".parse().expect("地址"))),
            "peer:peer-1"
        );

        let empty = HeaderMap::new();
        assert_eq!(
            caller_key(&empty, Some("10.0.0.2:1234".parse().expect("地址"))),
            "ip:10.0.0.2"
        );
        // 没有 ConnectInfo 时退回 X-Forwarded-For / x-real-ip；都没有就是空 IP。
        assert_eq!(caller_key(&empty, None), "ip:");
    }

    #[test]
    fn stale_buckets_are_pruned() {
        let limiter = RateLimiter::new(1, 10);
        // 塞满超过阈值的 key，再推进时间触发清理。
        for index in 0..4097 {
            limiter.check(&format!("k{index}"), 100);
        }
        let _ = limiter.check("fresh", 1000);
        let buckets = limiter.buckets.lock().expect("锁");
        assert!(
            buckets.len() < 4097,
            "过期 key 必须被清理，实际 {}",
            buckets.len()
        );
    }
}
