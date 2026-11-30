//! 微信公众号推文源码提取工具（库入口）。
//!
//! 模块划分：
//! * [`extract`] —— 核心：抓取文章页并剔除前后标配，输出正文 HTML 源码
//! * [`platform`] —— 公众号管理平台接口（搜索公众号、按时间范围拉取文章列表）
//! * [`login`] —— 内嵌登录窗口自动抓取登录凭证
//! * [`task`] —— 批量任务后台线程与事件
//! * [`app`] —— egui 图形界面
//! * [`config`] / [`fsio`] / [`net`] —— 设置、文件输出、HTTP

pub mod accounts;
pub mod app;
pub mod config;
pub mod datepick;
pub mod docx_export;
pub mod export_index;
pub mod extract;
pub mod fsio;
pub mod logger;
pub mod login;
pub mod net;
pub mod platform;
pub mod task;
pub mod update;
