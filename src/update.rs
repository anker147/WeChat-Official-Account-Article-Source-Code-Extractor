//! 软件更新检查：读取 GitHub 仓库最新的带安装包的 Release，
//! 比对版本号，下载安装包并静默安装（增量覆盖，用户数据保留）。

use anyhow::{anyhow, Context, Result};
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

/// 下载安装包到临时目录，返回本地路径。
/// 使用独立的宽松超时客户端（5 分钟总超时），避免大文件在较慢网络下被 30 秒总超时掐断。
pub fn download_installer(_client: &reqwest::blocking::Client, info: &ReleaseInfo) -> Result<PathBuf> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(crate::net::DESKTOP_UA)
        .timeout(std::time::Duration::from_secs(300))
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()
        .context("构建下载客户端失败")?;
    let bytes = client
        .get(&info.asset_url)
        .send()
        .context("下载安装包失败")?
        .error_for_status()
        .context("下载安装包返回错误")?
        .bytes()
        .context("读取安装包失败")?;
    if bytes.len() < 100_000 {
        return Err(anyhow!(
            "下载内容异常（仅 {} 字节），可能是网络限制或占位响应",
            bytes.len()
        ));
    }
    let dir = std::env::temp_dir();
    let path = dir.join(&info.asset_name);
    std::fs::write(&path, &bytes).with_context(|| format!("写入 {} 失败", path.display()))?;
    Ok(path)
}

/// 静默运行安装程序（NSIS /S：增量覆盖安装，不删除用户数据）。
/// `install_dir` 通过 /D= 传给安装程序——升级时安装回原来的目录，
/// 而不是落回默认路径。调用后主程序应退出。
pub fn run_installer_silent(path: &std::path::Path, install_dir: &std::path::Path) -> Result<()> {
    let mut cmd = std::process::Command::new(path);
    // /D= 必须是最后一个参数且不能被引号包裹（NSIS 语法），
    // Rust 默认会给含空格的参数加引号，因此用 raw_arg 原样传递
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.raw_arg("/S");
        cmd.raw_arg(format!("/D={}", install_dir.display()));
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        cmd.arg("/S").arg(format!("/D={}", install_dir.display()));
    }
    cmd.spawn()
        .with_context(|| format!("启动安装程序失败：{}", path.display()))?;
    Ok(())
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
