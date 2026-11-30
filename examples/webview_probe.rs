//! 探针：在与主程序相同的 WebView2 配置（含用户登录态）中打开后台页，
//! 用浏览器内 JS fetch 调用 appmsg/searchbiz，把结果经 URL hash（base64）回传到文件。
//! 用来判定 200013 是否为"客户端指纹"问题（浏览器环境可用而 reqwest/curl 被拒）。

use base64::Engine;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::WindowBuilder;
use wry::WebContext;
use wry::WebViewBuilder;

struct Tick;
fn app_webview_dir(profile: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(profile)
}

fn dbg(msg: &str) {
    let p = std::env::temp_dir().join("wx_wv_probe.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        use std::io::Write;
        let _ = writeln!(f, "{msg}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let token = args.get(1).cloned().expect("用法: webview_probe <token> <fakeid>");
    let fakeid = args.get(2).cloned().expect("用法: webview_probe <token> <fakeid>");
    let out_path = std::env::temp_dir().join("wx_webview_probe_result.json");
    let _ = std::fs::remove_file(std::env::temp_dir().join("wx_wv_probe.log"));
    dbg("[probe] 启动");

    let mut event_loop = EventLoopBuilder::<Tick>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("webview probe（几秒后自动关闭）")
        .with_inner_size(LogicalSize::new(900.0, 600.0))
        .build(&event_loop)
        .expect("window");
    dbg("[probe] 窗口创建成功");

    let profile = args.get(3).cloned().expect("用法: <token> <fakeid> <profile目录>");
    dbg(&format!("[probe] profile: {profile}"));
    let mut web_context = WebContext::new(Some(app_webview_dir(&profile)));
    let webview = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url("https://mp.weixin.qq.com/cgi-bin/home?t=home")
        .build(&window)
        .expect("webview");
    dbg("[probe] WebView 创建成功");

    let appmsg_url = format!(
        "/cgi-bin/appmsg?action=list_ex&begin=0&count=5&fakeid={fakeid}&type=9&query=&token={token}&lang=zh_CN&f=json&ajax=1"
    );
    let searchbiz_url = format!(
        "/cgi-bin/searchbiz?action=search_biz&begin=0&count=5&query=%E4%BA%BA%E6%B0%91%E6%97%A5%E6%8A%A5&token={token}&lang=zh_CN&f=json&ajax=1"
    );

    let mut stage = 0u32; // 0=等待加载 1=已注入fetch 2=结果已取
    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        if proxy.send_event(Tick).is_err() {
            break;
        }
    });

    event_loop.run_return(move |event, _target, control_flow| {
        match event {
            Event::UserEvent(Tick) => match stage {
                0 => {
                    let js = format!(
                        r#"(function(){{
                            window.__pr = {{}};
                            fetch("{appmsg}",{{credentials:"include"}}).then(r=>r.text()).then(t=>{{window.__pr.appmsg=t.slice(0,5000);window.__pr.a_done=1;}});
                            fetch("{searchbiz}",{{credentials:"include"}}).then(r=>r.text()).then(t=>{{window.__pr.searchbiz=t.slice(0,3000);window.__pr.s_done=1;}});
                        }})()"#,
                        appmsg = appmsg_url,
                        searchbiz = searchbiz_url,
                    );
                    let _ = webview.evaluate_script(&js);
                    dbg("[probe] stage0->1 fetch 已注入");
                    stage = 1;
                }
                1 => {
                    let _ = webview.evaluate_script(
                        r#"(function(){
                            try {
                                var o = window.__pr || {};
                                if (!(o.a_done && o.s_done)) { return; }
                                var s = JSON.stringify({appmsg:o.appmsg, searchbiz:o.searchbiz});
                                location.hash = 'R=' + btoa(unescape(encodeURIComponent(s))).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'');
                            } catch(e) {
                                location.hash = 'R=' + btoa(unescape(encodeURIComponent(JSON.stringify({err:String(e)})))).replace(/\+/g,'-').replace(/\//g,'_');
                            }
                        })()"#,
                    );
                    if let Ok(url) = webview.url() {
                        if let Some(p) = url.find("#R=") {
                            dbg(&format!("[probe] hash 原始前 50: {}", &url[p..(p + 53).min(url.len())]));
                            let enc = &url[p + 3..];
                            let mut padded = enc.to_string();
                            while padded.len() % 4 != 0 {
                                padded.push('=');
                            }
                            let dec = base64::engine::general_purpose::URL_SAFE.decode(&padded).map(|b| String::from_utf8_lossy(&b).to_string());
                            match dec {
                                Ok(s) => {
                                    dbg(&format!("[probe] 解码成功，长度 {}，前 160: {}", s.len(), &s[..160.min(s.len())]));
                                    let _ = std::fs::write(std::env::temp_dir().join("wx_webview_probe_result.json"), &s);
                                }
                                Err(e) => dbg(&format!("[probe] 解码失败: {e}")),
                            }
                        }
                        if let Some(pos) = url.find("#R=") {
                            let enc = &url[pos + 3..];
                            let decoded = base64::engine::general_purpose::URL_SAFE
                                .decode(enc)
                                .map(|b| String::from_utf8_lossy(&b).to_string())
                                .unwrap_or_default();
                            if decoded.contains("appmsg") {
                                let _ = std::fs::write(&out_path, decoded);
                                stage = 2;
                                *control_flow = ControlFlow::Exit;
                            }
                        }
                    }
                }
                _ => {}
            },
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}
