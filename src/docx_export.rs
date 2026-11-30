//! 文档模式：把提取出的正文 HTML 排版导出为 Word（.docx）。
//!
//! 内容模型：把清洗后的正文展平为“段落文本 / 图片”序列（图片下载后内嵌，
//! webp 自动转 PNG），标题居中加粗置顶；图片沿用源码模式的宽度上限（EMU 换算）。

use crate::fsio;
use anyhow::{Context, Result};
use docx_rs::{AlignmentType, Docx, Pic, Run};
use regex::Regex;
use scraper::{ElementRef, Html, Node};
use std::path::{Path, PathBuf};

/// 展平后的内容项。
#[derive(Debug, Clone, PartialEq)]
enum Item {
    /// 段落文本（\n 表示换行）
    Text(String),
    /// 图片链接
    Image(String),
}

/// 可直接写入 docx 的内容项。
enum ReadyItem {
    Text(String),
    Image(Pic),
}

const BLOCK_TAGS: [&str; 17] = [
    "p", "section", "div", "h1", "h2", "h3", "h4", "h5", "h6", "li", "ul", "ol",
    "blockquote", "table", "tr", "td", "figure",
];

/// 微信防盗链占位图（“此图片来自微信公众平台 未经允许不可引用”）的 MD5。
/// 命中的图片说明源站已不可引用（浏览器中显示的也是占位图），文档模式跳过不嵌入。
const WX_PLACEHOLDER_MD5: &str = "5e3bcd3fb1d6039d7e3a99103839f069";

fn is_wechat_placeholder(bytes: &[u8]) -> bool {
    use md5::{Digest, Md5};
    let mut hasher = Md5::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    hex == WX_PLACEHOLDER_MD5
}

// ---------------- HTML 展平 ----------------

/// 把清洗后的正文 HTML 展平为“段落文本 / 图片链接”序列。
fn parse_items(content_html: &str) -> Vec<Item> {
    let doc = Html::parse_fragment(content_html);
    let root = doc.root_element();
    let mut items = Vec::new();
    let mut buf = String::new();
    walk_node(root, &mut items, &mut buf);
    flush(&mut buf, &mut items);
    items
}

fn walk_node(node: ElementRef<'_>, items: &mut Vec<Item>, buf: &mut String) {
    for child in node.children() {
        match child.value() {
            Node::Text(t) => {
                buf.push_str(&t.text);
            }
            Node::Element(_) => {
                if let Some(child_el) = ElementRef::wrap(child) {
                    walk_element(child_el, items, buf);
                }
            }
            _ => {}
        }
    }
}

/// 读取 style 中某属性以 px 结尾的数值。
fn style_dim_px(style: &str, prop: &str) -> Option<f64> {
    let pat = if prop.eq_ignore_ascii_case("width") {
        r"(?i)(?:^|[;\s])width\s*:\s*([0-9.]+)px"
    } else {
        r"(?i)(?:^|[;\s])height\s*:\s*([0-9.]+)px"
    };
    let re = Regex::new(pat).ok()?;
    let c = re.captures(style)?;
    c.get(1)?.as_str().parse::<f64>().ok()
}

/// 是否为“横线/色条”类装饰元素：声明了极小固定高度（≤6px）。
fn is_thin_bar_style(style: &str) -> bool {
    style_dim_px(style, "height").map(|h| h <= 6.0).unwrap_or(false)
}

/// img 是否为分隔线/装饰小元素（极小高度或极小宽度，style 或 data-w/h 判定）。
fn is_decoration_img(el: ElementRef<'_>) -> bool {
    let v = el.value();
    let style = v.attr("style").unwrap_or("");
    if is_thin_bar_style(style) {
        return true;
    }
    if style_dim_px(style, "width").map(|w| w <= 6.0).unwrap_or(false) {
        return true;
    }
    for (attr, limit) in [("data-h", 6.0f64), ("data-w", 6.0f64)] {
        if let Some(n) = v.attr(attr).and_then(|s| s.parse::<f64>().ok()) {
            if n <= limit {
                return true;
            }
        }
    }
    false
}

fn walk_element(el: ElementRef<'_>, items: &mut Vec<Item>, buf: &mut String) {
    let name = el.value().name().to_ascii_lowercase();
    match name.as_str() {
        "script" | "style" | "noscript" => return,
        "br" => {
            buf.push('\n');
            return;
        }
        "img" => {
            flush(buf, items);
            // 分隔线/装饰小元素不进入文档
            if !is_decoration_img(el) {
                if let Some(src) = el.value().attr("src") {
                    if !src.trim().is_empty() {
                        items.push(Item::Image(src.trim().to_string()));
                    }
                }
            }
            return;
        }
        "hr" => {
            flush(buf, items);
            return;
        }
        _ => {}
    }

    // CSS 分隔线/色条：极小固定高度且无文字 → 文档模式不导出
    if let Some(style) = el.value().attr("style") {
        if is_thin_bar_style(style) && node_text(el).trim().is_empty() {
            return;
        }
    }

    // 纯背景图块（CSS 排版图片）：style 带 background-image 且块内无文字、无 img
    if let Some(url) = background_image_url(el) {
        if node_text(el).trim().is_empty() && !has_descendant_img(el) {
            flush(buf, items);
            items.push(Item::Image(url));
            return;
        }
    }

    if BLOCK_TAGS.contains(&name.as_str()) {
        // 块级元素：进出各形成一次段落边界
        flush(buf, items);
        walk_node(el, items, buf);
        flush(buf, items);
    } else {
        // 行内元素（span/strong/a…）：继续收集，不打断段落
        walk_node(el, items, buf);
    }
}

/// 提取元素自身 style 里的 background-image 链接。
fn background_image_url(el: ElementRef<'_>) -> Option<String> {
    let style = el.value().attr("style")?;
    let re = Regex::new(r#"(?i)background-image\s*:\s*url\(\s*["']?([^)"'\s]+)"#).ok()?;
    let url = re.captures(style)?.get(1)?.as_str().trim().to_string();
    if url.is_empty() {
        None
    } else {
        Some(url)
    }
}

fn has_descendant_img(el: ElementRef<'_>) -> bool {
    let mut stack: Vec<ego_tree::NodeRef<'_, Node>> = el.children().collect();
    while let Some(node) = stack.pop() {
        match node.value() {
            Node::Element(e) => {
                if e.name().eq_ignore_ascii_case("img") {
                    return true;
                }
                for c in node.children() {
                    stack.push(c);
                }
            }
            _ => {}
        }
    }
    false
}

fn node_text(el: ElementRef<'_>) -> String {
    el.text().collect::<String>()
}

/// 把缓冲文本折叠空白后写入 items。\n 保留为段内换行（生成 docx 时转软换行）。
fn flush(buf: &mut String, items: &mut Vec<Item>) {
    let content = buf.replace('\u{a0}', " ");
    buf.clear();
    let joined: Vec<String> = content
        .split('\n')
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    let text = joined.join("\n").trim().to_string();
    if !text.is_empty() {
        items.push(Item::Text(text));
    }
}

// ---------------- 图片处理 ----------------

/// 显示尺寸：宽度超过上限时等比缩到上限（0 = 不限制）。
fn display_size(w: u32, h: u32, cap_px: u32) -> (u32, u32) {
    let (w, h) = if w == 0 || h == 0 { (600, 400) } else { (w, h) };
    if cap_px > 0 && w > cap_px {
        let nh = ((h as u64 * cap_px as u64) / w as u64).max(1) as u32;
        (cap_px, nh)
    } else {
        (w, h)
    }
}

/// 把任意格式的图片字节解码并转成 PNG，再构造 docx 图片元素。
/// 注意：不使用 docx-rs 的 `Pic::new`（内部对非法图片会 panic，导致整批任务卡死），
/// 这里任何解码失败都返回 None，由调用方计入"跳过"。
fn make_pic(bytes: &[u8], cap_px: u32) -> Option<Pic> {
    // 快路径：原图就是 PNG → 直接使用原字节（不解码、不重编码，省掉最大的一块 CPU）
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) && bytes.len() > 24 {
        let nw = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let nh = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        let (w, h) = display_size(nw, nh, cap_px);
        return Some(Pic::new_with_dimensions(bytes.to_vec(), w, h));
    }
    // 其他格式（jpg/gif/webp）：解码后以"快速压缩"重编码为 PNG
    let img = image::load_from_memory(bytes).ok()?;
    let (nw, nh) = image::GenericImageView::dimensions(&img);
    let (w, h) = display_size(nw, nh, cap_px);
    let rgba = img.to_rgba8();
    let mut png = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new_with_quality(
        &mut png,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::NoFilter,
    );
    use image::ImageEncoder;
    encoder
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    Some(Pic::new_with_dimensions(png, w, h))
}

const IMG_CONCURRENCY: usize = 6;

fn realize(
    items: &[Item],
    _client: &reqwest::blocking::Client,
    cap_px: u32,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<(Vec<ReadyItem>, usize)> {
    // 图片下载用独立轻量客户端：单次尝试（不重试）、20 秒超时，坏 URL 快速跳过
    let img_client = reqwest::blocking::Client::builder()
        .user_agent(crate::net::DESKTOP_UA)
        .timeout(std::time::Duration::from_secs(20))
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .context("构建图片下载客户端失败")?;

    // 收集待下载图片（索引, URL）
    let targets: Vec<(usize, String)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, it)| match it {
            Item::Image(url) => Some((i, url.clone())),
            _ => None,
        })
        .collect();

    // 并行下载（分块交给 IMG_CONCURRENCY 个线程）
    let mut fetched: std::collections::HashMap<usize, Vec<u8>> = std::collections::HashMap::new();
    if !targets.is_empty() {
        let total_imgs = targets.len();
        let done_imgs = std::sync::atomic::AtomicUsize::new(0);
        let per = (targets.len() + IMG_CONCURRENCY - 1) / IMG_CONCURRENCY;
        let mut merged: Vec<(usize, Option<Vec<u8>>)> = Vec::new();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for chunk in targets.chunks(per.max(1)) {
                let client_ref = &img_client;
                let done_ref = &done_imgs;
                handles.push(scope.spawn(move || {
                    let mut v: Vec<(usize, Option<Vec<u8>>)> = Vec::with_capacity(chunk.len());
                    for (idx, url) in chunk {
                        let bytes = client_ref
                            .get(url)
                            .send()
                            .and_then(|r| r.error_for_status())
                            .and_then(|r| r.bytes())
                            .ok()
                            .map(|b| b.to_vec());
                        v.push((*idx, bytes));
                        let n = done_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        progress(n, total_imgs);
                    }
                    v
                }));
            }
            for h in handles {
                match h.join() {
                    Ok(v) => merged.extend(v),
                    Err(_) => { /* 该块线程异常，图片按失败处理 */ }
                }
            }
        });
        for (idx, bytes) in merged {
            if let Some(b) = bytes {
                fetched.insert(idx, b);
            }
        }
    }

    let mut out = Vec::new();
    let mut skipped = 0usize;
    for (i, it) in items.iter().enumerate() {
        match it {
            Item::Text(t) => out.push(ReadyItem::Text(t.clone())),
            Item::Image(_) => match fetched.remove(&i) {
                Some(bytes) => {
                    if is_wechat_placeholder(&bytes) {
                        skipped += 1; // 微信防盗链占位图，不嵌入
                        continue;
                    }
                    match make_pic(&bytes, cap_px) {
                        Some(pic) => out.push(ReadyItem::Image(pic)),
                        None => skipped += 1, // 非图片内容/解码失败，跳过
                    }
                }
                None => skipped += 1, // 下载失败
            },
        }
    }
    Ok((out, skipped))
}

// ---------------- 生成 docx ----------------

fn build_docx_file(title: &str, items: Vec<ReadyItem>, path: &Path) -> Result<()> {
    let mut docx = Docx::new();
    // 标题：居中加粗 20pt
    docx = docx.add_paragraph(
        docx_rs::Paragraph::new()
            .add_run(Run::new().bold().size(40).add_text(title))
            .align(AlignmentType::Center),
    );
    for it in items {
        match it {
            ReadyItem::Text(text) => {
                // 文本内 \n 转换行；正文段落首行缩进 2 字符（480 twips = 12pt × 2）
                let mut run = Run::new().size(24);
                for (i, seg) in text.split('\n').enumerate() {
                    if i > 0 {
                        run = run.add_break(docx_rs::BreakType::TextWrapping);
                    }
                    run = run.add_text(seg);
                }
                docx = docx.add_paragraph(
                    docx_rs::Paragraph::new()
                        .add_run(run)
                        .indent(
                            None,
                            Some(docx_rs::SpecialIndentType::FirstLine(480)),
                            None,
                            None,
                        ),
                );
            }
            ReadyItem::Image(pic) => {
                docx = docx.add_paragraph(
                    docx_rs::Paragraph::new()
                        .add_run(Run::new().add_image(pic))
                        .align(AlignmentType::Center),
                );
            }
        }
    }
    let mut file = std::fs::File::create(path)
        .with_context(|| format!("创建文件失败：{}", path.display()))?;
    docx.build()
        .pack(&mut file)
        .map_err(|e| anyhow::anyhow!("生成 docx 失败：{e}"))?;
    Ok(())
}

/// 文档模式导出入口：返回 (文件路径, 下载失败的图片数)。
pub fn export_docx(
    client: &reqwest::blocking::Client,
    title: &str,
    content_html: &str,
    out_dir: &Path,
    img_cap_px: u32,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<(PathBuf, usize)> {
    let items = parse_items(content_html);
    let (ready, skipped) = realize(&items, client, img_cap_px, progress)?;
    let base = fsio::sanitize_filename(title);
    let path = fsio::dedup_path(out_dir, &base, "docx")?;
    build_docx_file(title, ready, &path)
        .with_context(|| format!("写入 Word 失败：{}", path.display()))?;
    // 记入持久化导出索引（用于精确迁移与启动校验）
    crate::export_index::record(&path);
    Ok((path, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_items_paragraphs_and_inline_image() {
        let html = r#"<p>第一段文字。</p><p>第二段 <img src="https://mmbiz.qpic.cn/u1.jpg"> 继续文字。</p>"#;
        let items = parse_items(html);
        assert_eq!(
            items,
            vec![
                Item::Text("第一段文字。".to_string()),
                Item::Text("第二段".to_string()),
                Item::Image("https://mmbiz.qpic.cn/u1.jpg".to_string()),
                Item::Text("继续文字。".to_string()),
            ]
        );
    }

    #[test]
    fn parse_items_nested_sections_not_merged() {
        let html = r#"<section><section><p>段落一的内容。</p><p>段落二的内容。</p></section></section>"#;
        let items = parse_items(html);
        assert_eq!(
            items,
            vec![
                Item::Text("段落一的内容。".to_string()),
                Item::Text("段落二的内容。".to_string()),
            ]
        );
    }

    #[test]
    fn parse_items_br_makes_line_break_within_paragraph() {
        let html = r#"<p>第一行<br>第二行</p>"#;
        let items = parse_items(html);
        assert_eq!(items, vec![Item::Text("第一行\n第二行".to_string())]);
    }

    #[test]
    fn parse_items_background_image_block() {
        let html = r#"<section style="background-image: url(https://mmbiz.qpic.cn/bg.jpg);height: 100px;"></section><p>正文段落。</p>"#;
        let items = parse_items(html);
        assert_eq!(
            items,
            vec![
                Item::Image("https://mmbiz.qpic.cn/bg.jpg".to_string()),
                Item::Text("正文段落。".to_string()),
            ]
        );
    }

    #[test]
    fn parse_items_inline_spans_join_into_one_paragraph() {
        let html = r#"<p><span>部分一</span><strong>部分二</strong> 部分三</p>"#;
        let items = parse_items(html);
        assert_eq!(items, vec![Item::Text("部分一部分二 部分三".to_string())]);
    }

    #[test]
    fn display_size_caps_width_proportionally() {
        assert_eq!(display_size(1080, 720, 500), (500, 333));
        assert_eq!(display_size(400, 300, 500), (400, 300)); // 未超限不动
        assert_eq!(display_size(1080, 720, 0), (1080, 720)); // 0 = 不限制
        assert_eq!(display_size(0, 0, 500), (500, 333)); // 未知尺寸兜底后仍按上限裁剪
    }

    #[test]
    fn build_docx_produces_zip_bytes() {
        let items = vec![ReadyItem::Text("测试段落。".to_string())];
        let path = std::env::temp_dir().join(format!("wx_docx_test_{}.docx", std::process::id()));
        build_docx_file("测试文章标题", items, &path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"), "docx 应为 zip 结构");
        assert!(bytes.len() > 1000);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn build_docx_with_image() {
        // 用 image crate 生成一张 2x1 PNG，验证图片可嵌入（走 make_pic 安全路径）
        let img = image::DynamicImage::new_rgb8(2, 1);
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        let bytes = buf.into_inner();
        let pic = make_pic(&bytes, 500).expect("PNG 应能转换为 docx 图片");
        let items = vec![ReadyItem::Text("带图段落前的文字。".to_string()), ReadyItem::Image(pic)];
        let path = std::env::temp_dir().join(format!("wx_docx_img_{}.docx", std::process::id()));
        build_docx_file("图文测试", items, &path).unwrap();
        let raw = std::fs::read(&path).unwrap();
        assert!(raw.starts_with(b"PK\x03\x04"));
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod thin_bar_tests {
    use super::*;

    #[test]
    fn thin_divider_img_not_exported() {
        let html = r#"<p>开头正文，足够长的有效文字。</p>
            <img src="https://mmbiz.qpic.cn/line.png" style="width: 100%;height: 1px;">
            <img src="https://mmbiz.qpic.cn/line2.png" data-w="640" data-h="2">
            <p>后续正文，足够长的有效文字。</p>"#;
        let items = parse_items(html);
        assert_eq!(
            items,
            vec![
                Item::Text("开头正文，足够长的有效文字。".to_string()),
                Item::Text("后续正文，足够长的有效文字。".to_string()),
            ]
        );
    }

    #[test]
    fn thin_color_bar_and_bg_line_not_exported() {
        let html = r#"<p>开头正文，足够长的有效文字。</p>
            <section style="background-color: rgb(51, 66, 102);height: 1px;"><svg viewBox="0 0 1 1"></svg></section>
            <section style="background-image: url(https://mmbiz.qpic.cn/line3.png);height: 2px;"></section>
            <p>后续正文，足够长的有效文字。</p>"#;
        let items = parse_items(html);
        assert_eq!(
            items,
            vec![
                Item::Text("开头正文，足够长的有效文字。".to_string()),
                Item::Text("后续正文，足够长的有效文字。".to_string()),
            ]
        );
    }

    #[test]
    fn bg_photo_with_normal_height_kept() {
        let html = r#"<p>开头正文，足够长的有效文字。</p>
            <section style="background-image: url(https://mmbiz.qpic.cn/photo.jpg);height: auto;"><svg viewBox="0 0 1 1" style="width:100%;"></svg></section>
            <p>后续正文。</p>"#;
        let items = parse_items(html);
        assert_eq!(
            items,
            vec![
                Item::Text("开头正文，足够长的有效文字。".to_string()),
                Item::Image("https://mmbiz.qpic.cn/photo.jpg".to_string()),
                Item::Text("后续正文。".to_string()),
            ]
        );
    }

    #[test]
    fn normal_sized_img_kept() {
        let html = r#"<p>正文段落。<img src="https://mmbiz.qpic.cn/normal.jpg" style="width: 500px;height: 300px;"></p>"#;
        let items = parse_items(html);
        assert_eq!(
            items,
            vec![
                Item::Text("正文段落。".to_string()),
                Item::Image("https://mmbiz.qpic.cn/normal.jpg".to_string()),
            ]
        );
    }

    #[test]
    fn make_pic_rejects_non_image() {
        // 非图片内容必须返回 None（而不是 panic），这是批量卡死的原根因
        assert!(make_pic(b"<html>error page</html>", 500).is_none());
        assert!(make_pic(&[0u8; 100], 500).is_none());
    }

    #[test]
    fn make_pic_png_fast_path() {
        let img = image::DynamicImage::new_rgb8(4, 2);
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        let bytes = buf.into_inner();
        let pic = make_pic(&bytes, 500).expect("PNG 快路径应成功");
        // 仅验证可构造（尺寸断言依赖内部字段，不做）
        drop(pic);
    }
}
