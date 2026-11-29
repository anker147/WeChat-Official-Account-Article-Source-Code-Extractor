//! 文件日志：安装在目录下的 `logs\app.log`。
//! 超过 1MB 滚动为 app.old.log（仅保留一份旧档，避免磁盘占用无限增长）。

use std::io::Write;

const MAX_LOG_BYTES: u64 = 1_000_000;

pub fn write_log_line(msg: &str) {
    let dir = crate::config::install_dir().join("logs");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let log = dir.join("app.log");
    if let Ok(meta) = std::fs::metadata(&log) {
        if meta.len() > MAX_LOG_BYTES {
            let _ = std::fs::rename(&log, dir.join("app.old.log"));
        }
    }
    let line = format!(
        "[{}] {}",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        msg
    );
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&log) {
        let _ = writeln!(f, "{line}");
    }
}

/// 清空日志文件。
pub fn clear_logs() -> anyhow::Result<()> {
    let dir = crate::config::install_dir().join("logs");
    for name in ["app.log", "app.old.log"] {
        let p = dir.join(name);
        if p.exists() {
            std::fs::remove_file(p)?;
        }
    }
    Ok(())
}
