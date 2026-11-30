//! 决定性实验：获取登录账号自己的 fakeid，对比"查自己"与"查别的号"的 appmsg 行为。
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
    let p = std::env::temp_dir().join("wx_own_probe.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        use std::io::Write;
        let _ = writeln!(f, "{msg}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let token = args.get(1).cloned().expect("用法: own_fakeid_probe <token> <school_fakeid>");
    let school_fakeid = args.get(2).cloned().expect("school_fakeid");
    let _ = std::fs::remove_file(std::env::temp_dir().join("wx_own_probe.log"));
    dbg("[probe] 启动");

    let event_loop = EventLoopBuilder::<Tick>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("own fakeid probe")
        .with_inner_size(LogicalSize::new(900.0, 600.0))
        .build(&event_loop)
        .expect("window");
    dbg("[probe] 窗口创建");

    let profile = args.get(3).cloned().expect("用法: <token> <fakeid> <profile目录>");
    dbg(&format!("[probe] profile: {profile}"));
    let mut web_context = WebContext::new(Some(app_webview_dir(&profile)));
    let webview = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url("https://mp.weixin.qq.com/cgi-bin/home?t=home")
        .build(&window)
        .expect("webview");
    dbg("[probe] WebView 创建");

    let mut stage = 0u32;
    let mut own_fakeid = String::new();
    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        if proxy.send_event(Tick).is_err() {
            break;
        }
    });

    let mut event_loop = event_loop; event_loop.run_return(move |event, _target, control_flow| {
        match event {
            Event::UserEvent(Tick) => match stage {
                0 => {
                    let js = format!(
                        r#"(function(){{
                            fetch("/cgi-bin/home?t=home&token={token}&lang=zh_CN",{{credentials:"include"}})
                              .then(r=>r.text()).then(t=>{{window.__home=t;window.__h_done=1;}});
                        }})()"#,
                        token = token,
                    );
                    let _ = webview.evaluate_script(&js);
                    dbg("[probe] stage0->1 首页 fetch 已注入");
                    stage = 1;
                }
                1 => {
                    // 页面重定向会清掉注入的上下文，因此每心跳重新注入 fetch（幂等）
                    let js_home = format!(
                        r#"(function(){{
                            if (window.__home) {{ return; }}
                            fetch("/cgi-bin/home?t=home&token={token}&lang=zh_CN",{{credentials:"include"}})
                              .then(r=>r.text()).then(t=>{{window.__home=t;window.__h_done=1;}});
                        }})()"#,
                        token = token,
                    );
                    let _ = webview.evaluate_script(&js_home);
                    let _ = webview.evaluate_script(
                        r#"(function(){
                            var h = window.__home || '';
                            var snips = [];
                            var own = '';
                            var pairs = [
                                ["user_name", /user_name["']?\s*[:=]\s*["']([A-Za-z0-9_\-]+)["']/],
                                ["gh", /["']?(gh_[A-Za-z0-9]+)["']/],
                                ["fakeid", /fakeid["']?\s*[:=]\s*["']([A-Za-z0-9_=+\/\-]+)["']/]
                            ];
                            for (var i = 0; i < pairs.length; i++) {
                                var mm = h.match(pairs[i][1]);
                                if (mm) { own = mm[1]; snips.push(pairs[i][0] + '=>' + mm[1]); }
                            }
                            try {
                                if (window.wx) { snips.push('wx.keys=' + Object.keys(window.wx).join(',').slice(0,200)); }
                                if (window.wx && window.wx.common) { snips.push('common.keys=' + Object.keys(window.wx.common).join(',').slice(0,200)); }
                                if (window.wx && window.wx.cgiData) { snips.push('cgi=' + JSON.stringify(window.wx.cgiData).slice(0,300)); }
                            } catch(e) { snips.push('err:' + e); }
                            window.__own = own;
                            var s = JSON.stringify({own: own, found: own.length > 0, home_len: h.length, snippet: snips.join(' | ').slice(0, 600)});
                            location.hash = 'R=' + btoa(unescape(encodeURIComponent(s))).replace(/\+/g,'-').replace(/\//g,'_');
                        })()"#,
                    );
                    if let Ok(url) = webview.url() {
                        let has_r = url.find("#R=");
                        dbg(&format!("[probe] stage1 tick：url 长度={}，hash 存在={}", url.len(), has_r.is_some()));
                        if let Some(pos) = has_r {
                            let enc = &url[pos + 3..];
                            let mut padded = enc.to_string();
                            while padded.len() % 4 != 0 {
                                padded.push('=');
                            }
                            let dec = base64::engine::general_purpose::URL_SAFE
                                .decode(&padded)
                                .map(|b| String::from_utf8_lossy(&b).to_string())
                                .unwrap_or_default();
                            dbg(&format!("[probe] stage1 解码：{}", &dec[..100.min(dec.len())]));
                            let home_len = serde_json::from_str::<serde_json::Value>(&dec)
                                .ok()
                                .and_then(|o| o["home_len"].as_u64())
                                .unwrap_or(0);
                            if dec.contains("\"own\"") && home_len > 0 {
                                let o: serde_json::Value = serde_json::from_str(&dec).unwrap_or(serde_json::Value::Null);
                                own_fakeid = o["own"].as_str().unwrap_or("").to_string();
                                dbg(&format!(
                                    "[probe] home 长度={}，own fakeid={}，诊断片段={}",
                                    o["home_len"].as_u64().unwrap_or(0),
                                    if own_fakeid.is_empty() { "(未找到)" } else { &own_fakeid },
                                    o["snippet"].as_str().unwrap_or("")
                                ));
                                stage = 2;
                            }
                        }
                    }
                }
                2 => {
                    let js = format!(
                        r#"(function(){{
                            var own = "{own}";
                            var school = "{school}";
                            window.__r2 = {{}};
                            fetch("/cgi-bin/appmsg?action=list_ex&begin=0&count=5&fakeid="+own+"&type=9&query=&token={token}&lang=zh_CN&f=json&ajax=1",{{credentials:"include"}})
                              .then(r=>r.text()).then(t=>{{window.__r2.own_result=t.slice(0,3000);window.__r2.d1=1;}});
                            fetch("/cgi-bin/appmsg?action=list_ex&begin=0&count=5&fakeid="+school+"&type=9&query=&token={token}&lang=zh_CN&f=json&ajax=1",{{credentials:"include"}})
                              .then(r=>r.text()).then(t=>{{window.__r2.school_result=t.slice(0,3000);window.__r2.d2=1;}});
                        }})()"#,
                        own = own_fakeid,
                        school = school_fakeid,
                        token = token,
                    );
                    let _ = webview.evaluate_script(&js);
                    dbg(&format!("[probe] stage2->3 对比 fetch 已注入（own={own_fakeid}）"));
                    stage = 3;
                }
                3 => {
                    let _ = webview.evaluate_script(
                        r#"(function(){
                            var o = window.__r2 || {};
                            if (!(o.d1 && o.d2)) { return; }
                            var s = JSON.stringify({own:o.own_result, school:o.school_result});
                            location.hash = 'R=' + btoa(unescape(encodeURIComponent(s))).replace(/\+/g,'-').replace(/\//g,'_');
                        })()"#,
                    );
                    if let Ok(url) = webview.url() {
                        if let Some(pos) = url.find("#R=") {
                            let enc = &url[pos + 3..];
                            let mut padded = enc.to_string();
                            while padded.len() % 4 != 0 {
                                padded.push('=');
                            }
                            let dec = base64::engine::general_purpose::URL_SAFE
                                .decode(&padded)
                                .map(|b| String::from_utf8_lossy(&b).to_string())
                                .unwrap_or_default();
                            if dec.contains("own_result") {
                                let _ = std::fs::write(
                                    std::env::temp_dir().join("wx_own_fakeid_result.json"),
                                    &dec,
                                );
                                dbg("[probe] 对比结果已写出");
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
