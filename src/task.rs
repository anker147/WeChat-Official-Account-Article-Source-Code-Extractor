//! 批量任务：后台工作线程 + 事件回传（GUI 轮询渲染）。
//!
//! 所有网络/磁盘操作都在工作线程执行，GUI 只收事件，保持界面不卡顿。

use crate::config::{Config, OutputEncoding, ExtractRules};
use crate::extract;
use crate::fsio;
use crate::platform;
use anyhow::Result;
use chrono::{Local, NaiveDate};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub enum TaskStatus {
    Pending,
    Fetching,
    Done,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn label(&self) -> &'static str {
        match self {
            TaskStatus::Pending => "等待中",
            TaskStatus::Fetching => "提取中",
            TaskStatus::Done => "已完成",
            TaskStatus::Failed => "失败",
            TaskStatus::Cancelled => "已取消",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TaskItem {
    pub url: String,
    pub title: Option<String>,
    pub status: TaskStatus,
    pub path: Option<String>,
    pub error: Option<String>,
}

impl TaskItem {
    pub fn new(url: &str) -> Self {
        TaskItem {
            url: url.to_string(),
            title: None,
            status: TaskStatus::Pending,
            path: None,
            error: None,
        }
    }
}

/// 发往 GUI 的事件。
#[derive(Debug)]
pub enum TaskEvent {
    Log(String),
    /// 公众号搜索结果
    SearchDone(Vec<platform::BizAccount>),
    SearchFailed(String),
    /// 文章列表拉取完成（时间范围内）
    ListDone(Vec<platform::ArticleMeta>),
    ListFailed(String),
    /// 单个任务状态更新
    ItemUpdate { index: usize, item: TaskItem },
    Progress { done: usize, failed: usize, total: usize },
    Finished { cancelled: bool },
}

/// 一次批量提取任务的参数快照。
pub struct ExtractJob {
    pub rules: ExtractRules,
    pub output_dir: PathBuf,
    pub encoding: OutputEncoding,
    pub delay_min_ms: u64,
    pub delay_max_ms: u64,
}

impl ExtractJob {
    pub fn from_config(cfg: &Config) -> Self {
        ExtractJob {
            rules: cfg.rules.clone(),
            output_dir: PathBuf::from(&cfg.output_dir),
            encoding: cfg.encoding,
            delay_min_ms: cfg.extract_delay_min_ms,
            delay_max_ms: cfg.extract_delay_max_ms,
        }
    }
}

fn random_delay(min_ms: u64, max_ms: u64) {
    use rand::Rng;
    let ms = if max_ms > min_ms {
        rand::thread_rng().gen_range(min_ms..=max_ms)
    } else {
        min_ms
    };
    std::thread::sleep(Duration::from_millis(ms));
}

/// 启动批量提取工作线程。返回取消句柄。
pub fn spawn_extract(
    urls: Vec<String>,
    job: ExtractJob,
    tx: Sender<TaskEvent>,
) -> Arc<AtomicBool> {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        let total = urls.len();
        let (mut done, mut failed) = (0usize, 0usize);
        let _ = tx.send(TaskEvent::Log(format!("开始批量提取，共 {total} 篇")));
        let client = match crate::net::build_client() {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(TaskEvent::Log(format!("构建 HTTP 客户端失败：{e:#}")));
                let _ = tx.send(TaskEvent::Finished { cancelled: false });
                return;
            }
        };

        for (i, url) in urls.into_iter().enumerate() {
            if cancel2.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = tx.send(TaskEvent::Finished { cancelled: true });
                return;
            }
            let _ = tx.send(TaskEvent::ItemUpdate {
                index: i,
                item: TaskItem {
                    url: url.clone(),
                    title: None,
                    status: TaskStatus::Fetching,
                    path: None,
                    error: None,
                },
            });

            let result = extract::fetch_and_extract(&client, &url, &job.rules);
            let item = match result {
                Ok(extracted) => match fsio::write_article_txt(
                    &job.output_dir,
                    &extracted.title,
                    &extracted.content_html,
                    job.encoding,
                ) {
                    Ok(path) => {
                        done += 1;
                        let _ = tx.send(TaskEvent::Log(format!(
                            "[{}/{}] ✅ 已保存：{}",
                            i + 1,
                            total,
                            path.display()
                        )));
                        TaskItem {
                            url,
                            title: Some(extracted.title),
                            status: TaskStatus::Done,
                            path: Some(path.display().to_string()),
                            error: None,
                        }
                    }
                    Err(e) => {
                        failed += 1;
                        let _ = tx.send(TaskEvent::Log(format!(
                            "[{}/{}] ❌ “{}” 写入失败：{e:#}",
                            i + 1,
                            total,
                            extracted.title
                        )));
                        TaskItem {
                            url,
                            title: Some(extracted.title),
                            status: TaskStatus::Failed,
                            path: None,
                            error: Some(format!("{e:#}")),
                        }
                    }
                },
                Err(e) => {
                    failed += 1;
                    let _ = tx.send(TaskEvent::Log(format!(
                        "[{}/{}] ❌ 提取失败（{url}）：{e:#}",
                        i + 1,
                        total
                    )));
                    TaskItem {
                        url,
                        title: None,
                        status: TaskStatus::Failed,
                        path: None,
                        error: Some(format!("{e:#}")),
                    }
                }
            };
            let _ = tx.send(TaskEvent::ItemUpdate { index: i, item });
            let _ = tx.send(TaskEvent::Progress { done, failed, total });

            if i + 1 < total {
                random_delay(job.delay_min_ms, job.delay_max_ms);
            }
        }
        let _ = tx.send(TaskEvent::Log(format!(
            "批量提取结束：成功 {done} 篇，失败 {failed} 篇"
        )));
        let _ = tx.send(TaskEvent::Finished { cancelled: false });
    });
    cancel
}

/// 后台搜索公众号。
pub fn spawn_search(cookie: String, token: String, query: String, tx: Sender<TaskEvent>) {
    std::thread::spawn(move || {
        let result = (|| -> Result<Vec<platform::BizAccount>> {
            let client = crate::net::build_platform_client(&cookie)?;
            let token = if token.trim().is_empty() {
                platform::fetch_token(&client)?
            } else {
                token
            };
            platform::search_biz(&client, &token, &query)
        })();
        match result {
            Ok(list) => {
                let _ = tx.send(TaskEvent::SearchDone(list));
            }
            Err(e) => {
                let _ = tx.send(TaskEvent::SearchFailed(format!("{e:#}")));
            }
        }
    });
}

/// 后台拉取文章列表（时间范围内），完成后发送 ListDone。
pub fn spawn_list_articles(cookie: String, token: String, fakeid: String, start: NaiveDate, end: NaiveDate, cfg: &Config, tx: Sender<TaskEvent>) {
    let delay_min = cfg.list_delay_min_ms;
    let delay_max = cfg.list_delay_max_ms;
    std::thread::spawn(move || {
        let result = (|| -> Result<Vec<platform::ArticleMeta>> {
            let client = crate::net::build_platform_client(&cookie)?;
            let token = if token.trim().is_empty() {
                platform::fetch_token(&client)?
            } else {
                token
            };
            let tz = Local::now().timezone();
            let start_ts = start
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_local_timezone(tz)
                .single()
                .map(|dt| dt.timestamp())
                .unwrap_or(0);
            let end_ts = end
                .and_hms_opt(23, 59, 59)
                .unwrap()
                .and_local_timezone(tz)
                .single()
                .map(|dt| dt.timestamp())
                .unwrap_or(0);
            let tx_log = tx.clone();
            platform::list_articles(
                &client,
                &token,
                &fakeid,
                start_ts,
                end_ts,
                delay_min,
                delay_max,
                &move |msg| {
                    let _ = tx_log.send(TaskEvent::Log(msg));
                },
            )
        })();
        match result {
            Ok(list) => {
                let _ = tx.send(TaskEvent::ListDone(list));
            }
            Err(e) => {
                let _ = tx.send(TaskEvent::ListFailed(format!("{e:#}")));
            }
        }
    });
}
