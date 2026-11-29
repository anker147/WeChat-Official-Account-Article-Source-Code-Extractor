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
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::WindowBuilder;
use wry::WebViewBuilder;

/// 登录窗口抓到的凭证。
#[derive(Debug, Clone)]
pub struct LoginOutcome {
    pub cookie: String,
    /// 从页面 URL 抓到的 token；可能为空（GUI 侧随后自动补取）。
    pub token: String,
}

/// 子进程入口：`--login-window` 参数调用。
/// 打开登录窗口 → 轮询登录态 → 结果以单行 JSON 输出到 stdout。
pub fn run_login_window_standalone() {
    let result = run_login_window();
    let payload = match result {
        Ok(outcome) => json!({
            "cookie": outcome.cookie,
            "token": outcome.token,
        }),
        Err(e) => json!({ "error": format!("{e:#}") }),
    };
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{payload}");
    let _ = stdout.flush();
}

/// 主进程入口：启动登录子进程，在后台线程读取其 stdout 并把结果回传 GUI。
pub fn spawn_login_process(result_tx: Sender<Result<LoginOutcome>>) {
    std::thread::spawn(move || {
        let result = run_login_child();
        let _ = result_tx.send(result);
    });
}

fn run_login_child() -> Result<LoginOutcome> {
    let exe = std::env::current_exe().map_err(|e| anyhow!("无法定位程序自身：{e}"))?;
    let mut command = std::process::Command::new(exe);
    command
        .arg("--login-window")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW：避免子进程弹出控制台窗口
        command.creation_flags(0x0800_0000);
    }
    let mut child = command
        .spawn()
        .map_err(|e| anyhow!("启动登录窗口失败：{e}"))?;

    let mut output = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        use std::io::Read;
        let _ = stdout.read_to_string(&mut output);
    }
    let _ = child.wait();
    parse_login_output(&output)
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

fn run_login_window() -> Result<LoginOutcome> {
    let mut event_loop = EventLoopBuilder::<()>::new().build();
    let window = WindowBuilder::new()
        .with_title("微信公众号平台登录 —— 登录成功后本窗口自动关闭")
        .with_inner_size(LogicalSize::new(1100.0, 760.0))
        .build(&event_loop)
        .map_err(|e| anyhow!("创建登录窗口失败：{e}"))?;

    let webview = WebViewBuilder::new()
        .with_url("https://mp.weixin.qq.com/")
        .build(&window)
        .map_err(|e| anyhow!("创建 WebView 失败（请确认系统已安装 Microsoft Edge WebView2 运行时）：{e}"))?;

    let (tx, rx) = std::sync::mpsc::channel::<Result<LoginOutcome>>();
    let next_poll = std::time::Instant::now() + std::time::Duration::from_millis(1200);

    event_loop.run_return(move |event, _target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
            }
            Event::NewEvents(cause) => {
                let due = matches!(
                    cause,
                    StartCause::Init | StartCause::ResumeTimeReached { .. }
                );
                if due && std::time::Instant::now() >= next_poll {
                    let next = std::time::Instant::now() + std::time::Duration::from_millis(1500);
                    match poll_login(&webview) {
                        Ok(Some(outcome)) => {
                            let _ = tx.send(Ok(outcome));
                            *control_flow = ControlFlow::Exit;
                        }
                        Ok(None) => {
                            *control_flow = ControlFlow::WaitUntil(next);
                        }
                        Err(e) => {
                            let _ = tx.send(Err(e));
                            *control_flow = ControlFlow::Exit;
                        }
                    }
                }
            }
            _ => {}
        }
    });

    // run_return 返回：要么已发送成功结果，要么窗口被关闭
    match rx.try_recv() {
        Ok(res) => res,
        Err(_) => Err(anyhow!("登录窗口已关闭，未完成登录，未获取到凭证")),
    }
}

/// 轮询：页面已登录（cookie 含 slave_sid / slave_user）时抓取凭证。
fn poll_login(webview: &wry::WebView) -> Result<Option<LoginOutcome>> {
    let cookies = webview
        .cookies_for_url("https://mp.weixin.qq.com/")
        .unwrap_or_default();

    let logged_in = cookies
        .iter()
        .any(|c| c.name() == "slave_sid" || c.name() == "slave_user" || c.name() == "slave_ticket");
    if !logged_in {
        return Ok(None);
    }

    let cookie_str = cookies
        .iter()
        .map(|c| format!("{}={}", c.name(), c.value()))
        .collect::<Vec<_>>()
        .join("; ");

    let url = webview.url().unwrap_or_default();
    let token = crate::platform::extract_token_from_url(&url).unwrap_or_default();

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
