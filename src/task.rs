//! 批量任务：后台工作线程 + 事件回传（GUI 轮询渲染）。
//!
//! 所有网络/磁盘操作都在工作线程执行，GUI 只收事件，保持界面不卡顿。

use crate::config::{Config, OutputEncoding, ExtractRules};
use crate::extract;
use crate::fsio;
use crate::platform;
use anyhow::{bail, Result};
use chrono::{Local, NaiveDate};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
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

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TaskItem {
    pub url: String,
    pub title: Option<String>,
    pub status: TaskStatus,
    pub path: Option<String>,
    pub error: Option<String>,
    /// 提取完成时间（本地时间 "yyyy-MM-dd HH:mm:ss"）
    #[serde(default)]
    pub finished_at: Option<String>,
    /// 该篇提取耗时（毫秒）
    #[serde(default)]
    pub elapsed_ms: Option<u64>,
}

impl TaskItem {
    pub fn new(url: &str) -> Self {
        TaskItem {
            url: url.to_string(),
            title: None,
            status: TaskStatus::Pending,
            path: None,
            error: None,
            finished_at: None,
            elapsed_ms: None,
        }
    }
}

// ---------------- 历史记录持久化 ----------------

/// 历史记录最多保留条数。
pub const HISTORY_MAX: usize = 500;

fn history_path() -> std::path::PathBuf {
    crate::config::install_dir().join("history.json")
}

pub fn load_history() -> Vec<TaskItem> {
    load_history_from(&history_path())
}

pub fn load_history_from(path: &std::path::Path) -> Vec<TaskItem> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<Vec<TaskItem>>(&text).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

pub fn save_history(items: &[TaskItem]) -> anyhow::Result<()> {
    save_history_to(&history_path(), items)
}

pub fn save_history_to(path: &std::path::Path, items: &[TaskItem]) -> anyhow::Result<()> {
    // 只保留最近 HISTORY_MAX 条
    let keep = if items.len() > HISTORY_MAX {
        &items[items.len() - HISTORY_MAX..]
    } else {
        items
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(keep)?)?;
    Ok(())
}

fn now_string() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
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
    /// 当前登录账号身份（昵称 + user_name）
    OwnAccount { nick_name: String, user_name: String },
    /// 切换账号时的有效性验证结果（含验证耗时，毫秒）
    SwitchCheck {
        user_name: String,
        elapsed_ms: u64,
        result: std::result::Result<crate::accounts::SavedAccount, String>,
    },
    /// 单个任务状态更新
    ItemUpdate { index: usize, item: TaskItem },
    /// 当前文章的实时阶段进度（0.0~1.0）与阶段描述
    ItemStage { index: usize, stage: String, frac: f32 },
    Progress { done: usize, failed: usize, total: usize },
    Finished { cancelled: bool },
    /// 更新检查结果：Ok(Some(info))=有新版本；Ok(None)=已是最新
    UpdateCheckDone(std::result::Result<Option<crate::update::ReleaseInfo>, String>),
    /// 安装包下载进度（已下载字节 / 总字节 / 线路序号）
    DownloadProgress { downloaded: u64, total: u64, route: usize },
    /// 静默安装程序已启动，GUI 应保存数据并退出
    UpdateInstallStarted,
}

/// 一次批量提取任务的参数快照。
pub struct ExtractJob {
    pub rules: ExtractRules,
    pub output_dir: PathBuf,
    pub encoding: OutputEncoding,
    /// 文档模式：导出 Word 文档（内嵌图片），而非源码 txt
    pub doc_mode: bool,
    pub delay_min_ms: u64,
    pub delay_max_ms: u64,
}

impl ExtractJob {
    pub fn from_config(cfg: &Config) -> Self {
        ExtractJob {
            rules: cfg.rules.clone(),
            output_dir: PathBuf::from(&cfg.output_dir),
            encoding: cfg.encoding,
            doc_mode: cfg.doc_mode,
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

/// 启动提取工作线程（单篇与批量共用）。
/// `items` 为 (全局任务索引, 链接) 对，GUI 侧据此更新共享的任务列表。
/// 返回取消句柄。
pub fn spawn_extract(
    items: Vec<(usize, String)>,
    job: ExtractJob,
    tx: Sender<TaskEvent>,
) -> Arc<AtomicBool> {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        use std::collections::VecDeque;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;

        let total = items.len();
        let _ = tx.send(TaskEvent::Log(format!("开始提取，共 {total} 篇")));
        let client = match crate::net::build_client() {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(TaskEvent::Log(format!("构建 HTTP 客户端失败：{e:#}")));
                let _ = tx.send(TaskEvent::Finished { cancelled: false });
                return;
            }
        };

        // 文章级并行：2 个 worker 从共享队列取任务（网络等待与图片处理重叠执行）
        let queue = Mutex::new(VecDeque::from(items));
        let done = AtomicUsize::new(0);
        let failed = AtomicUsize::new(0);
        let processed = AtomicUsize::new(0);
        let cancelled_any = std::sync::atomic::AtomicBool::new(false);

        let workers = 2usize.min(total.max(1));
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let queue_ref = &queue;
                let done_ref = &done;
                let failed_ref = &failed;
                let processed_ref = &processed;
                let cancelled_ref = &cancelled_any;
                let cancel_ref = &cancel2;
                let tx_ref = &tx;
                let client_ref = &client;
                let job_ref = &job;

                scope.spawn(move || loop {
                    if cancel_ref.load(Ordering::Relaxed) {
                        cancelled_ref.store(true, Ordering::Relaxed);
                        break;
                    }
                    let next = queue_ref.lock().unwrap().pop_front();
                    let Some((task_idx, url)) = next else { break };

                    let seq = processed_ref.fetch_add(1, Ordering::Relaxed) + 1;
                    let _ = tx_ref.send(TaskEvent::ItemUpdate {
                        index: task_idx,
                        item: TaskItem {
                            url: url.clone(),
                            title: None,
                            status: TaskStatus::Fetching,
                            path: None,
                            error: None,
                            finished_at: None,
                            elapsed_ms: None,
                        },
                    });

                    // 阶段进度上报（同一篇文章的实时进度）
                    let stage = |label: &str, frac: f32| {
                        let _ = tx_ref.send(TaskEvent::ItemStage {
                            index: task_idx,
                            stage: label.to_string(),
                            frac,
                        });
                    };
                    // 单篇处理包在 catch_unwind 里：任何库级 panic 只让本篇失败，批量继续
                    let (item, ok) = match std::panic::catch_unwind(
                        std::panic::AssertUnwindSafe(|| {
                            process_one(client_ref, &url, job_ref, tx_ref, seq, total, &stage)
                        }),
                    ) {
                        Ok(r) => r,
                        Err(payload) => {
                            let msg = panic_message(&payload);
                            let _ = tx_ref.send(TaskEvent::Log(format!(
                                "[{seq}/{total}] ❌ 内部错误（已跳过该篇）：{msg}"
                            )));
                            (
                                TaskItem {
                                    url: url.clone(),
                                    title: None,
                                    status: TaskStatus::Failed,
                                    path: None,
                                    error: Some(format!("内部错误：{msg}")),
                                    finished_at: Some(now_string()),
                                    elapsed_ms: None,
                                },
                                false,
                            )
                        }
                    };
                    if ok {
                        done_ref.fetch_add(1, Ordering::Relaxed);
                    } else {
                        failed_ref.fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = tx_ref.send(TaskEvent::ItemUpdate { index: task_idx, item });
                    let _ = tx_ref.send(TaskEvent::Progress {
                        done: done_ref.load(Ordering::Relaxed),
                        failed: failed_ref.load(Ordering::Relaxed),
                        total,
                    });

                    // 仍有待处理任务时才间隔（两者并行，互不阻塞太久）
                    if !queue_ref.lock().unwrap().is_empty() {
                        random_delay(
                            job_ref.delay_min_ms.min(400),
                            job_ref.delay_max_ms.min(800),
                        );
                    }
                });
            }
        });

        let d = done.load(Ordering::Relaxed);
        let f = failed.load(Ordering::Relaxed);
        if cancelled_any.load(Ordering::Relaxed) {
            let _ = tx.send(TaskEvent::Log(format!(
                "已取消：完成 {d} 篇，失败 {f} 篇"
            )));
            let _ = tx.send(TaskEvent::Finished { cancelled: true });
        } else {
            let _ = tx.send(TaskEvent::Log(format!(
                "提取结束：成功 {d} 篇，失败 {f} 篇"
            )));
            let _ = tx.send(TaskEvent::Finished { cancelled: false });
        }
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
///
/// 微信已限制 appmsg 接口**只能查询登录账号自己**的文章，因此这里先取登录账号身份，
/// 用其 user_name 作为 fakeid 拉取；若用户选择的公众号与登录账号不一致则明确报错。
/// `expected`：用户在搜索结果中选择的公众号 (fakeid, nickname)，可为空。
pub fn spawn_list_articles(
    cookie: String,
    token: String,
    expected: Option<(String, String)>,
    start: NaiveDate,
    end: NaiveDate,
    cfg: &Config,
    tx: Sender<TaskEvent>,
) {
    let delay_min = cfg.list_delay_min_ms;
    let delay_max = cfg.list_delay_max_ms;
    let cfg_owned = cfg.clone();
    let cfg_shared = std::sync::Arc::new(std::sync::Mutex::new(cfg_owned));
    std::thread::spawn(move || {
        let result = (|| -> Result<Vec<platform::ArticleMeta>> {
            let client = crate::net::build_platform_client(&cookie)?;
            let token = if token.trim().is_empty() {
                platform::fetch_token(&client)?
            } else {
                token
            };
            // 1) 取登录账号身份（appmsg 只能查自己）
            let own = platform::fetch_own_account(&client, &token)?;
            let _ = tx.send(TaskEvent::OwnAccount {
                nick_name: own.nick_name.clone(),
                user_name: own.user_name.clone(),
            });
            let _ = tx.send(TaskEvent::Log(format!(
                "当前登录账号：{}（{}）",
                own.nick_name, own.user_name
            )));

            // 2) 校验用户选择的公众号与登录账号是否一致
            if let Some((sel_fakeid, sel_nick)) = &expected {
                let same_fakeid = sel_fakeid == &own.user_name;
                let nick_match = !sel_nick.trim().is_empty()
                    && (own.nick_name.contains(sel_nick.trim())
                        || sel_nick.trim().contains(&own.nick_name));
                if !same_fakeid && !nick_match {
                    bail!(
                        "微信已限制「文章列表」接口只能拉取【当前登录账号自己】的文章。\n\
                         当前登录：{}（{}）\n\
                         您选择的是：{}\n\
                         请改用「{}」的运营账号登录（设置页 → 打开登录窗口重新扫码），或直接改选当前登录账号。",
                        own.nick_name,
                        own.user_name,
                        sel_nick,
                        sel_nick
                    );
                }
            }

            // 3) 用登录账号自己的 fakeid 拉列表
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
            let tx_limit = tx.clone();
            platform::list_articles(
                &client,
                &token,
                &own.user_name,
                start_ts,
                end_ts,
                delay_min,
                delay_max,
                &move |msg| {
                    let _ = tx_log.send(TaskEvent::Log(msg));
                },
                &move || {
                    // 记录限频时间戳并持久化（GUI 在拉取前据此提示冷却期）
                    let mut c = cfg_shared.lock().unwrap();
                    c.rate_limited_at = chrono::Utc::now().timestamp();
                    if let Err(e) = c.save() {
                        let _ = tx_limit.send(TaskEvent::Log(format!("记录限频状态失败：{e:#}")));
                    }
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

/// 后台验证一个已保存账号的会话是否仍然有效（切换账号用）。
/// 有效则返回刷新过 token 的账号信息；无效则返回错误说明。
pub fn spawn_switch_check(account: crate::accounts::SavedAccount, tx: Sender<TaskEvent>) {
    let user_name = account.user_name.clone();
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let result = (|| -> Result<crate::accounts::SavedAccount> {
            let client = crate::net::build_platform_client(&account.cookie)?;
            // 提速：切换验证只发 1 个轻量请求（count=1 的列表查询，响应几 KB）
            // 1) 先用已保存的 token 校验（绝大多数情况 token 未变，一步即成功）
            if !account.token.trim().is_empty()
                && crate::platform::quick_check_session(
                    &client,
                    &account.token,
                    &account.user_name,
                )
                .unwrap_or(false)
            {
                let mut acc = account;
                acc.saved_at = crate::accounts::now_ts();
                acc.last_failed_at = 0;
                return Ok(acc);
            }
            // 2) token 可能已轮换：重新获取 token 后再校验一次
            let token = crate::platform::fetch_token(&client).map_err(|e| {
                anyhow::anyhow!("会话已过期，请重新扫码登录该账号（{e:#}）")
            })?;
            let valid = crate::platform::quick_check_session(
                &client,
                &token,
                &account.user_name,
            )
            .unwrap_or(false);
            if !valid {
                anyhow::bail!("会话已过期，请重新扫码登录该账号");
            }
            let mut acc = account;
            acc.token = token;
            acc.saved_at = crate::accounts::now_ts();
            acc.last_failed_at = 0;
            Ok(acc)
        })();
        let _ = tx.send(TaskEvent::SwitchCheck {
            user_name,
            elapsed_ms: started.elapsed().as_millis() as u64,
            result: result.map_err(|e| format!("{e:#}")),
        });
    });
}

/// 后台获取当前登录账号身份（登录后或手动刷新时调用）。
pub fn spawn_fetch_own_account(cookie: String, token: String, tx: Sender<TaskEvent>) {
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let result = (|| -> Result<platform::OwnAccount> {
            let client = crate::net::build_platform_client(&cookie)?;
            let token = if token.trim().is_empty() {
                platform::fetch_token(&client)?
            } else {
                token
            };
            platform::fetch_own_account(&client, &token)
        })();
        let elapsed_s = started.elapsed().as_secs_f64();
        match result {
            Ok(own) => {
                let _ = tx.send(TaskEvent::OwnAccount {
                    nick_name: own.nick_name.clone(),
                    user_name: own.user_name.clone(),
                });
                let _ = tx.send(TaskEvent::Log(format!(
                    "刷新账号完成：{}（{}），耗时 {elapsed_s:.2} 秒",
                    own.nick_name, own.user_name
                )));
            }
            Err(e) => {
                let _ = tx.send(TaskEvent::Log(format!(
                    "获取当前登录账号失败：{e:#}（耗时 {elapsed_s:.2} 秒）"
                )));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_round_trip() {
        let path = std::env::temp_dir().join(format!("wx_hist_rt_{}.json", std::process::id()));
        let items = vec![
            TaskItem {
                url: "https://mp.weixin.qq.com/s/1".to_string(),
                title: Some("测试标题".to_string()),
                status: TaskStatus::Done,
                path: Some(r"C:out测试标题.txt".to_string()),
                error: None,
                finished_at: Some("2026-11-29 12:00:00".to_string()),
                elapsed_ms: Some(2150),
            },
            TaskItem::new("https://mp.weixin.qq.com/s/2"),
        ];
        save_history_to(&path, &items).unwrap();
        let loaded = load_history_from(&path);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].status, TaskStatus::Done);
        assert_eq!(loaded[0].finished_at.as_deref(), Some("2026-11-29 12:00:00"));
        assert_eq!(loaded[1].status, TaskStatus::Pending);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn history_capped_to_max() {
        let path = std::env::temp_dir().join(format!("wx_hist_cap_{}.json", std::process::id()));
        let items: Vec<TaskItem> = (0..600)
            .map(|i| TaskItem::new(&format!("https://mp.weixin.qq.com/s/{i}")))
            .collect();
        save_history_to(&path, &items).unwrap();
        let loaded = load_history_from(&path);
        assert_eq!(loaded.len(), HISTORY_MAX);
        assert_eq!(loaded[0].url, format!("https://mp.weixin.qq.com/s/{}", 600 - HISTORY_MAX));
        let _ = std::fs::remove_file(&path);
    }
}

/// 处理单篇文章：提取 → 保存（源码 txt 或 Word 文档）。返回 (任务项, 是否成功)。
fn process_one(
    client: &reqwest::blocking::Client,
    url: &str,
    job: &ExtractJob,
    tx: &Sender<TaskEvent>,
    seq: usize,
    total: usize,
    stage: &(dyn Fn(&str, f32) + Sync),
) -> (TaskItem, bool) {
    let started = std::time::Instant::now();
    let elapsed_ms = |t: std::time::Instant| t.elapsed().as_millis() as u64;
    let fmt_secs = |ms: u64| format!("{:.1} 秒", ms as f64 / 1000.0);
    stage("抓取并解析页面…", 0.05);
    let extracted = match extract::fetch_and_extract(client, url, &job.rules) {
        Ok(e) => e,
        Err(e) => {
            let ms = elapsed_ms(started);
            let _ = tx.send(TaskEvent::Log(format!(
                "[{}/{}] ❌ 提取失败（{url}）：{e:#}（耗时 {}）",
                seq,
                total,
                fmt_secs(ms)
            )));
            return (
                TaskItem {
                    url: url.to_string(),
                    title: None,
                    status: TaskStatus::Failed,
                    path: None,
                    error: Some(format!("{e:#}")),
                    finished_at: Some(now_string()),
                    elapsed_ms: Some(ms),
                },
                false,
            );
        }
    };

    stage("处理正文与图片…", 0.30);
    let save_result = if job.doc_mode {
        crate::docx_export::export_docx(
            client,
            &extracted.title,
            &extracted.content_html,
            &job.output_dir,
            job.rules.img_max_width_px,
            &|done_imgs: usize, total_imgs: usize| {
                let frac = 0.30 + 0.60 * (done_imgs as f32 / total_imgs.max(1) as f32);
                stage(
                    &format!("下载图片 {done_imgs}/{total_imgs}…"),
                    frac.min(0.90),
                );
            },
        )
        .map(|(path, skipped)| {
            if skipped > 0 {
                let _ = tx.send(TaskEvent::Log(format!(
                    "    ↳ 有 {skipped} 张图片无法获取（下载失败/防盗链占位图/非图片内容），未嵌入文档"
                )));
            }
            path
        })
    } else {
        stage("写入 txt 文件…", 0.80);
        fsio::write_article_txt(
            &job.output_dir,
            &extracted.title,
            &extracted.content_html,
            job.encoding,
        )
    };

    match save_result {
        Ok(path) => {
            stage("完成", 1.0);
            let ms = elapsed_ms(started);
            let _ = tx.send(TaskEvent::Log(format!(
                "[{}/{}] ✅ 已保存：{}（耗时 {}）",
                seq,
                total,
                path.display(),
                fmt_secs(ms)
            )));
            (
                TaskItem {
                    url: url.to_string(),
                    title: Some(extracted.title),
                    status: TaskStatus::Done,
                    path: Some(path.display().to_string()),
                    error: None,
                    finished_at: Some(now_string()),
                    elapsed_ms: Some(ms),
                },
                true,
            )
        }
        Err(e) => {
            let ms = elapsed_ms(started);
            let _ = tx.send(TaskEvent::Log(format!(
                "[{}/{}] ❌ “{}” 写入失败：{e:#}（耗时 {}）",
                seq,
                total,
                extracted.title,
                fmt_secs(ms)
            )));
            (
                TaskItem {
                    url: url.to_string(),
                    title: Some(extracted.title),
                    status: TaskStatus::Failed,
                    path: None,
                    error: Some(format!("{e:#}")),
                    finished_at: Some(now_string()),
                    elapsed_ms: Some(ms),
                },
                false,
            )
        }
    }
}

/// 提取 panic 载荷中的可读信息。
fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "未知内部错误".to_string()
    }
}
