//! reqwest 客户端封装：桌面浏览器 UA、统一的微信域请求头、简单重试。

use anyhow::{anyhow, Context, Result};
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, ACCEPT_LANGUAGE, REFERER, USER_AGENT};
use std::time::Duration;

pub const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

/// 构建通用客户端（浏览文章页用）。
pub fn build_client() -> Result<Client> {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(DESKTOP_UA));
    headers.insert(
        ACCEPT_LANGUAGE,
        HeaderValue::from_static("zh-CN,zh;q=0.9,en;q=0.8"),
    );
    Client::builder()
        .default_headers(headers)
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(15))
        .build()
        .context("构建 HTTP 客户端失败")
}

/// 构建平台接口客户端（带 Cookie 与平台 Referer）。
pub fn build_platform_client(cookie: &str) -> Result<Client> {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(DESKTOP_UA));
    headers.insert(REFERER, HeaderValue::from_static("https://mp.weixin.qq.com/"));
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/json, text/plain, */*"),
    );
    headers.insert(
        ACCEPT_LANGUAGE,
        HeaderValue::from_static("zh-CN,zh;q=0.9,en;q=0.8"),
    );
    headers.insert("X-Requested-With", HeaderValue::from_static("XMLHttpRequest"));
    if !cookie.trim().is_empty() {
        let hv = HeaderValue::from_str(cookie.trim())
            .map_err(|_| anyhow!("Cookie 字符串包含非法字符，请检查是否复制完整"))?;
        headers.insert(reqwest::header::COOKIE, hv);
    }
    Client::builder()
        .default_headers(headers)
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(15))
        .build()
        .context("构建 HTTP 客户端失败")
}

/// GET 文本内容，带一次自动重试。
pub fn get_text(client: &Client, url: &str) -> Result<String> {
    let mut last_err = None;
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(2));
        }
        match client.get(url).send().and_then(|r| r.error_for_status()) {
            Ok(resp) => match resp.text() {
                Ok(t) => return Ok(t),
                Err(e) => last_err = Some(anyhow!("读取响应失败：{e}")),
            },
            Err(e) => last_err = Some(anyhow!("请求失败：{e}")),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("请求失败")))
}

/// GET 二进制内容（下载图片用），带一次自动重试。
pub fn get_bytes(client: &Client, url: &str) -> Result<Vec<u8>> {
    let mut last_err = None;
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(2));
        }
        match client.get(url).send().and_then(|r| r.error_for_status()) {
            Ok(resp) => match resp.bytes() {
                Ok(b) => return Ok(b.to_vec()),
                Err(e) => last_err = Some(anyhow!("读取响应失败：{e}")),
            },
            Err(e) => last_err = Some(anyhow!("请求失败：{e}")),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("请求失败")))
}

/// GET 文本但不跟随重定向（用于从 Location 提取 token）。
pub fn get_no_redirect(client: &Client, url: &str) -> Result<reqwest::blocking::Response> {
    client.get(url).send().context("请求失败")
}
