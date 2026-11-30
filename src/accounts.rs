//! 多账号管理：保存多个公众号平台账号的登录凭证，切换时免扫码。
//!
//! 设计依据：mp.weixin.qq.com 的会话有效性只取决于 Cookie（slave_sid 等），
//! 与浏览器状态无关。因此无需备份 WebView2 数据，只要保存每个账号的
//! Cookie + token + 身份信息，切换时验证有效性后直接替换即可。
//!
//! 存储位置：`<安装目录>\accounts.json`
//! 注意：Cookie 为明文保存（与 config.json 一致），请勿分享该文件。

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedAccount {
    /// 账号昵称（如"龙外信息工程学院"）
    pub nick_name: String,
    /// 账号 user_name（gh_xxxxxxxx），唯一标识
    pub user_name: String,
    pub cookie: String,
    pub token: String,
    /// 保存时间（Unix 秒）
    pub saved_at: i64,
    /// 最近一次验证失败时间（0 = 从未失败）
    #[serde(default)]
    pub last_failed_at: i64,
}

impl SavedAccount {
    pub fn is_marked_expired(&self) -> bool {
        self.last_failed_at > self.saved_at
    }
}

fn store_path() -> PathBuf {
    crate::config::install_dir().join("accounts.json")
}

pub fn load_accounts() -> Vec<SavedAccount> {
    load_accounts_from(&store_path())
}

pub fn load_accounts_from(path: &std::path::Path) -> Vec<SavedAccount> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<Vec<SavedAccount>>(&text).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

pub fn save_accounts(list: &[SavedAccount]) -> anyhow::Result<()> {
    save_accounts_to(&store_path(), list)
}

pub fn save_accounts_to(path: &std::path::Path, list: &[SavedAccount]) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(list)?)
        .with_context(|| format!("写入账号列表失败：{}", path.display()))?;
    Ok(())
}

/// 新增或更新（按 user_name 匹配）。返回更新后的列表。
pub fn upsert(list: &mut Vec<SavedAccount>, account: SavedAccount) {
    if let Some(pos) = list.iter().position(|a| a.user_name == account.user_name) {
        // 保留旧的失败标记（若新凭证可用，调用方会重置）
        list[pos] = account;
    } else {
        list.push(account);
    }
}

pub fn remove(list: &mut Vec<SavedAccount>, user_name: &str) {
    list.retain(|a| a.user_name != user_name);
}

pub fn now_ts() -> i64 {
    chrono::Utc::now().timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(user: &str) -> SavedAccount {
        SavedAccount {
            nick_name: format!("昵称{user}"),
            user_name: user.to_string(),
            cookie: "slave_sid=abc".to_string(),
            token: "123".to_string(),
            saved_at: 1000,
            last_failed_at: 0,
        }
    }

    #[test]
    fn round_trip() {
        let path = std::env::temp_dir().join(format!("wx_acc_rt_{}.json", std::process::id()));
        let list = vec![mk("gh_a"), mk("gh_b")];
        save_accounts_to(&path, &list).unwrap();
        let loaded = load_accounts_from(&path);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].user_name, "gh_a");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn upsert_replaces_same_user() {
        let mut list = vec![mk("gh_a")];
        let mut updated = mk("gh_a");
        updated.cookie = "slave_sid=new".to_string();
        updated.saved_at = 2000;
        upsert(&mut list, updated);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].cookie, "slave_sid=new");
        upsert(&mut list, mk("gh_b"));
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn remove_by_user() {
        let mut list = vec![mk("gh_a"), mk("gh_b")];
        remove(&mut list, "gh_a");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].user_name, "gh_b");
    }

    #[test]
    fn expired_marker() {
        let mut a = mk("gh_a");
        assert!(!a.is_marked_expired());
        a.last_failed_at = a.saved_at + 10;
        assert!(a.is_marked_expired());
    }
}
