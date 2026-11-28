use crate::error::{CoreError, Result};
use crate::models::ProxyConfig;
use crate::protocol::header_inspector::{parse_metadata, ResourceMetadata};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, RANGE};
use reqwest::{Proxy, Response};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

const INITIAL_H2_STREAM_WINDOW: u32 = 4 * 1024 * 1024;
const INITIAL_H2_CONN_WINDOW: u32 = 4 * 1024 * 1024;
const H2_MAX_FRAME_SIZE: u32 = 64 * 1024;
pub const PROXY_OVERRIDE_HEADER: &str = "x-idm-proxy-override";

static GLOBAL_PROXY: OnceLock<RwLock<ProxyConfig>> = OnceLock::new();
static GLOBAL_PROXY_CLIENT: OnceLock<RwLock<Option<reqwest::Client>>> = OnceLock::new();

pub fn set_global_proxy_config(proxy: ProxyConfig) {
    let cfg_lock = GLOBAL_PROXY.get_or_init(|| RwLock::new(ProxyConfig::None));
    if let Ok(mut guard) = cfg_lock.write() {
        *guard = proxy.clone();
    }
    let client_lock = GLOBAL_PROXY_CLIENT.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = client_lock.write() {
        *guard = match proxy {
            ProxyConfig::None => None,
            ref p => build_reqwest_client(Some(p)).ok(),
        };
    }
}

pub fn build_reqwest_client(proxy_cfg: Option<&ProxyConfig>) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .tcp_nodelay(true)
        .tcp_keepalive(Some(Duration::from_secs(30)))
        .pool_max_idle_per_host(64)
        .pool_idle_timeout(Some(Duration::from_secs(90)))
        .http2_adaptive_window(true)
        .http2_initial_stream_window_size(INITIAL_H2_STREAM_WINDOW)
        .http2_initial_connection_window_size(INITIAL_H2_CONN_WINDOW)
        .http2_max_frame_size(H2_MAX_FRAME_SIZE)
        .connect_timeout(Duration::from_secs(15))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) IDM-Core/0.1");

    if let Some(cfg) = proxy_cfg {
        builder = builder.no_proxy();
        if let Some(url) = cfg.to_proxy_url() {
            let mut proxy = Proxy::all(&url)?;
            if let Some((user, pass)) = cfg.credentials() {
                proxy = proxy.basic_auth(user, pass);
            }
            builder = builder.proxy(proxy);
        }
    }
    Ok(builder.build()?)
}

pub struct HttpClient {
    pub inner: reqwest::Client,
}

impl HttpClient {
    pub fn new() -> Result<Self> {
        Ok(Self {
            inner: build_reqwest_client(None)?,
        })
    }

    pub fn with_proxy(proxy: &ProxyConfig) -> Result<Self> {
        Ok(Self {
            inner: build_reqwest_client(Some(proxy))?,
        })
    }

    fn resolve_client(&self, headers: &HashMap<String, String>) -> Result<reqwest::Client> {
        if let Some(raw_override) = headers.get(PROXY_OVERRIDE_HEADER) {
            if let Ok(cfg) = serde_json::from_str::<ProxyConfig>(raw_override) {
                return build_reqwest_client(Some(&cfg));
            }
        }
        if let Some(lock) = GLOBAL_PROXY_CLIENT.get() {
            if let Ok(guard) = lock.read() {
                if let Some(ref c) = *guard {
                    return Ok(c.clone());
                }
            }
        }
        Ok(self.inner.clone())
    }

    pub async fn probe(&self, url: &str, headers: &HashMap<String, String>) -> Result<ResourceMetadata> {
        let client = self.resolve_client(headers)?;
        if let Ok(head_resp) = client.head(url).headers(build_headers(headers)).send().await {
            let status = head_resp.status().as_u16();
            if head_resp.status().is_success() {
                let final_url = head_resp.url().to_string();
                let meta = parse_metadata(&final_url, head_resp.headers(), status);
                if meta.content_length.is_some() && meta.accepts_ranges {
                    return Ok(meta);
                }
            }
        }

        let mut req_headers = build_headers(headers);
        req_headers.insert(RANGE, HeaderValue::from_static("bytes=0-0"));
        let resp = client.get(url).headers(req_headers).send().await?;
        let status = resp.status().as_u16();
        if !resp.status().is_success() {
            return Err(CoreError::Protocol(format!("HTTP probe failed: {status}")));
        }
        let final_url = resp.url().to_string();
        Ok(parse_metadata(&final_url, resp.headers(), status))
    }

    pub async fn fetch_range(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
        start: u64,
        end: Option<u64>,
    ) -> Result<Response> {
        let client = self.resolve_client(headers)?;
        let mut req_headers = build_headers(headers);
        if start > 0 || end.is_some() {
            let range_val = match end {
                Some(e) => format!("bytes={start}-{e}"),
                None => format!("bytes={start}-"),
            };
            if let Ok(hv) = HeaderValue::from_str(&range_val) {
                req_headers.insert(RANGE, hv);
            }
        }
        let resp = client.get(url).headers(req_headers).send().await?;
        if !resp.status().is_success() {
            return Err(CoreError::Protocol(format!(
                "HTTP fetch failed with status {}",
                resp.status()
            )));
        }
        Ok(resp)
    }
}

fn build_headers(map: &HashMap<String, String>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (k, v) in map {
        if k.eq_ignore_ascii_case(PROXY_OVERRIDE_HEADER) {
            continue;
        }
        if let (Ok(name), Ok(val)) = (HeaderName::from_str(k), HeaderValue::from_str(v)) {
            headers.insert(name, val);
        }
    }
    headers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_proxy_url_and_credentials_construction() {
        assert_eq!(ProxyConfig::None.to_proxy_url(), None);

        let http_proxy = ProxyConfig::Http {
            host: "127.0.0.1".into(),
            port: 8080,
            username: Some("alice".into()),
            password: Some("secret".into()),
        };
        assert_eq!(
            http_proxy.to_proxy_url().as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(http_proxy.credentials(), Some(("alice", "secret")));
        assert!(build_reqwest_client(Some(&http_proxy)).is_ok());

        let socks_proxy = ProxyConfig::Socks5 {
            host: "10.0.0.1".into(),
            port: 1080,
            username: None,
            password: None,
        };
        assert_eq!(
            socks_proxy.to_proxy_url().as_deref(),
            Some("socks5h://10.0.0.1:1080")
        );
        assert_eq!(socks_proxy.credentials(), None);
        assert!(build_reqwest_client(Some(&socks_proxy)).is_ok());
    }
}
