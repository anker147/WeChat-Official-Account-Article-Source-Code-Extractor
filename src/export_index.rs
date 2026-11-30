//! 导出文件索引：持久化记录本工具导出过的每一个文件（txt / docx）。
//!
//! 与界面上的「提取记录」不同：提取记录可被用户清空、且有 500 条上限；
//! 本索引是**内部记忆**，用于：
//! * 更改输出目录时，只迁移“本工具导出过”的文件，不误动目录里的其他文件；
//! * 启动时校验文件是否仍存在，清理失效记录。
//!
//! 性能设计（大量记录时）：
//! * 启动校验**不逐个文件 stat**，而是按父目录分组，每个目录只 `read_dir` 一次，
//!   把文件名放入 HashSet 后 O(1) 判断——N 个文件仅 M 次目录扫描（M = 目录数）；
//! * 写入采用**节流落盘**（2 秒内合并多次导出），批量导出上百篇只写少量几次；
//! * 落盘采用临时文件 + rename 原子替换，避免中途崩溃损坏索引。

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 索引最多保留条数（防止无限增长；超出丢弃最旧的）。
const MAX_ENTRIES: usize = 20_000;
/// 两次落盘的最小间隔
const FLUSH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    /// 文件绝对路径
    path: String,
    /// 记录时间（Unix 秒）
    at: i64,
}

struct Store {
    entries: Vec<Entry>,
    loaded: bool,
    dirty: bool,
    last_flush: Instant,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(Store {
            entries: Vec::new(),
            loaded: false,
            dirty: false,
            last_flush: Instant::now(),
        })
    })
}

fn index_path() -> PathBuf {
    crate::config::install_dir().join("export_index.json")
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// 路径比较（Windows 不区分大小写）
fn same_path(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    a.to_lowercase() == b.to_lowercase()
}

fn load_locked(s: &mut Store) {
    if s.loaded {
        return;
    }
    s.loaded = true;
    if let Ok(text) = std::fs::read_to_string(index_path()) {
        if let Ok(list) = serde_json::from_str::<Vec<Entry>>(&text) {
            s.entries = list;
        }
    }
}

fn flush_locked(s: &mut Store) {
    if !s.dirty {
        return;
    }
    let path = index_path();
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let tmp = path.with_extension("json.tmp");
    match serde_json::to_string(&s.entries) {
        Ok(json) => {
            if std::fs::write(&tmp, json).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
                s.dirty = false;
                s.last_flush = Instant::now();
            }
        }
        Err(_) => {}
    }
}

/// 记录一个刚导出的文件（节流落盘）。
pub fn record(path: &Path) {
    let p = path.display().to_string();
    let Ok(mut guard) = store().lock() else {
        return;
    };
    let s = &mut *guard;
    load_locked(s);
    if let Some(e) = s.entries.iter_mut().find(|e| same_path(&e.path, &p)) {
        e.at = now();
    } else {
        s.entries.push(Entry { path: p, at: now() });
        if s.entries.len() > MAX_ENTRIES {
            let drop = s.entries.len() - MAX_ENTRIES;
            s.entries.drain(0..drop);
        }
    }
    s.dirty = true;
    if s.last_flush.elapsed() >= FLUSH_INTERVAL {
        flush_locked(s);
    }
}

/// 立即落盘（批量结束 / 程序退出前调用）。
pub fn flush() {
    if let Ok(mut guard) = store().lock() {
        let s = &mut *guard;
        load_locked(s);
        flush_locked(s);
    }
}

/// 返回指定目录下、由本工具导出过的文件列表。
pub fn files_in_dir(dir: &Path) -> Vec<PathBuf> {
    let dir_s = dir.display().to_string();
    let Ok(mut guard) = store().lock() else {
        return Vec::new();
    };
    let s = &mut *guard;
    load_locked(s);
    s.entries
        .iter()
        .filter_map(|e| {
            let p = PathBuf::from(&e.path);
            let parent = p.parent()?;
            if same_path(&parent.display().to_string(), &dir_s) {
                Some(p)
            } else {
                None
            }
        })
        .collect()
}

/// 把索引中的旧路径替换为新路径（迁移后调用）。
pub fn replace_path(old: &Path, new: &Path) {
    let o = old.display().to_string();
    let n = new.display().to_string();
    let Ok(mut guard) = store().lock() else {
        return;
    };
    let s = &mut *guard;
    load_locked(s);
    let mut changed = false;
    for e in s.entries.iter_mut() {
        if same_path(&e.path, &o) {
            e.path = n.clone();
            e.at = now();
            changed = true;
        }
    }
    if changed {
        s.dirty = true;
        flush_locked(s);
    }
}

/// 启动校验：清理文件已不存在的索引记录。返回清理条数。
///
/// 性能：按父目录分组，**每个目录只 `read_dir` 一次**（而不是逐文件 stat），
/// 再用文件名 HashSet 做 O(1) 判定。N 条记录、M 个目录 → M 次目录扫描。
pub fn validate() -> usize {
    let Ok(mut guard) = store().lock() else {
        return 0;
    };
    let s = &mut *guard;
    load_locked(s);

    // 按父目录分组
    let mut by_dir: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, e) in s.entries.iter().enumerate() {
        if let Some(parent) = Path::new(&e.path).parent() {
            by_dir
                .entry(parent.display().to_string())
                .or_default()
                .push(i);
        }
    }

    let mut remove: Vec<usize> = Vec::new();
    for (dir, idxs) in by_dir {
        // 目录不存在 → 该目录下所有记录全部失效
        let names: HashSet<String> = match std::fs::read_dir(&dir) {
            Ok(rd) => rd
                .flatten()
                .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
                .map(|e| e.file_name().to_string_lossy().to_lowercase())
                .collect(),
            Err(_) => HashSet::new(),
        };
        if names.is_empty() {
            remove.extend(idxs);
            continue;
        }
        for i in idxs {
            let name = Path::new(&s.entries[i].path)
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if name.is_empty() || !names.contains(&name) {
                remove.push(i);
            }
        }
    }

    if remove.is_empty() {
        return 0;
    }
    remove.sort_unstable_by(|a, b| b.cmp(a));
    remove.dedup();
    let count = remove.len();
    for i in remove {
        s.entries.remove(i);
    }
    s.dirty = true;
    flush_locked(s);
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_removes_missing_files() {
        // 直接测试分组校验算法（不依赖全局单例与安装目录索引）
        let base = std::env::temp_dir().join(format!("wx_idx_{}", std::process::id()));
        let dir = base.join("out");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        std::fs::write(dir.join("b.docx"), "y").unwrap();

        let entries = vec![
            Entry { path: dir.join("a.txt").display().to_string(), at: 1 },
            Entry { path: dir.join("b.docx").display().to_string(), at: 1 },
            Entry { path: dir.join("gone.txt").display().to_string(), at: 1 },
            Entry { path: base.join("nodir/c.txt").display().to_string(), at: 1 },
        ];

        let mut by_dir: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            if let Some(p) = Path::new(&e.path).parent() {
                by_dir.entry(p.display().to_string()).or_default().push(i);
            }
        }
        let mut keep = HashSet::new();
        for (d, idxs) in by_dir {
            let names: HashSet<String> = match std::fs::read_dir(&d) {
                Ok(rd) => rd
                    .flatten()
                    .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
                    .map(|e| e.file_name().to_string_lossy().to_lowercase())
                    .collect(),
                Err(_) => HashSet::new(),
            };
            for i in idxs {
                let name = Path::new(&entries[i].path)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                if names.contains(&name) {
                    keep.insert(i);
                }
            }
        }
        assert!(keep.contains(&0) && keep.contains(&1));
        assert!(!keep.contains(&2) && !keep.contains(&3));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn same_path_is_case_insensitive() {
        assert!(same_path(r"D:\Out\a.txt", r"d:\out\A.TXT"));
        assert!(!same_path(r"D:\Out\a.txt", r"D:\Out\b.txt"));
    }
}
