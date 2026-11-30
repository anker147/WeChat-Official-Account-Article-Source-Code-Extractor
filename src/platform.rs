//! mp.weixin.qq.com 公众号管理平台接口（非官方，浏览器同源接口）：
//! token 获取、按名称搜索公众号、按时间范围分页拉取文章列表。
//!
//! 使用前提：在浏览器中登录任意公众号管理平台（如学校的），把 Cookie 提供给工具。
//! 接口限频时自动退避重试。

use anyhow::{anyhow, bail, Context, Result};
use rand::Rng;
use regex::Regex;
use serde_json::Value;
use std::time::Duration;

/// 搜索到的公众号。
#[derive(Debug, Clone)]
pub struct BizAccount {
    pub fakeid: String,
    pub nickname: String,
    pub signature: String,
    pub round_head_img: String,
}

/// 文章元信息。
#[derive(Debug, Clone)]
pub struct ArticleMeta {
    pub title: String,
    pub link: String,
    pub create_time: i64,
}

/// 从登录后的平台首页 URL / 302 跳转中提取 token。
pub fn extract_token_from_url(url: &str) -> Option<String> {
    let re = Regex::new(r"[?&]token=(\d+)").unwrap();
    re.captures(url).map(|c| c[1].to_string())
}

/// 用已登录 Cookie 获取平台 token：GET mp.weixin.qq.com 并跟随跳转，
/// 登录有效时最终 URL 会带 token 参数。
pub fn fetch_token(client: &reqwest::blocking::Client) -> Result<String> {
    let resp = client
        .get("https://mp.weixin.qq.com/")
        .send()
        .context("访问 mp.weixin.qq.com 失败")?;
    let final_url = resp.url().to_string();
    if let Some(token) = extract_token_from_url(&final_url) {
        return Ok(token);
    }
    Err(anyhow!(
        "未能获取平台 token，登录凭证可能已失效。请在\"设置\"中重新登录获取 Cookie。"
    ))
}

fn base_resp_err(v: &Value) -> Option<(i64, String)> {
    let ret = v["base_resp"]["ret"].as_i64()?;
    let msg = v["base_resp"]["err_msg"]
        .as_str()
        .unwrap_or("unknown")
        .to_string();
    Some((ret, msg))
}

/// 按名称/微信号搜索公众号。
pub fn search_biz(
    client: &reqwest::blocking::Client,
    token: &str,
    query: &str,
) -> Result<Vec<BizAccount>> {
    let text = client
        .get("https://mp.weixin.qq.com/cgi-bin/searchbiz")
        .query(&[
            ("action", "search_biz"),
            ("begin", "0"),
            ("count", "5"),
            ("query", query),
            ("token", token),
            ("lang", "zh_CN"),
            ("f", "json"),
            ("ajax", "1"),
        ])
        .send()
        .context("请求 searchbiz 接口失败")?
        .text()
        .context("读取 searchbiz 响应失败")?;

    let v: Value = serde_json::from_str(&text).context("searchbiz 返回的不是合法 JSON")?;
    if let Some((ret, msg)) = base_resp_err(&v) {
        if ret != 0 {
            bail!("搜索公众号失败：ret={ret}，err={msg}（{}）", frequ_hint(ret));
        }
    }
    let mut out = Vec::new();
    if let Some(list) = v["list"].as_array() {
        for it in list {
            out.push(BizAccount {
                fakeid: it["fakeid"].as_str().unwrap_or_default().to_string(),
                nickname: it["nickname"].as_str().unwrap_or_default().to_string(),
                signature: it["signature"].as_str().unwrap_or_default().to_string(),
                round_head_img: it["round_head_img"].as_str().unwrap_or_default().to_string(),
            });
        }
    }
    if out.is_empty() {
        bail!("未搜索到该公众号，请确认名称/微信号，或登录凭证是否有效");
    }
    Ok(out)
}

fn frequ_hint(ret: i64) -> String {
    match ret {
        200013 | 200002 => "接口限频，请稍后再试".to_string(),
        61451 | 61452 => "token/Cookie 已过期，请重新登录".to_string(),
        _ => "请检查登录凭证".to_string(),
    }
}

/// 简单的 HTML 实体还原。
fn unescape_html(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

fn random_delay(min_ms: u64, max_ms: u64) {
    let ms = if max_ms > min_ms {
        rand::thread_rng().gen_range(min_ms..=max_ms)
    } else {
        min_ms
    };
    std::thread::sleep(Duration::from_millis(ms));
}

/// 按时间范围分页拉取公众号文章列表（时间范围按发布时间，闭区间，单位秒）。
/// `log` 用于向 GUI 汇报进度。
#[allow(clippy::too_many_arguments)]
/// 当前登录的公众号账号（平台后台首页可取到）。
#[derive(Debug, Clone)]
pub struct OwnAccount {
    /// 账号的 user_name（形如 gh_xxxxxxxx），即"自己的 fakeid"
    pub user_name: String,
    /// 账号昵称
    pub nick_name: String,
}

/// 获取当前登录账号自己的身份。
/// 微信已限制 appmsg 接口只能查询登录账号自己的文章，因此必须用这里的 user_name 拉列表。
pub fn fetch_own_account(
    client: &reqwest::blocking::Client,
    token: &str,
) -> Result<OwnAccount> {
    let url = format!(
        "https://mp.weixin.qq.com/cgi-bin/home?t=home&token={token}&lang=zh_CN"
    );
    let html = crate::net::get_text(client, &url).context("获取后台首页失败")?;

    let re_user = Regex::new(r#"user_name["']?\s*[:=]\s*["']([A-Za-z0-9_\-]+)["']"#).unwrap();
    let re_nick = Regex::new(r#"nick_name["']?\s*[:=]\s*["']([^"']{1,120})["']"#).unwrap();

    let user_name = re_user
        .captures(&html)
        .map(|c| c[1].to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow!(
                "未能识别当前登录账号（登录可能已过期）。请在设置页重新登录后再试。"
            )
        })?;

    let nick_name = re_nick
        .captures(&html)
        .map(|c| c[1].to_string())
        .map(|s| decode_js_escapes(&s))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| user_name.clone());

    Ok(OwnAccount {
        user_name,
        nick_name,
    })
}

/// 解码 JS/HTML 中的转义（\uXXXX、\xXX、&quot; 等），用于昵称还原。
fn decode_js_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            match chars[i + 1] {
                'u' if i + 5 < chars.len() => {
                    let hex: String = chars[i + 2..i + 6].iter().collect();
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                            i += 6;
                            continue;
                        }
                    }
                    out.push(c);
                    i += 1;
                }
                'x' if i + 3 < chars.len() => {
                    let hex: String = chars[i + 2..i + 4].iter().collect();
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                            i += 4;
                            continue;
                        }
                    }
                    out.push(c);
                    i += 1;
                }
                other => {
                    out.push(other);
                    i += 2;
                }
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out.replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&#39;", "'")
}

/// 轻量会话校验：用自己的 fakeid 发一次 count=1 的列表请求（响应仅几 KB）。
/// - ret=0：会话有效
/// - ret=200013：被限频，但会话有效
/// - 200002/200003/61451/61452：会话失效
pub fn quick_check_session(
    client: &reqwest::blocking::Client,
    token: &str,
    own_user_name: &str,
) -> Result<bool> {
    let text = client
        .get("https://mp.weixin.qq.com/cgi-bin/appmsg")
        .query(&[
            ("action", "list_ex".to_string()),
            ("begin", "0".to_string()),
            ("count", "1".to_string()),
            ("fakeid", own_user_name.to_string()),
            ("type", "9".to_string()),
            ("query", String::new()),
            ("token", token.to_string()),
            ("lang", "zh_CN".to_string()),
            ("f", "json".to_string()),
            ("ajax", "1".to_string()),
        ])
        .send()
        .context("会话校验请求失败")?
        .text()
        .context("读取会话校验响应失败")?;
    let v: Value = serde_json::from_str(&text).context("会话校验响应不是 JSON")?;
    let ret = v["base_resp"]["ret"].as_i64().unwrap_or(-1);
    Ok(matches!(ret, 0 | 200013))
}

pub fn list_articles(
    client: &reqwest::blocking::Client,
    token: &str,
    fakeid: &str,
    start_ts: i64,
    end_ts: i64,
    delay_min_ms: u64,
    delay_max_ms: u64,
    log: &dyn Fn(String),
    on_limited: &dyn Fn(),
) -> Result<Vec<ArticleMeta>> {
    let mut out = Vec::new();
    // 该账号文章的实际时间范围（用于 0 篇时给出可操作提示）
    let mut seen_newest: Option<i64> = None;
    let mut seen_oldest: Option<i64> = None;
    let mut begin: i64 = 0;
    let mut page = 0usize;
    let mut freq_retries = 0usize;
    let page_size = 5i64;
    // 平台 200013 为账号级限频（刷新 token 无效），且急切重试可能续期。
    // 因此只做 2 次短退避后快速失败，把"等待 30-60 分钟"的决定交给用户。
    let retry_waits = [60u64, 120];
    let token_owned = token.to_string();

    log(format!(
        "开始拉取文章列表：fakeid={fakeid}，token={}（前 6 位），时间范围 {} ~ {}",
        &token_owned[..token_owned.len().min(6)],
        chrono::DateTime::from_timestamp(start_ts, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default(),
        chrono::DateTime::from_timestamp(end_ts, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default(),
    ));

    loop {
        if page >= 240 {
            log("已达翻页上限（1200 篇），停止拉取".to_string());
            break;
        }
        let text = client
            .get("https://mp.weixin.qq.com/cgi-bin/appmsg")
            .query(&[
                ("action", "list_ex".to_string()),
                ("begin", begin.to_string()),
                ("count", page_size.to_string()),
                ("fakeid", fakeid.to_string()),
                ("type", "9".to_string()),
                ("query", String::new()),
                ("token", token_owned.clone()),
                ("lang", "zh_CN".to_string()),
                ("f", "json".to_string()),
                ("ajax", "1".to_string()),
            ])
            .send()
            .context("请求文章列表接口失败")?
            .text()
            .context("读取文章列表响应失败")?;
        let v: Value = serde_json::from_str(&text)
            .with_context(|| format!("文章列表响应解析失败：{}", &text[..text.len().min(200)]))?;

        if let Some((ret, msg)) = base_resp_err(&v) {
            if ret == 200013 || ret == 200002 {
                freq_retries += 1;
                if freq_retries > retry_waits.len() {
                    bail!(
                        "平台限频（账号级，通常持续 30-60 分钟）且重试未能解除。建议：\
                         ① 立即停止重试，等 30-60 分钟后再拉取（期间频繁重试会续期限频）；\
                         ② 或在登录窗口换一个微信账号登录公众号平台（限频按操作账号计）。（已获取 {} 篇）",
                        out.len()
                    );
                }
                let wait = retry_waits[freq_retries - 1];
                log(format!(
                    "平台限频（ret={ret}），第 {freq_retries}/{} 次退避，等待 {wait} 秒后重试本页…",
                    retry_waits.len()
                ));
                on_limited();
                std::thread::sleep(Duration::from_secs(wait));
                // begin 未前进，page 也未自增——continue 即重试本页。
                // （此前这里曾写 page -= 1，首页限频时 0-1 发生 usize 回绕，
                //   导致循环误判"已达翻页上限"而直接退出、报 0 篇）
                continue;
            }
            if ret != 0 {
                bail!("拉取文章列表失败：ret={ret}，err={msg}（{}）", frequ_hint(ret));
            }
        }
        freq_retries = 0;
        page += 1;

        let empty = Vec::new();
        let items = v["app_msg_list"].as_array().unwrap_or(&empty);
        if items.is_empty() {
            if begin == 0 {
                // 诊断：ret=0 但列表为空——输出响应片段帮助定位（fakeid 错误/无文章/无权限等）
                log(format!(
                    "第 1 页返回空列表（ret=0）。响应片段：{}",
                    &text[..text.len().min(220)]
                ));
            }
            break;
        }

        let mut reached_oldest = false;
        let mut hit = 0usize;
        let mut newest_ts = 0i64;
        for it in items {
            let ts = it["create_time"].as_i64().unwrap_or(0);
            newest_ts = newest_ts.max(ts);
            seen_newest = Some(seen_newest.map_or(ts, |n: i64| n.max(ts)));
            seen_oldest = Some(seen_oldest.map_or(ts, |o: i64| o.min(ts)));
            if ts < start_ts {
                reached_oldest = true;
                break;
            }
            if ts > end_ts {
                continue; // 比范围结束时间新，跳过但继续翻页
            }
            let title = it["title"].as_str().unwrap_or("").to_string();
            let link = unescape_html(it["link"].as_str().unwrap_or(""));
            if !link.is_empty() {
                hit += 1;
                out.push(ArticleMeta {
                    title,
                    link,
                    create_time: ts,
                });
            }
        }
        let newest_date = chrono::DateTime::from_timestamp(newest_ts, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "未知".to_string());
        log(format!(
            "第 {page} 页：原始 {} 条，时间范围命中 {hit} 条，累计 {} 篇（本页最新文章日期：{newest_date}）",
            items.len(),
            out.len()
        ));

        if reached_oldest || (items.len() as i64) < page_size {
            break;
        }
        begin += page_size;
        random_delay(delay_min_ms, delay_max_ms);
    }

    if out.is_empty() {
        let fmt_ts = |ts: i64| {
            chrono::DateTime::from_timestamp(ts, 0)
                .map(|d| {
                    d.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d")
                        .to_string()
                })
                .unwrap_or_else(|| "未知".to_string())
        };
        match (seen_oldest, seen_newest) {
            (Some(o), Some(n)) => log(format!(
                "⚠️ 所选时间范围内没有文章：该账号近期文章发布时间约在 {} ~ {}，请调整日期范围后重试。",
                fmt_ts(o),
                fmt_ts(n)
            )),
            _ => log("⚠️ 所选时间范围内没有文章，请调整时间范围后重试。".to_string()),
        }
    }

    Ok(out)
}
