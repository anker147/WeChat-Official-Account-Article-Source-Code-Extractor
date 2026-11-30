//! 复现：用已保存账号的凭证走 spawn_list_articles 的真实路径，观察 0 篇时的日志。
//! 用法：cargo run --release --example list_probe -- <账号user_name> <开始日期> <结束日期>
use chrono::NaiveDate;
use std::sync::mpsc::channel;
use std::time::Duration;
use wx_article_extractor::accounts;
use wx_article_extractor::task::{self, TaskEvent};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let target_user = args.get(1).cloned().expect("用法: list_probe <user_name> <开始> <结束>");
    let start = NaiveDate::parse_from_str(args.get(2).map(|s| s.as_str()).unwrap_or("2026-11-26"), "%Y-%m-%d").unwrap();
    let end = NaiveDate::parse_from_str(args.get(3).map(|s| s.as_str()).unwrap_or("2026-11-28"), "%Y-%m-%d").unwrap();

    // 第 4 个参数为 accounts.json 路径（默认读安装目录）
    let store = args.get(4).cloned();
    let accs = match &store {
        Some(p) => accounts::load_accounts_from(std::path::Path::new(p)),
        None => accounts::load_accounts(),
    };
    let acc = accs
        .into_iter()
        .find(|a| a.user_name == target_user)
        .expect("未找到该账号");

    let (tx, rx) = channel();
    let cfg = wx_article_extractor::config::Config::default();
    task::spawn_list_articles(acc.cookie, acc.token, None, start, end, &cfg, tx);

    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(TaskEvent::Log(msg)) => println!("  {msg}"),
            Ok(TaskEvent::ListDone(list)) => {
                println!("ListDone: {} 篇", list.len());
                break;
            }
            Ok(TaskEvent::ListFailed(e)) => {
                println!("ListFailed: {e}");
                break;
            }
            Ok(_) => {}
            Err(e) => {
                println!("等待超时/断开: {e:?}");
                break;
            }
        }
    }
}
