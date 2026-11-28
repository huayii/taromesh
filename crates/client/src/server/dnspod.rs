//! DNSPod（腾讯云 API 3.0）DNS-01 记录管理。

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use certmagic::solvers::dns::DnsProvider;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

/// 腾讯云 API 端点（DNSPod 为全局服务，不需要 Region）。
const ENDPOINT: &str = "https://dnspod.tencentcloudapi.com/";
const HOST: &str = "dnspod.tencentcloudapi.com";
const SERVICE: &str = "dnspod";
const API_VERSION: &str = "2021-03-23";

/// DNSPod API 客户端。
pub struct DnspodProvider {
    secret_id: String,
    secret_key: String,
    client: reqwest::Client,
}

impl std::fmt::Debug for DnspodProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let hint: String = self.secret_id.chars().take(8).collect();
        f.debug_struct("DnspodProvider")
            .field("secret_id", &format!("{hint}…"))
            .finish_non_exhaustive()
    }
}

impl DnspodProvider {
    /// 创建客户端；凭据为空直接报错（不要等到尝试申请证书时才失败）。
    pub fn new(secret_id: &str, secret_key: &str) -> certmagic::Result<Self> {
        if secret_id.trim().is_empty() || secret_key.trim().is_empty() {
            return Err(certmagic::Error::Internal(
                "DNSPod 需要同时配置 SecretId 与 SecretKey".to_owned(),
            ));
        }
        // certmagic 的 ring feature 会启用 reqwest/rustls-no-provider；
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|error| {
                certmagic::Error::Internal(format!("创建 DNSPod HTTP 客户端失败: {error}"))
            })?;
        Ok(Self {
            secret_id: secret_id.trim().to_owned(),
            secret_key: secret_key.trim().to_owned(),
            client,
        })
    }

    /// 调一次腾讯云 API，返回 `Response` 对象。
    async fn call(&self, action: &str, payload: Value) -> certmagic::Result<Value> {
        let body = serde_json::to_string(&payload).map_err(|error| {
            certmagic::Error::Internal(format!("DNSPod 请求序列化失败: {error}"))
        })?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_secs())
            .unwrap_or(0);
        let date = utc_date(timestamp as i64);
        let content_type = "application/json; charset=utf-8";
        let canonical_headers = format!("content-type:{content_type}\nhost:{HOST}\n");
        let signed_headers = "content-type;host";
        let hashed_payload = hex(&sha256(body.as_bytes()));
        // TC3 的 CanonicalHeaders **自身以 \n 结尾**，规范还要求它后面再拼
        let canonical_request =
            format!("POST\n/\n\n{canonical_headers}\n{signed_headers}\n{hashed_payload}");
        let credential_scope = format!("{date}/{SERVICE}/tc3_request");
        let string_to_sign = format!(
            "TC3-HMAC-SHA256\n{timestamp}\n{credential_scope}\n{}",
            hex(&sha256(canonical_request.as_bytes()))
        );
        let secret_date = hmac_sha256(
            format!("TC3{}", self.secret_key).as_bytes(),
            date.as_bytes(),
        );
        let secret_service = hmac_sha256(&secret_date, SERVICE.as_bytes());
        let secret_signing = hmac_sha256(&secret_service, b"tc3_request");
        let signature = hex(&hmac_sha256(&secret_signing, string_to_sign.as_bytes()));
        let authorization = format!(
            "TC3-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.secret_id
        );

        let response = self
            .client
            .post(ENDPOINT)
            .header("Authorization", authorization)
            .header("Content-Type", content_type)
            .header("X-TC-Action", action)
            .header("X-TC-Version", API_VERSION)
            .header("X-TC-Timestamp", timestamp.to_string())
            .body(body)
            .send()
            .await
            .map_err(|error| {
                certmagic::Error::Internal(format!("DNSPod {action} 请求失败: {error}"))
            })?;
        let status = response.status();
        let text = response.text().await.map_err(|error| {
            certmagic::Error::Internal(format!("DNSPod {action} 读取应答失败: {error}"))
        })?;
        let value: Value = serde_json::from_str(&text).map_err(|error| {
            certmagic::Error::Internal(format!(
                "DNSPod {action} 应答不是合法 JSON（HTTP {status}）: {error}"
            ))
        })?;
        let Some(object) = value.get("Response") else {
            return Err(certmagic::Error::Internal(format!(
                "DNSPod {action} 应答缺少 Response: {text}"
            )));
        };
        if let Some(error) = object.get("Error") {
            let code = error
                .get("Code")
                .and_then(Value::as_str)
                .unwrap_or("Unknown");
            let message = error
                .get("Message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Err(certmagic::Error::Internal(format!(
                "DNSPod {action} 失败 [{code}]: {message}"
            )));
        }
        Ok(object.clone())
    }

    /// 找到同名同值的 TXT 记录 ID（用于幂等创建与删除）。
    async fn find_txt_records(
        &self,
        zone: &str,
        subdomain: &str,
        value: Option<&str>,
    ) -> certmagic::Result<Vec<(u64, String)>> {
        let response = match self
            .call(
                "DescribeRecordList",
                json!({
                    "Domain": zone,
                    "Subdomain": subdomain,
                    "RecordType": "TXT",
                    "Limit": 3000,
                    "Offset": 0,
                }),
            )
            .await
        {
            Ok(response) => response,
            // 没有记录时 DNSPod 返回 ResourceNotFound.NoDataOfRecord，而不是
            Err(certmagic::Error::Internal(message)) if message.contains("NoDataOfRecord") => {
                return Ok(Vec::new());
            }
            Err(error) => return Err(error),
        };
        let Some(records) = response.get("RecordList").and_then(Value::as_array) else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        for record in records {
            let Some(id) = record.get("RecordId").and_then(Value::as_u64) else {
                continue;
            };
            let record_value = record
                .get("Value")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim_matches('"')
                .to_owned();
            if value
                .map(|expected| expected.trim_matches('"') == record_value)
                .unwrap_or(true)
            {
                found.push((id, record_value));
            }
        }
        Ok(found)
    }

    async fn delete_record(&self, zone: &str, record_id: u64) -> certmagic::Result<()> {
        self.call(
            "DeleteRecord",
            json!({ "Domain": zone, "RecordId": record_id }),
        )
        .await
        .map(|_| ())
    }

    /// 等到 TXT 记录在 DNSPod 的多个权威节点上可见。
    async fn wait_for_authoritative(&self, name: &str, value: &str) {
        let servers = authoritative_servers().await;
        if servers.is_empty() {
            // 解析不到权威节点时退回固定等待，避免完全跳过传播。
            tokio::time::sleep(Duration::from_secs(30)).await;
            return;
        }
        // 只要多数节点中的 2 个看到即可放行：DNSPod 的 anycast 列表里
        let threshold = servers.len().min(2).max(1);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            // 并发查询：个别权威节点不可达时不能把整轮拖成串行超时。
            let mut tasks = tokio::task::JoinSet::new();
            for server in &servers {
                let server = server.clone();
                let name = name.to_owned();
                let value = value.to_owned();
                tasks.spawn(async move {
                    certmagic::dnsutil::txt_contains_with_resolvers(
                        &name,
                        &value,
                        std::slice::from_ref(&server),
                    )
                    .await
                });
            }
            let mut visible = 0usize;
            while let Some(result) = tasks.join_next().await {
                if matches!(result, Ok(Ok(true))) {
                    visible += 1;
                }
            }
            if visible >= threshold {
                tracing::debug!(
                    name,
                    servers = servers.len(),
                    visible,
                    "DNSPod 权威节点已看到 TXT 记录"
                );
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!(
                    name,
                    servers = servers.len(),
                    visible,
                    threshold,
                    "DNSPod 权威节点传播超时，交给 ACME 继续验证"
                );
                return;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }
}

/// DNSPod 权威 DNS 的 IPv4 地址（anycast，取前几个即可）。
async fn authoritative_servers() -> Vec<String> {
    let mut servers = Vec::new();
    for host in ["f1g1ns1.dnspod.net", "f1g1ns2.dnspod.net"] {
        let Ok(addrs) = tokio::net::lookup_host((host, 53)).await else {
            continue;
        };
        for addr in addrs {
            if addr.is_ipv4() {
                let value = addr.to_string();
                if !servers.contains(&value) {
                    servers.push(value);
                }
            }
        }
    }
    servers.truncate(6);
    servers
}

#[async_trait]
impl DnsProvider for DnspodProvider {
    async fn append_txt(
        &self,
        _ct: &CancellationToken,
        zone: &str,
        name: &str,
        value: &str,
        ttl: u32,
    ) -> certmagic::Result<()> {
        let zone = normalize(zone);
        let subdomain = record_subdomain(name, &zone);
        // 幂等：先删掉同名同值的旧记录（重试/上次残留）。
        for (record_id, _) in self
            .find_txt_records(&zone, &subdomain, Some(value))
            .await?
        {
            let _ = self.delete_record(&zone, record_id).await;
        }
        let created = match self
            .call(
                "CreateRecord",
                json!({
                    "Domain": zone,
                    "SubDomain": subdomain,
                    "RecordType": "TXT",
                    // 报 MissingParameter）；腾讯云中文账号的默认线路名就是
                    "RecordLine": "默认",
                    "Value": value,
                    // DNSPod 免费版 TXT 最小 TTL 为 600。
                    "TTL": ttl.max(600),
                }),
            )
            .await
        {
            Ok(_) => Ok(()),
            // 并发重试时记录可能已经存在；值相同即可认为发布成功。
            Err(certmagic::Error::Internal(message)) if message.contains("RecordExist") => Ok(()),
            Err(error) => Err(error),
        };
        created?;
        self.wait_for_authoritative(name, value).await;
        Ok(())
    }

    async fn delete_txt(
        &self,
        _ct: &CancellationToken,
        zone: &str,
        name: &str,
        value: &str,
    ) -> certmagic::Result<()> {
        let zone = normalize(zone);
        let subdomain = record_subdomain(name, &zone);
        for (record_id, _) in self
            .find_txt_records(&zone, &subdomain, Some(value))
            .await?
        {
            // 删除失败（例如已被 CA 清理）不应阻塞后续申请。
            let _ = self.delete_record(&zone, record_id).await;
        }
        Ok(())
    }
}

fn normalize(value: &str) -> String {
    value.trim().trim_matches('.').to_ascii_lowercase()
}

/// `_acme-challenge.turn.rvpy.nl` + zone `rvpy.nl` → `_acme-challenge.turn`。
fn record_subdomain(name: &str, zone: &str) -> String {
    let name = normalize(name);
    let zone = normalize(zone);
    if name == zone {
        return "@".to_owned();
    }
    match name.strip_suffix(&zone) {
        Some(rest) => {
            let rest = rest.trim_matches('.').to_owned();
            if rest.is_empty() {
                "@".to_owned()
            } else {
                rest
            }
        }
        None => name,
    }
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let digest = ring::digest::digest(&ring::digest::SHA256, data);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    out
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key);
    let tag = ring::hmac::sign(&key, data);
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Unix 秒 → `YYYY-MM-DD`（UTC，TC3 的日期范围）。
fn utc_date(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    // Howard Hinnant 的 civil_from_days。
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::{record_subdomain, utc_date};

    #[test]
    fn subdomain_is_relative_to_zone() {
        assert_eq!(
            record_subdomain("_acme-challenge.rvpy.nl", "rvpy.nl"),
            "_acme-challenge"
        );
        assert_eq!(
            record_subdomain("_acme-challenge.turn.rvpy.nl", "rvpy.nl"),
            "_acme-challenge.turn"
        );
        assert_eq!(record_subdomain("rvpy.nl", "rvpy.nl"), "@");
        assert_eq!(
            record_subdomain("_acme-challenge.other.example", "rvpy.nl"),
            "_acme-challenge.other.example"
        );
    }

    #[test]
    fn utc_date_matches_known_timestamps() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(1_700_000_000), "2023-11-14");
        assert_eq!(utc_date(1_767_139_200), "2025-12-31");
        assert_eq!(utc_date(1_767_225_600), "2026-01-01");
    }

    /// 空凭据必须尽早失败，而不是等申请证书时才报网络错误。
    #[test]
    fn empty_credentials_are_rejected() {
        assert!(super::DnspodProvider::new("", "x").is_err());
        assert!(super::DnspodProvider::new("x", " ").is_err());
    }

    /// 真实创建/删除 TXT 记录（默认忽略）：
    #[tokio::test]
    #[ignore = "会真实创建/删除 DNSPod TXT 记录"]
    async fn dnspod_append_and_delete_txt() {
        use certmagic::solvers::dns::DnsProvider;
        let secret_id = std::env::var("TAROMESH_DNSPOD_SECRET_ID").expect("设置 SecretId");
        let secret_key = std::env::var("TAROMESH_DNSPOD_SECRET_KEY").expect("设置 SecretKey");
        let domain = std::env::var("TAROMESH_DNSPOD_DOMAIN").expect("设置域名");
        let provider = super::DnspodProvider::new(&secret_id, &secret_key).expect("客户端");
        let ct = tokio_util::sync::CancellationToken::new();
        let name = format!("_acme-challenge-test.{domain}");
        let value = format!(
            "taromesh-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_secs())
                .unwrap_or(0)
        );
        provider
            .append_txt(&ct, &domain, &name, &value, 600)
            .await
            .expect("创建 TXT 记录");
        let subdomain = super::record_subdomain(&name, &domain);
        let records = provider
            .find_txt_records(&domain, &subdomain, Some(&value))
            .await
            .expect("查询 TXT 记录");
        println!("created subdomain={subdomain} value={value} records={records:?}");
        assert!(!records.is_empty(), "创建后应能查到 TXT 记录");
        if let Ok(seconds) = std::env::var("TAROMESH_DNSPOD_HOLD_SECONDS") {
            if let Ok(seconds) = seconds.parse::<u64>() {
                println!("holding record for {seconds}s ...");
                tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
            }
        }
        provider
            .delete_txt(&ct, &domain, &name, &value)
            .await
            .expect("删除 TXT 记录");
        let records = provider
            .find_txt_records(&domain, &subdomain, Some(&value))
            .await
            .expect("删除后查询");
        assert!(records.is_empty(), "删除后不应再查到 TXT 记录");
    }

    /// 真实 DNSPod 连通性/权限检查（默认忽略）：
    #[tokio::test]
    #[ignore = "需要真实 DNSPod 凭据与 CAM 权限"]
    async fn dnspod_credentials_can_describe_domain() {
        let secret_id = std::env::var("TAROMESH_DNSPOD_SECRET_ID").expect("设置 SecretId");
        let secret_key = std::env::var("TAROMESH_DNSPOD_SECRET_KEY").expect("设置 SecretKey");
        let domain = std::env::var("TAROMESH_DNSPOD_DOMAIN").expect("设置域名");
        let provider = super::DnspodProvider::new(&secret_id, &secret_key).expect("客户端");
        let response = provider
            .call("DescribeDomain", serde_json::json!({ "Domain": domain }))
            .await
            .expect("DescribeDomain 应成功（否则多半是 CAM 权限不足）");
        assert!(
            response.get("DomainInfo").is_some(),
            "应答缺少 DomainInfo: {response}"
        );
    }
}
