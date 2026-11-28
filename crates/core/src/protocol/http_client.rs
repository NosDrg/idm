use crate::error::{CoreError, Result};
use crate::protocol::header_inspector::{parse_metadata, ResourceMetadata};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, RANGE};
use reqwest::Response;
use std::collections::HashMap;
use std::str::FromStr;
use std::time::Duration;

pub struct HttpClient {
    pub inner: reqwest::Client,
}

impl HttpClient {
    pub fn new() -> Result<Self> {
        let inner = reqwest::Client::builder()
            .pool_max_idle_per_host(32)
            .tcp_keepalive(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(15))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) IDM-Core/0.1")
            .build()?;
        Ok(Self { inner })
    }

    pub async fn probe(&self, url: &str, headers: &HashMap<String, String>) -> Result<ResourceMetadata> {
        let mut req_headers = build_headers(headers);
        req_headers.insert(RANGE, HeaderValue::from_static("bytes=0-0"));

        let resp = self.inner.get(url).headers(req_headers).send().await?;
        if resp.status().is_success() {
            let final_url = resp.url().to_string();
            let status = resp.status().as_u16();
            return Ok(parse_metadata(&final_url, resp.headers(), status));
        }

        let head_resp = self
            .inner
            .head(url)
            .headers(build_headers(headers))
            .send()
            .await?;
        let status = head_resp.status().as_u16();
        if !head_resp.status().is_success() {
            return Err(CoreError::Protocol(format!("HTTP probe failed: {status}")));
        }
        let final_url = head_resp.url().to_string();
        Ok(parse_metadata(&final_url, head_resp.headers(), status))
    }

    pub async fn fetch_range(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
        start: u64,
        end: Option<u64>,
    ) -> Result<Response> {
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
        let resp = self.inner.get(url).headers(req_headers).send().await?;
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
        if let (Ok(name), Ok(val)) = (HeaderName::from_str(k), HeaderValue::from_str(v)) {
            headers.insert(name, val);
        }
    }
    headers
}
