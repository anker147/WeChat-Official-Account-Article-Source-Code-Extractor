//! 程序入口：默认启动 GUI；`--url` 参数为无界面单篇提取（便于脚本/测试）。

use wx_article_extractor::{app, config, extract, fsio, login, net};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1] == "--url" {
        if let Err(e) = run_headless(&args) {
            eprintln!("提取失败：{e:#}");
            std::process::exit(1);
        }
        return;
    }
    if args.len() >= 2 && args[1] == "--login-window" {
        // 登录子进程入口：承载 WebView2 登录窗口，结果输出到 stdout
        login::run_login_window_standalone();
        return;
    }
    if args.len() >= 2 && args[1] == "--help" {
        print_help();
        return;
    }
    run_gui();
}

fn print_help() {
    println!(
        "微信公众号推文源码提取工具\n\
         \n\
         用法：\n\
           直接双击运行            打开图形界面\n\
           {name} --url <链接> --out <输出目录> [--enc utf8|bom|gb18030]\n\
                            [--start <起始关键词>] [--end <关键词1,关键词2>]\n\
                            [--no-skip-front] [--drop-iframes] [--img-max-width <px>]\n\
                            [--doc  导出为 Word 文档（默认导出源码 txt）]\n\
         \n\
         示例：\n\
           {name} --url https://mp.weixin.qq.com/s/xxxx --out D:\\推文源码 --enc gb18030",
        name = "wx-article-extractor.exe"
    );
}

/// 无界面模式：提取单篇文章到指定目录。
fn run_headless(args: &[String]) -> anyhow::Result<()> {
    let mut url: Option<String> = None;
    let mut out: Option<String> = None;
    let mut enc = config::OutputEncoding::Utf8;
    let mut doc_mode = false;
    let mut rules = config::ExtractRules::default();

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--url" => {
                i += 1;
                url = args.get(i).cloned();
            }
            "--doc" => doc_mode = true,
            "--out" => {
                i += 1;
                out = args.get(i).cloned();
            }
            "--enc" => {
                i += 1;
                enc = match args.get(i).map(|s| s.as_str()) {
                    Some("utf8") => config::OutputEncoding::Utf8,
                    Some("bom") => config::OutputEncoding::Utf8Bom,
                    Some("gb18030") => config::OutputEncoding::Gb18030,
                    _ => anyhow::bail!("--enc 仅支持 utf8 / bom / gb18030"),
                };
            }
            "--start" => {
                i += 1;
                rules.start_keyword = args.get(i).cloned().unwrap_or_default();
            }
            "--end" => {
                i += 1;
                rules.end_keywords = args
                    .get(i)
                    .map(|s| {
                        s.split(',')
                            .map(|k| k.trim().to_string())
                            .filter(|k| !k.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
            }
            "--no-skip-front" => rules.auto_skip_front = false,
            "--drop-iframes" => rules.drop_iframes = true,
            "--img-max-width" => {
                i += 1;
                rules.img_max_width_px = args
                    .get(i)
                    .and_then(|s| s.parse::<u32>().ok())
                    .ok_or_else(|| anyhow::anyhow!("--img-max-width 需要一个数字（px），0 表示不限制"))?;
            }
            other => anyhow::bail!("未知参数：{other}（用 --help 查看用法）"),
        }
        i += 1;
    }

    let url = url.ok_or_else(|| anyhow::anyhow!("缺少 --url 参数"))?;
    let out = out.ok_or_else(|| anyhow::anyhow!("缺少 --out 参数"))?;

    let client = net::build_client()?;
    let extracted = extract::fetch_and_extract(&client, &url, &rules)?;
    let path = if doc_mode {
        let (path, skipped) = wx_article_extractor::docx_export::export_docx(
            &client,
            &extracted.title,
            &extracted.content_html,
            std::path::Path::new(&out),
            rules.img_max_width_px,
            &|_, _| {},
        )?;
        if skipped > 0 {
            println!("注意：{skipped} 张图片无法获取（下载失败或微信防盗链占位图），未嵌入文档");
        }
        path
    } else {
        fsio::write_article_txt(
            std::path::Path::new(&out),
            &extracted.title,
            &extracted.content_html,
            enc,
        )?
    };
    println!("标题：{}", extracted.title);
    println!("已保存：{}", path.display());
    Ok(())
}

fn run_gui() {
    // 双击启动时系统会为本程序分配一个控制台窗口（黑框），GUI 模式下释放它。
    // --url / --login-window 模式不经过这里，命令行输出不受影响。
    #[cfg(windows)]
    detach_console();

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1050.0, 720.0])
        .with_title("微信公众号推文源码提取工具");
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        "微信公众号推文源码提取工具",
        options,
        Box::new(|cc| {
            install_cjk_fonts(&cc.egui_ctx);
            Ok(Box::new(app::App::new(cc)))
        }),
    );
    if let Err(e) = result {
        eprintln!("GUI 启动失败：{e}");
        std::process::exit(1);
    }
}

/// 释放当前进程的控制台（GUI 模式下隐藏双击启动时的黑框）。
#[cfg(windows)]
fn detach_console() {
    extern "system" {
        fn FreeConsole() -> i32;
    }
    unsafe {
        FreeConsole();
    }
}

/// 加载系统中文字体（微软雅黑 → 黑体 → 宋体 → 等线），保证界面中文正常显示。
fn install_cjk_fonts(ctx: &eframe::egui::Context) {    const CANDIDATES: [&str; 5] = ["msyh.ttc", "msyhbd.ttc", "simhei.ttf", "simsun.ttc", "Deng.ttf"];
    for name in CANDIDATES {
        let path = std::path::Path::new(r"C:\Windows\Fonts").join(name);
        if let Ok(bytes) = std::fs::read(&path) {
            let font_key = format!("cjk-{name}");
            let mut fonts = eframe::egui::FontDefinitions::default();
            fonts
                .font_data
                .insert(font_key.clone(), eframe::egui::FontData::from_owned(bytes));
            if let Some(proportional) = fonts.families.get_mut(&eframe::egui::FontFamily::Proportional) {
                proportional.insert(0, font_key.clone());
            }
            if let Some(mono) = fonts.families.get_mut(&eframe::egui::FontFamily::Monospace) {
                mono.push(font_key);
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
    // 找不到中文字体时使用默认字体（界面文字可能显示为方块，但功能不受影响）
}

/// 加载应用图标（嵌入资源里的 assets/app.ico），供窗口与任务栏显示。
fn load_app_icon() -> Option<eframe::egui::IconData> {
    let bytes = include_bytes!("../assets/app.ico");
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    Some(eframe::egui::IconData {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}
