//! 文件名清洗与按编码写出 txt。

use crate::config::OutputEncoding;
use anyhow::Context;
use std::path::{Path, PathBuf};

/// 清理 Windows 非法文件名字符，并限制长度。
pub fn sanitize_filename(title: &str) -> String {
    let mut out = String::new();
    for ch in title.chars() {
        let c = match ch {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if (c as u32) < 32 => ' ',
            c => c,
        };
        out.push(c);
    }
    let trimmed = out.trim().trim_end_matches('.').to_string();
    // 控制路径长度
    let mut s: String = trimmed.chars().take(80).collect();
    if s.is_empty() {
        s = "未命名文章".to_string();
    }
    s
}

/// 生成不重复的输出路径 `<目录>/<基础名>(N).<扩展名>`，自动创建目录。
pub fn dedup_path(dir: &Path, base: &str, ext: &str) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("无法创建输出目录：{}", dir.display()))?;
    let mut path = dir.join(format!("{base}.{ext}"));
    let mut n = 2u32;
    while path.exists() {
        path = dir.join(format!("{base}({n}).{ext}"));
        n += 1;
    }
    Ok(path)
}

/// 将内容写入 `<目录>/<标题>.txt`，重名时自动追加 `(2)`、`(3)`……
/// 返回实际写入的文件路径。
pub fn write_article_txt(
    dir: &Path,
    title: &str,
    content: &str,
    encoding: OutputEncoding,
) -> anyhow::Result<PathBuf> {
    let base = sanitize_filename(title);
    let path = dedup_path(dir, &base, "txt")?;

    let bytes: Vec<u8> = match encoding {
        OutputEncoding::Utf8 => content.as_bytes().to_vec(),
        OutputEncoding::Utf8Bom => {
            let mut v = vec![0xEF, 0xBB, 0xBF];
            v.extend_from_slice(content.as_bytes());
            v
        }
        OutputEncoding::Gb18030 => {
            let (enc, _, had_errors) = encoding_rs::GB18030.encode(content);
            if had_errors {
                // 个别字符无法映射时退回 UTF-8，避免静默丢字
                content.as_bytes().to_vec()
            } else {
                enc.into_owned()
            }
        }
    };
    std::fs::write(&path, &bytes)
        .with_context(|| format!("写入文件失败：{}", path.display()))?;
    // 记入持久化导出索引（用于精确迁移与启动校验）
    crate::export_index::record(&path);
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_illegal_chars() {
        assert_eq!(
            sanitize_filename("2024级新生报到：须知/*指南"),
            "2024级新生报到：须知--指南"
        );
        assert_eq!(sanitize_filename("a<b>c|d?e\"f*g"), "a-b-c-d-e-f-g");
    }

    #[test]
    fn sanitize_empty_title() {
        assert_eq!(sanitize_filename("   "), "未命名文章");
    }
}

/// 输出目录中已导出的文件扩展名（迁移时只处理这些，不碰其他文件）。
const EXPORT_EXTS: [&str; 2] = ["txt", "docx"];

fn is_exported_file(path: &std::path::Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| EXPORT_EXTS.contains(&e.to_ascii_lowercase().as_str()))
            .unwrap_or(false)
}

/// 统计目录下（仅顶层）的导出文件数量（.txt / .docx）。
pub fn count_exported_files(dir: &Path) -> usize {
    match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .flatten()
            .filter(|e| is_exported_file(&e.path()))
            .count(),
        Err(_) => 0,
    }
}

/// 把旧输出目录中**由本工具导出过**的文件迁移到新目录。
/// `allowed`：允许迁移的具体文件（来自持久化导出索引），不在其中的文件一律不动——
/// 即使它恰好是 txt/docx（例如用户自己放在该目录的文档）。
/// 重名自动避让；跨盘（rename 失败）自动改为复制后删除。
pub fn migrate_indexed_files(
    old_dir: &Path,
    new_dir: &Path,
    allowed: &std::collections::HashSet<PathBuf>,
) -> anyhow::Result<Vec<(PathBuf, PathBuf)>> {
    let mut moved = Vec::new();
    if !old_dir.exists() || old_dir == new_dir {
        return Ok(moved);
    }
    std::fs::create_dir_all(new_dir)
        .with_context(|| format!("无法创建新输出目录：{}", new_dir.display()))?;

    let entries = std::fs::read_dir(old_dir)
        .with_context(|| format!("读取旧输出目录失败：{}", old_dir.display()))?;

    for entry in entries.flatten() {
        let src_path = entry.path();
        if !is_exported_file(&src_path) {
            continue; // 只迁移 txt/docx
        }
        // 必须属于"本工具导出索引"中的文件，避免误动用户自己的文档
        let key = src_path.display().to_string().to_lowercase();
        let tracked = allowed
            .iter()
            .any(|p| p.display().to_string().to_lowercase() == key);
        if !tracked {
            continue;
        }
        let name = match src_path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        let (stem, ext) = match name.rsplit_once('.') {
            Some((s, e)) => (s.to_string(), e.to_string()),
            None => continue,
        };
        // 新目录中重名避让
        let dest = dedup_path(new_dir, &stem, &ext)?;

        // 优先 rename；跨盘失败时退回复制+删除
        if std::fs::rename(&src_path, &dest).is_err() {
            std::fs::copy(&src_path, &dest)
                .with_context(|| format!("复制失败：{}", src_path.display()))?;
            let _ = std::fs::remove_file(&src_path);
        }
        moved.push((src_path, dest));
    }
    Ok(moved)
}

#[cfg(test)]
mod migrate_tests {
    use super::*;

    fn touch(dir: &Path, name: &str, content: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), content).unwrap();
    }

    #[test]
    fn migrates_only_txt_and_docx() {
        let base = std::env::temp_dir().join(format!("wx_mig_{}", std::process::id()));
        let old = base.join("old");
        let new = base.join("new");
        touch(&old, "文章一.txt", "a");
        touch(&old, "文章二.docx", "b");
        touch(&old, "app.js", "j"); // 不应迁移
        touch(&old, "note.md", "m"); // 不应迁移

        let allowed: std::collections::HashSet<PathBuf> = vec![
            old.join("文章一.txt"),
            old.join("文章二.docx"),
        ]
        .into_iter()
        .collect();
        let moved = migrate_indexed_files(&old, &new, &allowed).unwrap();
        assert_eq!(moved.len(), 2, "只应迁移索引中的 txt/docx");
        assert!(new.join("文章一.txt").exists());
        assert!(new.join("文章二.docx").exists());
        assert!(!new.join("app.js").exists());
        // 原位置的导出文件已移走，其他文件保留
        assert!(!old.join("文章一.txt").exists());
        assert!(old.join("app.js").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn avoids_name_collision() {
        let base = std::env::temp_dir().join(format!("wx_mig_c_{}", std::process::id()));
        let old = base.join("old");
        let new = base.join("new");
        touch(&old, "同名.txt", "old-content");
        touch(&new, "同名.txt", "existing");

        let allowed: std::collections::HashSet<PathBuf> =
            vec![old.join("同名.txt")].into_iter().collect();
        let moved = migrate_indexed_files(&old, &new, &allowed).unwrap();
        assert_eq!(moved.len(), 1);
        // 原文件保留，新文件以 (2) 命名
        assert_eq!(
            std::fs::read_to_string(new.join("同名.txt")).unwrap(),
            "existing"
        );
        assert!(new.join("同名(2).txt").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn count_exported_files_works() {
        let base = std::env::temp_dir().join(format!("wx_cnt_{}", std::process::id()));
        touch(&base, "a.txt", "");
        touch(&base, "b.docx", "");
        touch(&base, "c.js", "");
        assert_eq!(count_exported_files(&base), 2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn ignores_unindexed_files() {
        // 目录里有用户自己的 txt，但不在索引中 → 不迁移
        let base = std::env::temp_dir().join(format!("wx_mig_u_{}", std::process::id()));
        let old = base.join("old");
        let new = base.join("new");
        touch(&old, "导出文章.txt", "ours");
        touch(&old, "用户自己的备忘.txt", "user");

        let allowed: std::collections::HashSet<PathBuf> =
            vec![old.join("导出文章.txt")].into_iter().collect();
        let moved = migrate_indexed_files(&old, &new, &allowed).unwrap();
        assert_eq!(moved.len(), 1);
        assert!(new.join("导出文章.txt").exists());
        assert!(!new.join("用户自己的备忘.txt").exists(), "未索引文件不应被迁移");
        assert!(old.join("用户自己的备忘.txt").exists(), "未索引文件应原地保留");

        let _ = std::fs::remove_dir_all(&base);
    }
}
