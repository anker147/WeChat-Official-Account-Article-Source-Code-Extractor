//! 登录凭证抓取：在**独立子进程**中打开 mp.weixin.qq.com 登录窗口（tao + wry / WebView2）。
//!
//! 为什么用独立进程：GUI 主程序（eframe/winit）与 tao 事件循环共存于同一进程时，
//! 两套窗口/消息循环会在原生层相互干扰导致闪退。改为同一 exe 以 `--login-window`
//! 参数启动子进程承载登录窗口，登录成功后把 Cookie/token 以 JSON 打到 stdout，
//! 由主进程读取——进程级隔离，子进程崩溃也不影响主程序。

use anyhow::{anyhow, Result};
use serde_json::json;
use std::io::Write;
use std::sync::mpsc::Sender;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::WindowBuilder;
use wry::WebViewBuilder;

/// 轮询信号（事件循环 UserEvent 载荷）
struct LoginTick;

/// 登录窗口抓到的凭证。
#[derive(Debug, Clone)]
pub struct LoginOutcome {
    pub cookie: String,
    /// 从页面 URL 抓到的 token；可能为空（GUI 侧随后自动补取）。
    pub token: String,
}

/// WebView2 默认用户数据目录：`<exe 所在目录>\<exe 文件名>.WebView2`
/// （Cookie、LocalStorage 等登录态都存在这里）。
pub fn profile_dir() -> std::path::PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "wx-article-extractor.exe".to_string());
    exe.parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join(format!("{name}.WebView2"))
}

/// 清除浏览器登录态：删除 WebView2 用户数据目录（含所有 Cookie / 存储）。
/// 用于"切换账号"：不清除的话旧会话仍有效，登录窗口会立刻判定已登录并自动关闭。
pub fn clear_browser_session() -> anyhow::Result<()> {
    let dir = profile_dir();
    if !dir.exists() {
        return Ok(());
    }
    let mut last_err = String::new();
    for _ in 0..10 {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = e.to_string();
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
        }
    }
    Err(anyhow!(
        "清除浏览器登录态失败（文件被占用）：{}；请关闭本软件的所有窗口后重试，或手动删除目录 {}",
        last_err,
        dir.display()
    ))
}

/// 子进程入口：`--login-window` 参数调用。
/// 打开登录窗口 → 轮询登录态 → 结果写入 `--result` 指定的文件（同时打印 stdout 兜底）。
pub fn run_login_window_standalone() {
    // 调试日志：每次启动清空重写，记录每轮轮询状态（%TEMP%\wx_login_debug.log）
    let dbg_path = std::env::temp_dir().join("wx_login_debug.log");
    let _ = std::fs::write(
        &dbg_path,
        format!("[start] {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S")),
    );

    let args: Vec<String> = std::env::args().collect();
    let result_file = args
        .iter()
        .position(|a| a == "--result")
        .and_then(|i| args.get(i + 1))
        .cloned();
    // --fresh：先清除上一次的浏览器登录态（切换账号场景），再打开扫码页
    if args.iter().any(|a| a == "--fresh") {
        match clear_browser_session() {
            Ok(()) => dbg_log_to(&dbg_path, "[fresh] 已清除浏览器登录态"),
            Err(e) => dbg_log_to(&dbg_path, &format!("[fresh] 清除登录态失败：{e:#}")),
        }
    }

    let result = run_login_window();
    let payload = match result {
        Ok(outcome) => json!({
            "cookie": outcome.cookie,
            "token": outcome.token,
        }),
        Err(e) => json!({ "error": format!("{e:#}") }),
    };
    if let Some(path) = &result_file {
        let _ = std::fs::write(path, payload.to_string());
    }
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{payload}");
    let _ = stdout.flush();
}

/// 主进程入口：启动登录子进程，在后台线程等待结果并回传 GUI。
pub fn spawn_login_process(result_tx: Sender<Result<LoginOutcome>>) {
    std::thread::spawn(move || {
        let result = run_login_child();
        let _ = result_tx.send(result);
    });
}

fn run_login_child() -> Result<LoginOutcome> {
    let exe = std::env::current_exe().map_err(|e| anyhow!("无法定位程序自身：{e}"))?;
    let result_path = std::env::temp_dir().join(format!(
        "wx_login_result_{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&result_path);

    // 首选：CreateProcess + stdout 管道（重试 3 次，规避偶发的 os error 50）
    let mut spawned: Option<std::process::Child> = None;
    let mut last_err = String::new();
    for attempt in 1..=3u32 {
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("--login-window")
            .arg("--fresh")
            .arg("--result")
            .arg(&result_path)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW：避免子进程弹出控制台窗口
            cmd.creation_flags(0x0800_0000);
        }
        match cmd.spawn() {
            Ok(child) => {
                spawned = Some(child);
                break;
            }
            Err(e) => {
                last_err = format!("第 {attempt} 次尝试：{e}");
                std::thread::sleep(std::time::Duration::from_millis(1500));
            }
        }
    }

    if let Some(mut child) = spawned {
        // 管道方式：等待子进程退出并读取 stdout 结果
        let mut output = String::new();
        if let Some(mut stdout) = child.stdout.take() {
            use std::io::Read;
            let _ = stdout.read_to_string(&mut output);
        }
        let _ = child.wait();
        let parsed = parse_login_output(&output)?;
        let _ = std::fs::remove_file(&result_path);
        return Ok(parsed);
    }

    // 回退：ShellExecuteW 启动（系统标准方式）+ 轮询结果文件
    let params = format!("--login-window --result \"{}\"", result_path.display());
    crate::update::shell_execute(&exe.display().to_string(), &params).map_err(|e| {
        anyhow!("启动登录窗口失败：{e}；{last_err}（可到设置页手动粘贴 Cookie 兜底）")
    })?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30 * 60);
    loop {
        if result_path.exists() {
            let text = std::fs::read_to_string(&result_path).unwrap_or_default();
            let parsed = parse_login_output(&text)?;
            let _ = std::fs::remove_file(&result_path);
            return Ok(parsed);
        }
        if std::time::Instant::now() > deadline {
            return Err(anyhow!("等待登录结果超时（30 分钟），请重试或手动粘贴 Cookie"));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// 解析子进程 stdout 中的单行 JSON 结果。
fn parse_login_output(output: &str) -> Result<LoginOutcome> {
    for line in output.lines().rev() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
            if let Some(err) = v["error"].as_str() {
                return Err(anyhow!("{err}"));
            }
            if let Some(cookie) = v["cookie"].as_str() {
                let token = v["token"].as_str().unwrap_or("");
                if !cookie.is_empty() {
                    return Ok(LoginOutcome {
                        cookie: cookie.to_string(),
                        token: token.to_string(),
                    });
                }
            }
        }
    }
    Err(anyhow!("登录窗口已关闭，未完成登录，未获取到凭证"))
}

fn dbg_log_to(path: &std::path::Path, msg: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write;
        let _ = writeln!(f, "{msg}");
    }
}

fn dbg_log(msg: &str) {
    let dbg_path = std::env::temp_dir().join("wx_login_debug.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&dbg_path) {
        use std::io::Write;
        let _ = writeln!(f, "{}", msg);
    }
}

fn run_login_window() -> Result<LoginOutcome> {
    dbg_log("[child] 开始创建事件循环");
    let mut event_loop = EventLoopBuilder::<LoginTick>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("微信公众号平台登录 —— 登录成功后本窗口自动关闭")
        .with_inner_size(LogicalSize::new(1100.0, 760.0))
        .build(&event_loop)
        .map_err(|e| anyhow!("创建登录窗口失败：{e}"))?;
    dbg_log("[child] 窗口创建成功");

    let webview = WebViewBuilder::new()
        .with_url("https://mp.weixin.qq.com/")
        .build(&window)
        .map_err(|e| anyhow!("创建 WebView 失败（请确认系统已安装 Microsoft Edge WebView2 运行时）：{e}"))?;
    dbg_log("[child] WebView 创建成功");

    let (tx, rx) = std::sync::mpsc::channel::<Result<LoginOutcome>>();
    let mut poll_count = 0u32;

    // 轮询驱动：tao 的 Windows run_return 是裸消息泵，不派发定时事件也不遵守
    // WaitUntil，因此用一个独立线程每 1.5 秒通过 EventLoopProxy 发送 UserEvent，
    // 让轮询在事件循环线程上安全执行（webview 的 COM 对象必须在其创建线程上访问）。
    let proxy = event_loop.create_proxy();
    dbg_log("[child] proxy 创建成功，启动 tick 线程");
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        if proxy.send_event(LoginTick).is_err() {
            break;
        }
    });

    event_loop.run_return(move |event, _target, control_flow| {
        match event {
            Event::UserEvent(LoginTick) => {
                // 会话过期页处理：后台在登录态过期时会先显示"过期页"（带一个蓝色
                // "登录"按钮），需点击一次才进入二维码登录页。每个心跳自动检测并点击。
                let _ = webview.evaluate_script(
                    r#"(function(){
                        try {
                            var t = document.body ? (document.body.innerText || '') : '';
                            if (t.indexOf('过期') === -1 && t.indexOf('重新登录') === -1) { return; }
                            var els = Array.prototype.slice.call(document.querySelectorAll(
                                'a, button, input, [class*=btn], [class*=login], [class*=Login]'));
                            var target = els.filter(function(e){
                                var txt = (e.innerText || e.value || e.title || '');
                                return txt.length > 0 && txt.length < 20 && /登录/.test(txt);
                            })[0];
                            if (target) { target.click(); window.__exp_clicks = (window.__exp_clicks || 0) + 1; }
                        } catch(e) {}
                    })()"#,
                );
                match poll_login(&webview, &mut poll_count) {
                    Ok(Some(outcome)) => {
                        let _ = tx.send(Ok(outcome));
                        *control_flow = ControlFlow::Exit;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        *control_flow = ControlFlow::Exit;
                    }
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
        // run_return 泵模式下 ControlFlow 仅 Exit 有意义，其余保持默认即可
    });

    // run_return 返回：要么已发送成功结果，要么窗口被关闭
    match rx.try_recv() {
        Ok(res) => res,
        Err(_) => Err(anyhow!(
            "登录窗口已关闭，未完成登录，未获取到凭证（轮询调试日志：{}）",
            std::env::temp_dir().join("wx_login_debug.log").display()
        )),
    }
}

/// 轮询登录态检测（多信号）：
/// ① Cookie：读取全部 Cookie 并按域过滤 mp.weixin，任一名称含 slave 即视为已登录
/// ② URL：登录成功后后台页地址为 /cgi-bin/...&token=...，命中也算已登录
/// 每次轮询把状态追加到 %TEMP%\wx_login_debug.log，便于异常时排查。
fn poll_login(webview: &wry::WebView, poll_count: &mut u32) -> Result<Option<LoginOutcome>> {
    *poll_count += 1;
    let url = webview.url().unwrap_or_default();

    // 注意：用 cookies_for_url（原生同步接口）；cookies()（全量，走 CDP）会阻塞事件循环
    let cookies_res = webview.cookies_for_url("https://mp.weixin.qq.com/");
    let mut cookie_err = String::new();
    let cookies = match cookies_res {
        Ok(c) => c,
        Err(e) => {
            cookie_err = format!("{e}");
            Vec::new()
        }
    };
    let names: Vec<String> = cookies.iter().map(|c| c.name().to_string()).collect();
    let has_login_cookie = names.iter().any(|n| n.contains("slave"));
    let on_backend = url.contains("/cgi-bin/") && url.contains("token=");

    // 调试日志（每次轮询追加；若自动关闭仍失败，把此文件发来即可定位）
    let dbg_path = std::env::temp_dir().join("wx_login_debug.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&dbg_path) {
        use std::io::Write;
        let _ = writeln!(
            f,
            "[poll {poll_count}] url={url} cookies={names:?} cookie_err={cookie_err:?} byCookie={has_login_cookie} byUrl={on_backend}"
        );
    }

    if !(has_login_cookie || on_backend) {
        return Ok(None);
    }

    let cookie_str = cookies
        .iter()
        .map(|c| format!("{}={}", c.name(), c.value()))
        .collect::<Vec<_>>()
        .join("; ");
    let token = crate::platform::extract_token_from_url(&url).unwrap_or_default();

    if cookie_str.is_empty() && token.is_empty() {
        return Ok(None);
    }

    Ok(Some(LoginOutcome {
        cookie: cookie_str,
        token,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_success_output() {
        let out = r#"{"cookie":"slave_sid=abc; slave_user=dev","token":"123456"}"#;
        let r = parse_login_output(out).unwrap();
        assert_eq!(r.cookie, "slave_sid=abc; slave_user=dev");
        assert_eq!(r.token, "123456");
    }

    #[test]
    fn parse_error_output() {
        let out = r#"{"error":"登录窗口已关闭"}"#;
        let r = parse_login_output(out);
        assert!(r.is_err());
        assert!(r.unwrap_err().to_string().contains("登录窗口已关闭"));
    }

    #[test]
    fn parse_garbage_output() {
        let r = parse_login_output("日志行\n另一行日志\n");
        assert!(r.is_err());
    }

    #[test]
    fn parse_empty_cookie_treated_as_failure() {
        let out = r#"{"cookie":"","token":""}"#;
        assert!(parse_login_output(out).is_err());
    }
}
