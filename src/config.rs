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
#[serde(default)]
pub struct ExtractRules {
    /// 起始关键词：正文从含该文本的元素开始保留。留空则自动跳过开头无文本的前标配。
    pub start_keyword: String,
    /// 是否自动跳过开头无文本的前标配（GIF 动图、分隔线等）。
    pub auto_skip_front: bool,
    /// 结束关键词列表：命中任一关键词的整个尾部容器（含其前的分隔线）全部剔除。
    pub end_keywords: Vec<String>,
    /// 是否剔除 iframe（视频/投票等内嵌组件）。默认保留视频。
    pub drop_iframes: bool,
    /// 图片宽度上限（px），写入 img 的 max-width。0 = 不限制。
    /// 轮播/多图组合结构（flex 多图行、横向滚动容器、swiper 等）内的图片不限制。
    pub img_max_width_px: u32,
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
            img_max_width_px: 500,
        }
    }
}

/// 应用设置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 输出目录
    pub output_dir: String,
    /// 导出模式：false = 源码模式（HTML 源码 txt），true = 文档模式（Word 文档）
    pub doc_mode: bool,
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
    /// 最近一次平台限频（200013）发生的 Unix 时间戳（秒）；0 = 无记录。
    /// 用于提醒"账号级限频冷却期内重试大概率仍被限"。
    pub rate_limited_at: i64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            output_dir: default_output_dir(),
            doc_mode: false,
            rules: ExtractRules::default(),
            encoding: OutputEncoding::Utf8,
            list_delay_min_ms: 3000,
            list_delay_max_ms: 6000,
            cookie: String::new(),
            token: String::new(),
            extract_delay_min_ms: 300,
            extract_delay_max_ms: 800,
            rate_limited_at: 0,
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

/// 应用安装/运行目录（exe 所在目录）。
/// 配置、提取记录、日志全部存放在这里：卸载 = 删除安装目录，零残余、零注册表。
pub fn install_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 把旧版本存放在 %APPDATA%\wx_article_extractor 的配置/历史迁移到安装目录，
/// 迁移后删除旧目录（避免残余）。
pub fn migrate_legacy_data() {
    let Ok(appdata) = std::env::var("APPDATA") else {
        return;
    };
    let old = PathBuf::from(&appdata).join("wx_article_extractor");
    if !old.exists() {
        return;
    }
    let dir = install_dir();
    for name in ["config.json", "history.json"] {
        let src = old.join(name);
        let dst = dir.join(name);
        if src.exists() && !dst.exists() {
            let _ = std::fs::rename(&src, &dst)
                .or_else(|_| std::fs::copy(&src, &dst).map(|_| ()));
        }
    }
    let _ = std::fs::remove_dir_all(&old);
}

impl Config {
    fn config_path() -> PathBuf {
        install_dir().join("config.json")
    }

    pub fn load() -> Config {
        let path = Self::config_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Config>(&text) {
                Ok(mut cfg) => {
                    // 旧默认 1000~2500ms 偏保守：批量上百篇时纯等待就占几分钟。
                    // 识别到旧默认值则自动下调（用户自定义过的不动）。
                    if cfg.extract_delay_min_ms == 1000 && cfg.extract_delay_max_ms == 2500 {
                        cfg.extract_delay_min_ms = 300;
                        cfg.extract_delay_max_ms = 800;
                    }
                    cfg
                }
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
