//! certmagic 自动证书（ACME + DNS-01），供 HTTPS 与 TURN/TLS 共用。

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use appconfig::HttpConfig;
use certmagic::acme::transport::{HttpRequest, HttpResponse, Method, Transport};
use certmagic::solvers::dns::DnsOptions;
use rustls::ServerConfig;
use tracing::{info, warn};

use super::dnspod::DnspodProvider;

/// ACME 的 HTTP 传输：强制 HTTP/1.1 + 明确的连接/总超时。
#[derive(Debug)]
struct AcmeHttpTransport {
    client: reqwest::Client,
}

impl AcmeHttpTransport {
    fn new() -> Result<Self> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(8))
            // 单次请求 15s；配合 execute 里的 4 次重试，足以跨过
            .timeout(Duration::from_secs(15))
            .http1_only()
            // 强制 IPv4：部分网络到 Cloudflare 的 IPv6 会间歇性挂起，
            .local_address(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
            .user_agent("taromesh-clientd/0.1 ACME");
        for host in [
            "acme-v02.api.letsencrypt.org",
            "acme-staging-v02.api.letsencrypt.org",
        ] {
            if let Some(address) = resolve_ipv4(host) {
                builder = builder.resolve(host, address);
            }
        }
        let client = builder.build().context("创建 ACME HTTP 客户端失败")?;
        Ok(Self { client })
    }
}

/// 解析域名的 IPv4 地址（用于 ACME 客户端固定 IPv4）。
fn resolve_ipv4(host: &str) -> Option<std::net::SocketAddr> {
    use std::net::ToSocketAddrs;
    (host, 0)
        .to_socket_addrs()
        .ok()?
        .find(|address| address.is_ipv4())
}

#[async_trait::async_trait]
impl Transport for AcmeHttpTransport {
    async fn execute(&self, req: HttpRequest) -> certmagic::Result<HttpResponse> {
        let method = match req.method {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
        };
        // 大陆网络到 LE/Cloudflare 偶发连接超时；ACME 的 GET / POST-as-GET /
        const MAX_ATTEMPTS: u32 = 4;
        let mut last_error: Option<reqwest::Error> = None;
        let mut response = None;
        for attempt in 1..=MAX_ATTEMPTS {
            let mut builder = self.client.request(method.clone(), &req.url);
            if let Some(body) = &req.body {
                builder = builder.body(body.clone());
            }
            if let Some(content_type) = &req.content_type {
                builder = builder.header("Content-Type", content_type);
            }
            if let Some(accept) = &req.accept {
                builder = builder.header("Accept", accept);
            }
            match builder.send().await {
                Ok(value) => {
                    response = Some(value);
                    break;
                }
                Err(error) => {
                    let retryable = error.is_timeout() || error.is_connect();
                    last_error = Some(error);
                    if !retryable || attempt == MAX_ATTEMPTS {
                        break;
                    }
                    tracing::warn!(
                        url = %req.url,
                        attempt,
                        error = %last_error.as_ref().map(|e| e.to_string()).unwrap_or_default(),
                        "ACME HTTP 请求超时/连接失败，重试"
                    );
                    tokio::time::sleep(Duration::from_millis(400 * u64::from(attempt))).await;
                }
            }
        }
        let Some(response) = response else {
            let error = last_error
                .map(|error| format!("{error:?}"))
                .unwrap_or_else(|| "未知错误".to_owned());
            return Err(certmagic::Error::Internal(format!(
                "ACME HTTP 请求失败 {}: {error}",
                req.url
            )));
        };
        let status = response.status().as_u16();
        let mut headers = std::collections::HashMap::new();
        for (name, value) in response.headers() {
            if let Ok(value) = value.to_str() {
                headers.insert(name.as_str().to_ascii_lowercase(), value.to_owned());
            }
        }
        let body = response
            .bytes()
            .await
            .map_err(|error| {
                certmagic::Error::Internal(format!("读取 ACME 应答失败 {}: {error:?}", req.url))
            })?
            .to_vec();
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

/// 单次申请两个域名（根域 + 泛域名）的总预算。
const OBTAIN_TIMEOUT: Duration = Duration::from_secs(300);

/// 解析 acme_extra_domains：逗号/空白分隔、小写、去首尾点、去重，
/// 并剔除空项、根域本身与已经由泛域名覆盖的通配符。
fn parse_extra_domains(raw: &str, base_domain: &str) -> Vec<String> {
    let wildcard = format!("*.{base_domain}");
    let mut domains = Vec::new();
    for item in raw.split(|ch: char| ch == ',' || ch.is_whitespace()) {
        let name = item.trim().trim_matches('.').to_ascii_lowercase();
        if name.is_empty() || name == base_domain || name == wildcard || domains.contains(&name) {
            continue;
        }
        domains.push(name);
    }
    domains
}

/// 构建自动证书的 rustls 服务端配置。
pub async fn build_tls_config(http: &HttpConfig, base_domain: &str) -> Result<Arc<ServerConfig>> {
    let base_domain = base_domain.trim().trim_matches('.').to_ascii_lowercase();
    if base_domain.is_empty() {
        anyhow::bail!("[Http] cert_mode=auto 需要先配置 base_domain");
    }
    if !http.dns_provider.trim().eq_ignore_ascii_case("dnspod") {
        anyhow::bail!(
            "[Http] dns_provider={} 暂不支持；目前只实现 dnspod",
            http.dns_provider
        );
    }
    let provider = DnspodProvider::new(&http.dnspod_secret_id, &http.dnspod_secret_key)
        .map_err(|error| anyhow::anyhow!("{error}"))?;

    let mut issuer = certmagic::AcmeIssuer::lets_encrypt();
    issuer.test_ca = None;
    match http.acme_ca.trim() {
        "" | "production" | "prod" | "letsencrypt" => {
            issuer.ca = certmagic::LETS_ENCRYPT_PRODUCTION_CA.to_owned();
        }
        "staging" | "test" => {
            issuer.ca = certmagic::LETS_ENCRYPT_STAGING_CA.to_owned();
        }
        url if url.starts_with("http://") || url.starts_with("https://") => {
            issuer.ca = url.to_owned();
        }
        other => anyhow::bail!("[Http] acme_ca={other} 不是合法目录（staging 或完整 URL）"),
    }
    if !http.acme_email.trim().is_empty() {
        issuer.email = Some(http.acme_email.trim().to_owned());
    }
    issuer.dns_provider = Some(Arc::new(provider));
    issuer.dns_options = DnsOptions {
        ttl: 600,
        // DNSPod 的权威节点传播由 DnspodProvider::append_txt 主动轮询。
        // 不写死 override_domain：基础域名可能是子域名（bj.example.com），
        // 额外域名也可能位于上级域（ws.example.com），由 certmagic 按 SOA
        // 查出真实托管区，DNSPod 才能把 TXT 写进正确的 Domain。
        propagation_delay: Duration::ZERO,
        propagation_timeout: Some(Duration::ZERO),
        propagation_interval: Duration::from_secs(5),
        override_domain: None,
        resolvers: Vec::new(),
    };
    // 泛域名只能走 DNS-01；显式关闭其它挑战，避免 CA 选择到本机不可达的
    issuer.disable_http_challenge = true;
    issuer.disable_tls_alpn_challenge = true;
    // DNS-01 的权威节点轮询最多等 60s，90s 的总预算偏紧；放宽到 180s。
    issuer.cert_obtain_timeout = Duration::from_secs(180);
    issuer.transport = Some(Arc::new(AcmeHttpTransport::new()?) as Arc<dyn Transport>);

    // 无 SNI（用 IP 直连 TURN/TLS）时回落到 TURN 主机名：它一定被泛域名
    let turn_host = {
        let turn_sni = http.turn_sni.trim().trim_end_matches('.');
        if turn_sni.is_empty() {
            base_domain.clone()
        } else if turn_sni.contains('.') {
            turn_sni.to_owned()
        } else {
            format!("{turn_sni}.{base_domain}")
        }
    };
    let cert_dir = if http.acme_cert_dir.trim().is_empty() {
        "certs/acme"
    } else {
        http.acme_cert_dir.trim()
    };
    let ca_label = issuer.ca.clone();
    let storage = certmagic::storage::FileStorage::new(cert_dir);
    let options = certmagic::ConfigOptions {
        issuers: vec![Arc::new(issuer)],
        storage: Some(storage as Arc<dyn certmagic::storage::Storage>),
        // 无 SNI 的客户端（例如用 IP 连接 TURN/TLS）回落到 TURN 主机名
        default_server_name: turn_host.clone(),
        fallback_server_name: turn_host,
        ..Default::default()
    };
    let cache = certmagic::Cache::new(certmagic::CacheOptions::default())
        .context("创建 certmagic 缓存失败")?;
    let config = certmagic::Config::new(cache, options).context("创建 certmagic 配置失败")?;
    let ct = tokio_util::sync::CancellationToken::new();

    info!(
        %base_domain,
        cert_dir,
        ca = %ca_label,
        "开始通过 DNS-01 申请泛域名证书（首次可能需要几十秒）"
    );
    // 先申请泛域名（发布域名与 turn.<base> 都靠它），再补根域证书与
    // 额外域名（例如绑定到本节点的自定义 WSS 域名）证书。
    let wildcard = format!("*.{base_domain}");
    let extra_domains = parse_extra_domains(&http.acme_extra_domains, &base_domain);
    let obtain = async {
        config
            .manage_sync(&ct, std::slice::from_ref(&wildcard))
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        if let Err(error) = config
            .manage_sync(&ct, std::slice::from_ref(&base_domain))
            .await
        {
            warn!(%base_domain, %error, "根域证书申请失败（泛域名证书仍可用）");
        }
        for name in &extra_domains {
            config
                .manage_sync(&ct, std::slice::from_ref(name))
                .await
                .map_err(|error| anyhow::anyhow!("申请附加域名 {name} 证书失败: {error}"))?;
            info!(domain = %name, "附加域名证书已就绪（certmagic）");
        }
        Ok::<(), anyhow::Error>(())
    };
    tokio::time::timeout(OBTAIN_TIMEOUT, obtain)
        .await
        .map_err(|_| {
            anyhow::anyhow!("申请证书超时（{OBTAIN_TIMEOUT:?}）：请检查 DNSPod 凭据权限与 DNS 解析")
        })?
        .with_context(|| format!("申请 {wildcard} 证书失败"))?;
    info!(%wildcard, base_domain = %base_domain, cert_dir, "自动证书已就绪（certmagic）");

    let mut tls = config.tls_config().context("构建 certmagic TLS 配置失败")?;
    // 只支持 HTTP/1.1：不要让 ALPN 协商出 h2。
    tls.alpn_protocols.clear();
    Ok(Arc::new(tls))
}

#[cfg(test)]
mod tests {
    use super::*;
    use appconfig::HttpConfig;

    #[tokio::test]
    async fn auto_cert_rejects_missing_domain_and_unknown_provider() {
        let mut http = HttpConfig::default();
        http.cert_mode = "auto".to_owned();
        let error = build_tls_config(&http, "")
            .await
            .expect_err("空 base_domain 必须报错");
        assert!(error.to_string().contains("base_domain"), "{error}");

        http.dns_provider = "cloudflare".to_owned();
        let error = build_tls_config(&http, "example.com")
            .await
            .expect_err("未实现的 DNS 提供商必须报错");
        assert!(error.to_string().contains("dnspod"), "{error}");
    }

    #[tokio::test]
    async fn auto_cert_rejects_blank_credentials_before_network() {
        let mut http = HttpConfig::default();
        http.cert_mode = "auto".to_owned();
        http.dns_provider = "dnspod".to_owned();
        let error = build_tls_config(&http, "example.com")
            .await
            .expect_err("空凭据必须尽早失败");
        assert!(error.to_string().contains("SecretId"), "{error}");
    }

    /// 额外域名：分隔符/大小写/尾点归一化，去重，空项与已被泛域名覆盖的项剔除。
    #[test]
    fn extra_acme_domains_are_normalized_and_deduplicated() {
        assert_eq!(
            parse_extra_domains(
                " WS.Example.COM. ,, ws.example.com\napi.example.com\t.API.example.com ",
                "bj.example.com"
            ),
            vec!["ws.example.com".to_owned(), "api.example.com".to_owned()]
        );
        assert!(parse_extra_domains("", "bj.example.com").is_empty());
        assert!(parse_extra_domains(
            "bj.example.com, *.bj.example.com, , . ",
            "bj.example.com"
        )
        .is_empty());
        for raw in [
            "ws.example.com",
            " ws.example.com ",
            "WS.EXAMPLE.COM.",
            "ws.example.com,ws.example.com",
        ] {
            let parsed = parse_extra_domains(raw, "bj.example.com");
            assert_eq!(parsed, vec!["ws.example.com".to_owned()], "raw={raw:?}");
        }
    }

    /// 真实走一遍 DNS-01 签发（默认忽略，使用 Let's Encrypt staging，避免
    #[tokio::test]
    #[ignore = "会真实创建 DNS 记录并向 Let's Encrypt staging 申请证书"]
    async fn live_issue_staging_wildcard() {
        let filter =
            std::env::var("TAROMESH_TEST_LOG").unwrap_or_else(|_| "certmagic=debug".to_owned());
        let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
        let mut http = HttpConfig::default();
        http.cert_mode = "auto".to_owned();
        http.dns_provider = "dnspod".to_owned();
        http.dnspod_secret_id = std::env::var("TAROMESH_DNSPOD_SECRET_ID").expect("设置 SecretId");
        http.dnspod_secret_key =
            std::env::var("TAROMESH_DNSPOD_SECRET_KEY").expect("设置 SecretKey");
        // 默认 staging；设 TAROMESH_ACME_CA=production（或完整 URL）可测生产。
        http.acme_ca = std::env::var("TAROMESH_ACME_CA").unwrap_or_else(|_| "staging".to_owned());
        http.turn_sni = "turn".to_owned();
        let domain = std::env::var("TAROMESH_DNSPOD_DOMAIN").expect("设置域名");
        let cert_dir =
            std::env::temp_dir().join(format!("taromesh-acme-live-{}", std::process::id()));
        http.acme_cert_dir = cert_dir.to_string_lossy().into_owned();
        let result = build_tls_config(&http, &domain).await;
        let _ = std::fs::remove_dir_all(&cert_dir);
        result.expect("staging 泛域名证书签发失败");
    }
}
