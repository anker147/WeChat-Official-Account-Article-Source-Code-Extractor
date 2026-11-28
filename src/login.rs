//! 内嵌登录窗口（tao + wry / WebView2）：打开 mp.weixin.qq.com 登录页，
//! 登录成功后自动抓取 Cookie（含 httpOnly）与 token，通过 channel 回传 GUI。

use anyhow::{anyhow, Result};
use std::sync::mpsc::Sender;
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::platform::windows::EventLoopBuilderExtWindows;
use tao::window::WindowBuilder;
use wry::WebViewBuilder;

/// 登录窗口抓到的凭证。
#[derive(Debug, Clone)]
pub struct LoginOutcome {
    pub cookie: String,
    /// 从页面 URL 抓到的 token；可能为空（GUI 侧随后自动补取）。
    pub token: String,
}

/// 在独立线程中打开登录窗口。结果通过 `result_tx` 回传（成功或失败各一次）。
pub fn open_login_window(result_tx: Sender<Result<LoginOutcome>>) {
    std::thread::spawn(move || {
        let outcome = run_login_window();
        let _ = result_tx.send(outcome);
    });
}

fn run_login_window() -> Result<LoginOutcome> {
    let mut event_loop = EventLoopBuilder::<()>::new()
        .with_any_thread(true)
        .build();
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
