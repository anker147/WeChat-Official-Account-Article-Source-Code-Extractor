//! 探针：完整走一遍应用内更新的真实代码路径（检查 → 下载 → 静默安装），打印每一步结果。

use wx_article_extractor::{net, update};

fn main() {
    let client = match net::build_client() {
        Ok(c) => c,
        Err(e) => {
            println!("STEP1 build_client 失败: {e:#}");
            return;
        }
    };
    println!("STEP1 build_client OK");

    let latest = match std::env::args().nth(1) {
        // 传入 tag（如 v0.1.3）则拉取指定 Release 测试下载链路；否则走真实"检查更新"
        Some(tag) => update::fetch_release_by_tag(&client, &tag)
            .map(|v| Some(v))
            .map_err(|e| anyhow::anyhow!("{e:#}")),
        None => update::fetch_latest(&client),
    };
    let info = match latest {
        Ok(v) => v,
        Err(e) => {
            println!("STEP2 fetch_latest 失败: {e:#}");
            return;
        }
    };
    let info = match info {
        Some(i) => i,
        None => {
            println!("STEP2 已是最新版本（无更新），与启动时检查逻辑一致");
            return;
        }
    };
    println!("STEP2 发现新版本 v{} asset={}", info.version, info.asset_url);

    let path = match update::download_installer(&info, &std::env::temp_dir(), &|d, t, r| {
        if t > 0 {
            println!("  线路{} 下载进度: {d}/{t} bytes", r + 1);
        }
    }) {
        Ok(p) => p,
        Err(e) => {
            println!("STEP3 download_installer 失败: {e:#}");
            return;
        }
    };
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    println!("STEP3 下载完成: {} ({size} bytes)", path.display());

    let install_dir = std::env::temp_dir().join("wx_probe_install");
    match update::run_installer_silent(&path, &install_dir) {
        Ok(()) => {
            println!("STEP4 安装程序已启动（/S /D={}），5 秒后检查安装结果…", install_dir.display());
            std::thread::sleep(std::time::Duration::from_secs(5));
            let exe = install_dir.join("wx-article-extractor.exe");
            match std::fs::metadata(&exe) {
                Ok(m) => println!("STEP5 安装成功: {} ({} bytes)", exe.display(), m.len()),
                Err(_) => println!("STEP5 安装目录中未见 exe（安装可能失败或仍在进行）"),
            }
            let _ = std::fs::remove_dir_all(&install_dir);
        }
        Err(e) => println!("STEP4 run_installer_silent 失败: {e:#}"),
    }
}
