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
