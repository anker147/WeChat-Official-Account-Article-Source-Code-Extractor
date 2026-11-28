//! 设置持久化：输出目录、提取规则、编码、请求间隔、平台凭证。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 输出文本编码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputEncoding {
    /// UTF-8（无 BOM）
    Utf8,
    /// UTF-8 带 BOM（老版本记事本兼容）
    Utf8Bom,
    /// GB18030（极老的中文网站系统）
    Gb18030,
}

impl OutputEncoding {
    pub fn label(&self) -> &'static str {
        match self {
            OutputEncoding::Utf8 => "UTF-8",
            OutputEncoding::Utf8Bom => "UTF-8（带BOM）",
            OutputEncoding::Gb18030 => "GB18030",
        }
    }

    pub fn all() -> [OutputEncoding; 3] {
        [
            OutputEncoding::Utf8,
            OutputEncoding::Utf8Bom,
            OutputEncoding::Gb18030,
        ]
    }
}

/// 提取规则。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractRules {
    /// 起始关键词：正文从含该文本的元素开始保留。留空则自动跳过开头无文本的前标配。
    pub start_keyword: String,
    /// 是否自动跳过开头无文本的前标配（GIF 动图、分隔线等）。
    pub auto_skip_front: bool,
    /// 结束关键词列表：命中任一关键词的整个尾部容器（含其前的分隔线）全部剔除。
    pub end_keywords: Vec<String>,
    /// 是否剔除 iframe（视频/投票等内嵌组件）。默认保留视频。
    pub drop_iframes: bool,
}

impl Default for ExtractRules {
    fn default() -> Self {
        ExtractRules {
            start_keyword: String::new(),
            auto_skip_front: true,
            end_keywords: vec![
                "点击回顾精彩往期".to_string(),
                "往期精彩回顾".to_string(),
            ],
            drop_iframes: false,
        }
    }
}

/// 应用设置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 输出目录
    pub output_dir: String,
    pub rules: ExtractRules,
    pub encoding: OutputEncoding,
    /// 平台接口翻页请求间隔下限/上限（毫秒）
    pub list_delay_min_ms: u64,
    pub list_delay_max_ms: u64,
    /// mp.weixin.qq.com 登录凭证（Cookie）
    pub cookie: String,
    /// 平台 token（登录后自动提取）
    pub token: String,
    /// 单篇提取间隔下限/上限（毫秒），避免批量过快被限制
    pub extract_delay_min_ms: u64,
    pub extract_delay_max_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            output_dir: default_output_dir(),
            rules: ExtractRules::default(),
            encoding: OutputEncoding::Utf8,
            list_delay_min_ms: 3000,
            list_delay_max_ms: 6000,
            cookie: String::new(),
            token: String::new(),
            extract_delay_min_ms: 1000,
            extract_delay_max_ms: 2500,
        }
    }
}

fn default_output_dir() -> String {
    dirs_desktop().unwrap_or_else(|| ".".to_string())
}

/// 桌面目录（输出默认放桌面，方便找到）。
fn dirs_desktop() -> Option<String> {
    let profile = std::env::var("USERPROFILE").ok()?;
    Some(format!("{profile}\\Desktop"))
}

impl Config {
    fn config_path() -> PathBuf {
        let base = std::env::var("APPDATA")
            .map(|v| PathBuf::from(v).join("wx_article_extractor"))
            .unwrap_or_else(|_| PathBuf::from("."));
        base.join("config.json")
    }

    pub fn load() -> Config {
        let path = Self::config_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Config>(&text) {
                Ok(cfg) => cfg,
                Err(e) => {
                    eprintln!("配置文件解析失败（{e}），使用默认设置");
                    Config::default()
                }
            },
            Err(_) => Config::default(),
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn credentials_ready(&self) -> bool {
        !self.cookie.trim().is_empty() && !self.token.trim().is_empty()
    }
}
