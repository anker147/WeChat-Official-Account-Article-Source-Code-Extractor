//! 构建脚本：把应用图标嵌入 Windows 可执行文件（资源管理器/快捷方式/任务栏显示用）。
fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if !std::path::Path::new("assets/app.ico").exists() {
            println!("cargo:warning=未找到 assets/app.ico，跳过图标嵌入（运行 cargo run --example gen_icon 生成）");
            return;
        }
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/app.ico");
        if let Err(e) = res.compile() {
            panic!("嵌入应用图标失败：{e}");
        }
    }
}
