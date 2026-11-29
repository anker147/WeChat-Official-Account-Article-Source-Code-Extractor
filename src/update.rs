//! 软件更新检查：读取 GitHub 仓库最新的带安装包的 Release，
//! 比对版本号，下载安装包并静默安装（增量覆盖，用户数据保留）。

use anyhow::{anyhow, Context, Result};
use std::io::{Read, Write};
use serde_json::Value;
use std::path::PathBuf;

pub const REPO_OWNER: &str = "anker147";
pub const REPO_NAME: &str = "WeChat-Official-Account-Article-Source-Code-Extractor";

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// 版本字符串 → (major, minor, patch)。
pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let t = s.trim().trim_start_matches(['v', 'V', ' ']);
    let mut parts = t.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// 远端版本是否比当前新。
pub fn is_newer(remote: &str, current: &str) -> bool {
    match (parse_version(remote), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub version: String,
    pub asset_name: String,
    pub asset_url: String,
    pub notes: String,
}

/// 拉取仓库最新 Release；若其中有比当前版本新的安装包资产则返回信息。
pub fn fetch_latest(client: &reqwest::blocking::Client) -> Result<Option<ReleaseInfo>> {
    let url = format!(
        "https://api.github.com/repos/{}/{}/releases/latest",
        REPO_OWNER, REPO_NAME
    );
    let text = client
        .get(&url)
        .send()
        .context("访问 GitHub Releases 接口失败")?
        .error_for_status()
        .context("GitHub Releases 接口返回错误（仓库可能还没有带安装包的 Release）")?
        .text()
        .context("读取 Releases 响应失败")?;
    let v: Value = serde_json::from_str(&text).context("Releases 响应解析失败")?;
    let tag = v["tag_name"].as_str().unwrap_or_default();
    if !is_newer(tag, current_version()) {
        return Ok(None);
    }
    Ok(parse_release(&v, tag))
}

/// 按标签拉取指定 Release（不比较版本，供测试与强制更新使用）。
pub fn fetch_release_by_tag(
    client: &reqwest::blocking::Client,
    tag: &str,
) -> Result<ReleaseInfo> {
    let url = format!(
        "https://api.github.com/repos/{}/{}/releases/tags/{}",
        REPO_OWNER, REPO_NAME, tag
    );
    let text = client
        .get(&url)
        .send()
        .context("访问 GitHub Releases 接口失败")?
        .error_for_status()
        .context("GitHub Releases 接口返回错误")?
        .text()
        .context("读取 Releases 响应失败")?;
    let v: Value = serde_json::from_str(&text).context("Releases 响应解析失败")?;
    parse_release(&v, tag).ok_or_else(|| anyhow!("Release {tag} 没有附带安装包资产"))
}

/// 从 Release JSON 中解析安装包资产（*-setup.exe）。
fn parse_release(v: &Value, tag: &str) -> Option<ReleaseInfo> {
    let mut chosen: Option<(String, String)> = None;
    if let Some(assets) = v["assets"].as_array() {
        for a in assets {
            let name = a["name"].as_str().unwrap_or_default().to_string();
            let url = a["browser_download_url"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            if name.to_lowercase().ends_with("setup.exe") && !url.is_empty() {
                chosen = Some((name, url));
                break;
            }
        }
    }
    let (asset_name, asset_url) = chosen?;
    Some(ReleaseInfo {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        asset_name,
        asset_url,
        notes: v["body"].as_str().unwrap_or_default().to_string(),
    })
}

/// 下载候选线路：官方直连 + 常用 GitHub 加速镜像（按顺序尝试）。
fn download_routes(asset_url: &str) -> Vec<String> {
    let mut v = vec![asset_url.to_string()];
    for prefix in [
        "https://ghproxy.net/",
        "https://mirror.ghproxy.com/",
        "https://gh.llkk.cc/",
    ] {
        v.push(format!("{}{}", prefix, asset_url));
    }
    v
}

/// 下载安装包到 `安装目录\update\`（而非 %TEMP%，避免临时目录被执行策略拦截）。
/// 多线路 + 每线路重试 + 实时进度回调 `progress(downloaded, total, route)`。
/// 返回安装包本地路径。
pub fn download_installer(
    info: &ReleaseInfo,
    install_dir: &std::path::Path,
    progress: &dyn Fn(u64, u64, usize),
) -> Result<PathBuf> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(crate::net::DESKTOP_UA)
        .timeout(std::time::Duration::from_secs(300))
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()
        .context("构建下载客户端失败")?;
    let update_dir = install_dir.join("update");
    std::fs::create_dir_all(&update_dir).context("创建更新目录失败")?;
    // 清掉上次残留的安装包
    if let Ok(entries) = std::fs::read_dir(&update_dir) {
        for e in entries.flatten() {
            if e.path().extension().map(|x| x == "exe").unwrap_or(false) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let path = update_dir.join(&info.asset_name);
    let routes = download_routes(&info.asset_url);
    let mut last_err = String::new();
    for (route_idx, url) in routes.iter().enumerate() {
        for attempt in 1..=2u32 {
            progress(0, 0, route_idx);
            match try_download_once(&client, url, &path, route_idx, attempt, progress) {
                Ok(()) => return Ok(path),
                Err(e) => {
                    last_err = format!("线路{}第{}次尝试：{e:#}", route_idx + 1, attempt);
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            }
        }
    }
    Err(anyhow!(
        "所有下载线路均失败。{}。可在 Release 页面手动下载安装包后双击安装（会装回原目录）。",
        last_err
    ))
}

fn try_download_once(
    client: &reqwest::blocking::Client,
    url: &str,
    path: &std::path::Path,
    route_idx: usize,
    attempt: u32,
    progress: &dyn Fn(u64, u64, usize),
) -> Result<()> {
    let mut resp = client
        .get(url)
        .send()
        .context("请求失败")?
        .error_for_status()
        .context("HTTP 状态错误")?;
    let total = resp.content_length().unwrap_or(0);
    let mut file = std::fs::File::create(path).context("创建临时文件失败")?;
    let mut downloaded: u64 = 0;
    let mut buf = [0u8; 65536];
    loop {
        let n = resp.read(&mut buf).context("读取下载流失败")?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).context("写入临时文件失败")?;
        downloaded += n as u64;
        progress(downloaded, total, route_idx);
    }
    if downloaded < 100_000 {
        return Err(anyhow!("下载内容异常（仅 {downloaded} 字节，疑似占位响应）"));
    }
    let _ = attempt;
    Ok(())
}

/// Windows 标准打开方式：ShellExecuteW（等同双击），可带参数。
#[cfg(windows)]
pub fn shell_execute(file: &str, params: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    let file_w: Vec<u16> = std::ffi::OsStr::new(file)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let params_w: Vec<u16> = std::ffi::OsStr::new(params)
        .encode_wide()
        .chain(Some(0))
        .collect();
    extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            verb: *const u16,
            file: *const u16,
            params: *const u16,
            dir: *const u16,
            show: i32,
        ) -> isize;
    }
    let result = unsafe {
        ShellExecuteW(
            0,
            std::ptr::null(), // 默认动词 "open"
            file_w.as_ptr(),
            params_w.as_ptr(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    };
    if result as usize > 32 {
        Ok(())
    } else {
        Err(format!(
            "ShellExecute 返回码 {}（无关联程序或被系统策略拦截）",
            result
        ))
    }
}

/// 静默运行安装程序（NSIS /S：增量覆盖安装，不删除用户数据）。
/// `install_dir` 通过 /D= 传给安装程序——升级时安装回原来的目录，
/// 而不是落回默认路径。调用后主程序应退出。
///
/// 启动方式：优先 ShellExecuteW（系统标准方式，等同双击带参数），
/// 失败时回退 CreateProcess 原样参数启动。
pub fn run_installer_silent(path: &std::path::Path, install_dir: &std::path::Path) -> Result<()> {
    // /D= 必须是最后一个参数且不能被引号包裹（NSIS 语法）
    let params = format!("/S /D={}", install_dir.display());
    #[cfg(windows)]
    {
        if shell_execute(&path.display().to_string(), &params).is_ok() {
            return Ok(());
        }
        // 回退：CreateProcess 原样参数启动
        let mut cmd = std::process::Command::new(path);
        use std::os::windows::process::CommandExt;
        cmd.raw_arg("/S");
        cmd.raw_arg(format!("/D={}", install_dir.display()));
        cmd.creation_flags(CREATE_NO_WINDOW);
        return cmd
            .spawn()
            .map(|_| ())
            .with_context(|| format!("启动安装程序失败：{}", path.display()));
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new(path)
            .arg("/S")
            .arg(format!("/D={}", install_dir.display()))
            .spawn()
            .map(|_| ())
            .with_context(|| format!("启动安装程序失败：{}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version_handles_v_prefix_and_missing_parts() {
        assert_eq!(parse_version("v0.1.1"), Some((0, 1, 1)));
        assert_eq!(parse_version("V1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_version("abc"), None);
    }

    #[test]
    fn is_newer_compares_semantically() {
        assert!(is_newer("v0.1.1", "0.1.0"));
        assert!(is_newer("v0.2.0", "v0.1.9"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("v0.1.0", "0.2.0"));
        assert!(!is_newer("garbage", "0.1.0"));
    }
}
