//! 分阶段耗时探针：抓取 / 解析 / 图片下载 / docx 生成各占多少。
use std::time::Instant;
use wx_article_extractor::config::ExtractRules;
use wx_article_extractor::{docx_export, extract, net};

fn main() {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "https://mp.weixin.qq.com/s/QWPtLlGi4UEbbg-OF4KvBg".to_string());
    let out = "target/stage_out";
    let _ = std::fs::create_dir_all(out);

    let client = net::build_client().expect("client");

    // 1) 抓取
    let t0 = Instant::now();
    let html = net::get_text(&client, &url).expect("fetch");
    let t_fetch = t0.elapsed();

    // 2) 解析 + 清洗
    let t1 = Instant::now();
    let ex = extract::extract_from_html(&html, &ExtractRules::default()).expect("parse");
    let t_parse = t1.elapsed();

    // 3) 文档生成（含图片下载 + 解码 + docx 写入）
    let t2 = Instant::now();
    let (path, skipped) = docx_export::export_docx(
        &client,
        &ex.title,
        &ex.content_html,
        std::path::Path::new(out),
        500,
        &|_, _| {},
    )
    .expect("docx");
    let t_docx = t2.elapsed();

    println!("HTML 大小: {} KB", html.len() / 1024);
    println!("1) 抓取页面:      {:?}", t_fetch);
    println!("2) 解析+清洗:     {:?}", t_parse);
    println!("3) docx 生成:     {:?}（跳过 {skipped} 张图）", t_docx);
    println!("   总计:          {:?}", t0.elapsed());
    println!("产物: {}", path.display());
    let _ = std::fs::remove_file(&path);
}
