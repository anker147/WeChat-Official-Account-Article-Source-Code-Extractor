//! 批量稳定性压测：连续执行 N 个文档模式任务，验证不再卡死且每篇都有终态。
//! 用法：cargo run --release --example batch_probe -- <链接> <任务数> <输出目录>

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};
use wx_article_extractor::config::{Config, ExtractRules};
use wx_article_extractor::task::{self, ExtractJob, TaskEvent, TaskStatus};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let url = args.get(1).cloned().expect("用法: batch_probe <链接> <任务数> <输出目录>");
    let n: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(5);
    let out = args.get(3).cloned().unwrap_or_else(|| "batch_out".to_string());

    let cfg = Config::default();
    let job = ExtractJob {
        rules: ExtractRules::default(),
        output_dir: std::path::PathBuf::from(&out),
        encoding: cfg.encoding,
        doc_mode: true,
        delay_min_ms: 800,
        delay_max_ms: 1200,
    };

    let (tx, rx) = channel();
    let items: Vec<(usize, String)> = (0..n).map(|i| (i, url.clone())).collect();
    let start = Instant::now();
    let _cancel = task::spawn_extract(items, job, tx);

    let mut done = 0usize;
    let mut failed = 0usize;
    let mut finished = false;
    let deadline = Instant::now() + Duration::from_secs(600);
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(TaskEvent::ItemUpdate { item, .. }) => {
                match item.status {
                    TaskStatus::Done => done += 1,
                    TaskStatus::Failed => failed += 1,
                    _ => {}
                }
                println!(
                    "[{:.1}s] 任务项 {} -> {:?}",
                    start.elapsed().as_secs_f64(),
                    item.title.clone().unwrap_or_else(|| item.url.clone()),
                    item.status
                );
            }
            Ok(TaskEvent::Log(msg)) => println!("[{:.1}s] {msg}", start.elapsed().as_secs_f64()),
            Ok(TaskEvent::ItemStage { index, stage, frac }) => println!(
                "[{:.1}s]   阶段[任务{index}] {stage} ({:.0}%)",
                start.elapsed().as_secs_f64(),
                frac * 100.0
            ),
            Ok(TaskEvent::Finished { cancelled }) => {
                println!("收到 Finished（cancelled={cancelled}）");
                finished = true;
                break;
            }
            Ok(_) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                println!("事件通道断开（工作线程已退出）");
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                println!("… 等待中（已 {:.0}s）", start.elapsed().as_secs_f64());
            }
        }
    }

    println!(
        "结果：完成 {done} 失败 {failed} / 共 {n}；收到结束事件={finished}；总耗时 {:.1}s",
        start.elapsed().as_secs_f64()
    );
    if !finished || done + failed != n {
        std::process::exit(1);
    }
}
