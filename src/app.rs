//! egui 图形界面：单篇提取 / 批量提取 / 设置，底部滚动日志。

use crate::config::{Config, OutputEncoding};
use crate::login::LoginOutcome;
use crate::platform::BizAccount;
use crate::task::{self, TaskEvent, TaskItem, TaskStatus};
use chrono::NaiveDate;
use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Single,
    Batch,
    Settings,
}

#[derive(PartialEq, Clone, Copy)]
enum BatchMode {
    Platform,
    Links,
}

/// 设置页"软件更新"的界面状态。
#[derive(Clone)]
enum UpdateUi {
    Idle,
    Checking,
    UpToDate,
    Available(crate::update::ReleaseInfo),
    Failed(String),
}

pub struct App {
    cfg: Config,
    tab: Tab,
    batch_mode: BatchMode,

    // 单篇
    single_url: String,
    single_msg: Option<String>,
    single_task_index: Option<usize>,

    // 批量（平台模式）
    #[allow(dead_code)]
    account_query: String,
    search_results: Vec<BizAccount>,
    selected_biz: Option<usize>,
    start_date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
    /// 当前登录账号身份：(昵称, user_name)。appmsg 只能拉登录账号自己的文章。
    own_account: Option<(String, String)>,
    /// 已保存的账号列表（免扫码切换）
    accounts: Vec<crate::accounts::SavedAccount>,
    /// 账号管理弹窗是否打开
    account_dialog_open: bool,
    /// 正在验证中的账号 user_name
    switch_checking: Option<String>,

    // 批量（链接模式）
    links_text: String,

    // 任务（单篇/批量共用的提取记录，持久化于 history.json）
    tasks: Vec<TaskItem>,
    /// 当前运行涉及的任务索引（用于取消时标记状态）
    active_run: Option<Vec<usize>>,
    progress_done: usize,
    progress_failed: usize,
    /// 本次运行的总篇数（用于总进度条）
    run_total: usize,
    /// 上次保存时的输出目录（用于检测目录变更）
    saved_output_dir: String,
    /// 待确认的文件迁移：(旧目录, 新目录)
    migration_pending: Option<(String, String)>,
    /// 当前篇的实时阶段：(任务索引, 阶段描述, 0~1)
    current_stage: Option<(usize, String, f32)>,
    busy: bool,
    searching: bool,
    listing: bool,
    cancel: Option<Arc<AtomicBool>>,

    // 事件通道
    events_tx: Option<Sender<TaskEvent>>,
    events_rx: Option<Receiver<TaskEvent>>,

    // 登录窗口 / 后台凭证任务
    login_rx: Option<Receiver<anyhow::Result<LoginOutcome>>>,
    login_pending: bool,

    // 软件更新 / 占用统计
    update_ui: UpdateUi,
    update_downloading: bool,
    update_dialog_open: bool,
    download_progress: Option<(u64, u64, usize)>,
    usage_bytes: Option<u64>,

    // 日志
    logs: Vec<String>,
}

impl App {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        crate::config::migrate_legacy_data();
        let cfg = Config::load();
        let initial_output_dir = cfg.output_dir.clone();
        let (tx, rx) = channel();
        // 启动时后台校验导出索引（按目录批量扫描，清理已不存在的文件记录）
        {
            let tx_idx = tx.clone();
            std::thread::spawn(move || {
                let removed = crate::export_index::validate();
                if removed > 0 {
                    let _ = tx_idx.send(TaskEvent::Log(format!(
                        "已清理 {removed} 条失效的导出记录（对应文件已不存在）"
                    )));
                }
            });
        }
        // 启动时静默检查更新（有新版本时写日志提醒）
        {
            let tx2 = tx.clone();
            std::thread::spawn(move || {
                let result = check_for_updates();
                let _ = tx2.send(TaskEvent::UpdateCheckDone(result));
            });
        }
        App {
            cfg,
            tab: Tab::Single,
            batch_mode: BatchMode::Platform,
            single_url: String::new(),
            single_msg: None,
            single_task_index: None,
            account_query: String::new(),
            search_results: Vec::new(),
            selected_biz: None,
            start_date: None,
            end_date: None,
            own_account: None,
            accounts: crate::accounts::load_accounts(),
            account_dialog_open: false,
            switch_checking: None,
            links_text: String::new(),
            tasks: crate::task::load_history(),
            active_run: None,
            progress_done: 0,
            progress_failed: 0,
            run_total: 0,
            current_stage: None,
            saved_output_dir: initial_output_dir,
            migration_pending: None,
            busy: false,
            searching: false,
            listing: false,
            cancel: None,
            events_tx: Some(tx),
            events_rx: Some(rx),
            login_rx: None,
            login_pending: false,
            update_ui: UpdateUi::Idle,
            update_downloading: false,
            update_dialog_open: false,
            download_progress: None,
            usage_bytes: None,
            logs: vec!["欢迎使用微信公众号推文源码提取工具。".to_string()],
        }
    }

    fn log(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        // 同步写入安装目录下的文件日志（logs/app.log，带滚动上限，不无限膨胀）
        crate::logger::write_log_line(&msg);
        self.logs.push(msg);
        if self.logs.len() > 500 {
            let drop = self.logs.len() - 500;
            self.logs.drain(0..drop);
        }
    }

    fn save_cfg(&mut self) {
        if let Err(e) = self.cfg.save() {
            self.log(format!("保存设置失败：{e:#}"));
        }
        self.check_output_dir_change();
    }

    /// 输出目录变更检测：若新目录与旧目录不同，且旧目录中存在已导出的
    /// txt/docx 文件，则弹出「是否迁移旧文件」对话框。
    fn check_output_dir_change(&mut self) {
        let cur = self.cfg.output_dir.trim().to_string();
        if self.saved_output_dir == cur {
            return;
        }
        let old = self.saved_output_dir.clone();
        self.saved_output_dir = cur.clone();

        let new_path = std::path::PathBuf::from(&cur);
        let old_path = std::path::PathBuf::from(&old);
        if cur.is_empty() || old.is_empty() || new_path == old_path {
            return;
        }
        // 只统计"本工具导出过"的文件（持久化索引），而不是目录里所有 txt/docx
        let count = crate::export_index::files_in_dir(&old_path)
            .into_iter()
            .filter(|p| p.is_file())
            .count();
        if count > 0 {
            self.log(format!(
                "输出目录已更改为：{cur}（旧目录中有 {count} 个导出文件）"
            ));
            self.migration_pending = Some((old, cur));
        } else {
            self.log(format!("输出目录已更改为：{cur}"));
        }
    }

    /// 执行旧输出目录中的导出文件迁移（仅 txt/docx），并同步更新提取记录路径。
    fn run_migration(&mut self, old_dir: String, new_dir: String) {
        let old_p = std::path::PathBuf::from(&old_dir);
        let new_p = std::path::PathBuf::from(&new_dir);
        let allowed: std::collections::HashSet<std::path::PathBuf> =
            crate::export_index::files_in_dir(&old_p).into_iter().collect();
        match crate::fsio::migrate_indexed_files(&old_p, &new_p, &allowed) {
            Ok(moved) => {
                let mut updated = 0usize;
                for (o, n) in &moved {
                    // 同步持久化导出索引
                    crate::export_index::replace_path(o, n);
                    let os = o.display().to_string();
                    let ns = n.display().to_string();
                    for t in self.tasks.iter_mut() {
                        if t.path.as_deref() == Some(os.as_str()) {
                            t.path = Some(ns.clone());
                            updated += 1;
                        }
                    }
                }
                if moved.len() > 0 {
                    self.persist_history();
                }
                self.log(format!(
                    "✅ 已迁移 {} 个导出文件到新目录（同步更新 {updated} 条提取记录的路径）",
                    moved.len()
                ));
            }
            Err(e) => self.log(format!("迁移旧输出文件失败：{e:#}")),
        }
    }

    /// 询问是否迁移旧输出文件的对话框。
    fn ui_migration_dialog(&mut self, ctx: &egui::Context) {
        let Some((old_dir, new_dir)) = self.migration_pending.clone() else {
            return;
        };
        let mut open = true;
        egui::Window::new(egui::RichText::new("输出目录已更改").strong())
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(520.0);
                ui.label("检测到输出目录已更改：");
                ui.add_space(4.0);
                ui.monospace(format!("旧目录：{old_dir}"));
                ui.monospace(format!("新目录：{new_dir}"));
                ui.add_space(6.0);
                ui.label(
                    "是否把旧目录中**本工具导出过**的文件迁移到新目录？",
                );
                ui.label(
                    egui::RichText::new(
                        "只迁移导出索引中记录的文件；目录里的其他文档、图片、脚本等一律不动。",
                    )
                    .small()
                    .weak(),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(egui::Button::new(egui::RichText::new("迁移旧文件").strong()))
                        .clicked()
                    {
                        self.run_migration(old_dir.clone(), new_dir.clone());
                        self.migration_pending = None;
                    }
                    if ui.button("不迁移，仅使用新目录").clicked() {
                        self.migration_pending = None;
                        self.log(format!("已切换到新输出目录：{new_dir}"));
                    }
                });
            });
        if !open {
            self.migration_pending = None;
        }
    }

    /// 把当前提取记录写入 history.json。
    fn persist_history(&mut self) {
        if let Err(e) = crate::task::save_history(&self.tasks) {
            self.log(format!("保存提取记录失败：{e:#}"));
        }
    }

    /// 用系统默认应用打开文件（ShellExecuteW "open" 动词，标准方式，无黑框）。
    fn open_with_default_app(&mut self, path: &str) {
        if !std::path::Path::new(path).exists() {
            self.log(format!("文件不存在：{path}"));
            return;
        }
        match crate::update::shell_execute(path, "") {
            Ok(()) => self.log(format!("已打开：{path}")),
            Err(e) => self.log(format!("打开失败：{e}")),
        }
    }

    fn tx(&self) -> Sender<TaskEvent> {
        self.events_tx.clone().expect("events_tx")
    }

    /// 静默安装已启动：保存数据后关闭软件（安装程序随后覆盖文件）。
    fn close_for_update(&mut self, ctx: &egui::Context) {
        self.save_cfg();
        self.persist_history();
        crate::logger::write_log_line("更新安装程序已启动，软件退出。");
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    // ---------- 事件轮询 ----------

    fn poll_events(&mut self, ctx: &egui::Context) {
        let mut incoming = Vec::new();
        if let Some(rx) = &self.events_rx {
            while let Ok(ev) = rx.try_recv() {
                incoming.push(ev);
            }
        }
        for ev in incoming {
            self.handle_event(ev, ctx);
        }

        let mut login_result = None;
        if let Some(rx) = &self.login_rx {
            match rx.try_recv() {
                Ok(res) => login_result = Some(res),
                Err(TryRecvError::Disconnected) => {
                    if self.login_pending {
                        login_result = Some(Err(anyhow::anyhow!("登录窗口异常退出")));
                    }
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(res) = login_result {
            self.login_pending = false;
            self.login_rx = None;
            self.apply_login(res);
        }
    }

    fn handle_event(&mut self, ev: TaskEvent, ctx: &egui::Context) {
        match ev {
            TaskEvent::Log(msg) => {
                self.log(msg);
            }
            TaskEvent::SearchDone(list) => {
                self.searching = false;
                self.log(format!("搜索到 {} 个公众号，请点击选择", list.len()));
                self.search_results = list;
                self.selected_biz = None;
            }
            TaskEvent::SearchFailed(e) => {
                self.searching = false;
                self.log(format!("搜索公众号失败：{e}"));
            }
            TaskEvent::ListDone(list) => {
                self.listing = false;
                // 成功拉到列表 = 限频已解除，清除冷却标记
                if !list.is_empty() && self.cfg.rate_limited_at > 0 {
                    self.cfg.rate_limited_at = 0;
                    self.save_cfg();
                }
                if list.is_empty() {
                    self.log(
                        "所选时间范围内没有文章（详见上方日志中的账号文章时间范围），请调整日期后重试。",
                    );
                    return;
                }
                self.log(format!("时间范围内共 {} 篇文章，开始自动提取…", list.len()));
                let mut pairs = Vec::new();
                let mut indices = Vec::new();
                for a in &list {
                    let mut t = TaskItem::new(&a.link);
                    t.title = Some(a.title.clone());
                    self.tasks.push(t);
                    let idx = self.tasks.len() - 1;
                    indices.push(idx);
                    pairs.push((idx, a.link.clone()));
                }
                self.active_run = Some(indices);
                self.run_total = pairs.len();
                self.current_stage = None;
                self.progress_done = 0;
                self.progress_failed = 0;
                let job = task::ExtractJob::from_config(&self.cfg);
                self.cancel = Some(task::spawn_extract(pairs, job, self.tx()));
                self.busy = true;
            }
            TaskEvent::ListFailed(e) => {
                self.listing = false;
                self.log(format!("拉取文章列表失败：{e}"));
            }
            TaskEvent::OwnAccount { nick_name, user_name } => {
                self.own_account = Some((nick_name.clone(), user_name.clone()));
                // 当前凭证可用 → 记入账号列表（免扫码切换）
                if self.cfg.credentials_ready() {
                    crate::accounts::upsert(
                        &mut self.accounts,
                        crate::accounts::SavedAccount {
                            nick_name,
                            user_name,
                            cookie: self.cfg.cookie.clone(),
                            token: self.cfg.token.clone(),
                            saved_at: crate::accounts::now_ts(),
                            last_failed_at: 0,
                        },
                    );
                    self.persist_accounts();
                }
            }
            TaskEvent::SwitchCheck { user_name, elapsed_ms, result } => {
                self.switch_checking = None;
                let secs = elapsed_ms as f64 / 1000.0;
                match result {
                    Ok(acc) => {
                        self.log(format!(
                            "✅ 账号「{}」会话有效，已切换（无需扫码），耗时 {secs:.2} 秒",
                            acc.nick_name
                        ));
                        crate::accounts::upsert(&mut self.accounts, acc.clone());
                        self.persist_accounts();
                        self.apply_account_switch(acc);
                    }
                    Err(e) => {
                        self.log(format!(
                            "⚠️ 账号切换失败（可能需要重新扫码）：{e}（耗时 {secs:.2} 秒）"
                        ));
                        if let Some(a) = self.accounts.iter_mut().find(|a| a.user_name == user_name) {
                            a.last_failed_at = crate::accounts::now_ts();
                        }
                        self.persist_accounts();
                    }
                }
            }
            TaskEvent::ItemUpdate { index, item } => {
                if index < self.tasks.len() {
                    let terminal = matches!(
                        item.status,
                        TaskStatus::Done | TaskStatus::Failed | TaskStatus::Cancelled
                    );
                    self.tasks[index] = item.clone();
                    if terminal {
                        self.persist_history();
                    }
                }
                if Some(index) == self.single_task_index {
                    match item.status {
                        TaskStatus::Done => {
                            self.single_msg =
                                Some(format!("✅ 已保存：{}", item.path.unwrap_or_default()));
                        }
                        TaskStatus::Failed => {
                            self.single_msg =
                                Some(format!("❌ 失败：{}", item.error.unwrap_or_default()));
                        }
                        _ => {}
                    }
                }
            }
            TaskEvent::Progress { done, failed, .. } => {
                self.progress_done = done;
                self.progress_failed = failed;
            }
            TaskEvent::ItemStage { index, stage, frac } => {
                self.current_stage = Some((index, stage, frac));
            }
            TaskEvent::Finished { cancelled } => {
                if cancelled {
                    // 把本次运行中仍在等待/提取中的条目标记为已取消
                    if let Some(indices) = &self.active_run {
                        for &i in indices {
                            if i < self.tasks.len()
                                && matches!(
                                    self.tasks[i].status,
                                    TaskStatus::Pending | TaskStatus::Fetching
                                )
                            {
                                self.tasks[i].status = TaskStatus::Cancelled;
                            }
                        }
                        self.persist_history();
                    }
                    self.log("任务已取消。");
                }
                self.busy = false;
                self.active_run = None;
                self.cancel = None;
                // 批量结束，把导出索引立即落盘
                crate::export_index::flush();
            }
            TaskEvent::UpdateCheckDone(result) => match result {
                Ok(Some(info)) => {
                    self.update_ui = UpdateUi::Available(info.clone());
                    self.log(format!(
                        "发现新版本 v{}（{}），可在【设置】页下载安装",
                        info.version, info.asset_name
                    ));
                    // 弹窗询问是否更新（含更新公告）
                    self.update_dialog_open = true;
                    ctx.request_repaint();
                }
                Ok(None) => {
                    self.update_ui = UpdateUi::UpToDate;
                    self.log(format!(
                        "软件已是最新版本 v{}。",
                        crate::update::current_version()
                    ));
                }
                Err(e) => {
                    self.update_ui = UpdateUi::Failed(e.clone());
                    self.log(format!("检查更新失败：{e}（如果尚未发布带安装包的版本，属正常现象）"));
                }
            },
            TaskEvent::DownloadProgress { downloaded, total, route } => {
                self.download_progress = Some((downloaded, total, route));
            }
            TaskEvent::UpdateInstallStarted => {
                self.update_downloading = false;
                self.log("安装程序已启动：软件即将退出，更新完成后请重新打开。");
                self.close_for_update(ctx);
            }
        }
        ctx.request_repaint();
    }

    /// 启动更新下载（设置页与更新弹窗共用）。
    fn start_update_download(&mut self, info: crate::update::ReleaseInfo) {
        self.update_downloading = true;
        self.download_progress = None;
        let tx = self.tx();
        let install_dir = crate::config::install_dir();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<()> {
                let path = crate::update::download_installer(&info, &install_dir, &|d, t, r| {
                    let _ = tx.send(TaskEvent::DownloadProgress { downloaded: d, total: t, route: r });
                })?;
                crate::update::run_installer_silent(&path, &install_dir)
            })();
            match result {
                Ok(()) => {
                    let _ = tx.send(TaskEvent::Log(
                        "安装程序已启动：软件即将退出，更新完成后请重新打开。".into(),
                    ));
                    let _ = tx.send(TaskEvent::UpdateInstallStarted);
                }
                Err(e) => {
                    let _ = tx.send(TaskEvent::UpdateCheckDone(Err(format!(
                        "下载或启动安装程序失败：{e:#}"
                    ))));
                }
            }
        });
    }

    /// 发现新版本时的居中弹窗：显示更新公告，询问是否更新。
    fn ui_update_dialog(&mut self, ctx: &egui::Context) {
        let info = match &self.update_ui {
            UpdateUi::Available(i) => i.clone(),
            _ => {
                self.update_dialog_open = false;
                return;
            }
        };
        if !self.update_dialog_open {
            return;
        }
        let mut open = self.update_dialog_open;
        egui::Window::new(egui::RichText::new("🆕 发现新版本").strong())
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!(
                    "当前版本：v{}    最新版本：v{}",
                    crate::update::current_version(),
                    info.version
                ));
                ui.add_space(6.0);
                ui.strong("更新公告：");
                egui::ScrollArea::vertical()
                    .max_height(200.0)
                    .show(ui, |ui| {
                        ui.label(crate::app::clean_release_notes(&info.notes));
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.update_downloading,
                            egui::Button::new(egui::RichText::new("立即更新").strong()),
                        )
                        .clicked()
                    {
                        // 弹窗保持打开并显示下载进度，完成后软件自动退出并静默安装
                        self.start_update_download(info);
                    }
                    if ui
                        .add_enabled(!self.update_downloading, egui::Button::new("稍后再说"))
                        .clicked()
                    {
                        self.update_dialog_open = false;
                    }
                });
                if self.update_downloading {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(download_progress_text(self.download_progress));
                    });
                    ui.label("（下载完成后软件自动退出并安装，稍后重新打开即可）");
                }
            });
        self.update_dialog_open = open;
    }

    fn apply_login(&mut self, res: anyhow::Result<LoginOutcome>) {
        match res {
            Ok(outcome) => {
                self.cfg.cookie = outcome.cookie;
                if !outcome.token.is_empty() {
                    self.cfg.token = outcome.token;
                    self.log("✅ 登录凭证已自动获取并保存。");
                    self.save_cfg();
                    // 登录成功后立即刷新"当前登录账号"显示
                    task::spawn_fetch_own_account(
                        self.cfg.cookie.clone(),
                        self.cfg.token.clone(),
                        self.tx(),
                    );
                } else {
                    // Cookie 已到手，token 为空：后台自动补取
                    let (tx, rx) = channel();
                    self.login_rx = Some(rx);
                    self.login_pending = true;
                    let cookie = self.cfg.cookie.clone();
                    self.log("已获取 Cookie，正在自动补取平台 token…");
                    std::thread::spawn(move || {
                        let res = (|| -> anyhow::Result<LoginOutcome> {
                            let client = crate::net::build_platform_client(&cookie)?;
                            let token = crate::platform::fetch_token(&client)?;
                            Ok(LoginOutcome { cookie, token })
                        })();
                        let _ = tx.send(res);
                    });
                }
            }
            Err(e) => {
                self.log(format!("获取登录凭证失败：{e:#}"));
            }
        }
    }

    // ---------- 动作 ----------

    fn start_single(&mut self) {
        let url = self.single_url.trim().to_string();
        if !url.starts_with("http") {
            self.single_msg = Some("请输入有效的文章链接".to_string());
            return;
        }
        // 追加到共用提取记录列表
        self.tasks.push(TaskItem::new(&url));
        let idx = self.tasks.len() - 1;
        self.single_task_index = Some(idx);
        self.active_run = Some(vec![idx]);
        self.run_total = 1;
        self.current_stage = None;
        self.single_msg = Some("提取中…".to_string());
        self.progress_done = 0;
        self.progress_failed = 0;
        let job = task::ExtractJob::from_config(&self.cfg);
        self.cancel = Some(task::spawn_extract(vec![(idx, url)], job, self.tx()));
        self.busy = true;
    }

    fn persist_accounts(&mut self) {
        if let Err(e) = crate::accounts::save_accounts(&self.accounts) {
            self.log(format!("保存账号列表失败：{e:#}"));
        }
    }

    /// 打开账号管理弹窗：先把当前账号记入列表，再展示可切换的账号。
    fn open_account_manager(&mut self) {
        // 当前账号进入列表（需已知身份；未知则后台取一次，取到后自动入库）
        if self.cfg.credentials_ready() {
            if let Some((nick, user)) = self.own_account.clone() {
                crate::accounts::upsert(
                    &mut self.accounts,
                    crate::accounts::SavedAccount {
                        nick_name: nick,
                        user_name: user,
                        cookie: self.cfg.cookie.clone(),
                        token: self.cfg.token.clone(),
                        saved_at: crate::accounts::now_ts(),
                        last_failed_at: 0,
                    },
                );
                self.persist_accounts();
            } else {
                task::spawn_fetch_own_account(
                    self.cfg.cookie.clone(),
                    self.cfg.token.clone(),
                    self.tx(),
                );
            }
        }
        self.account_dialog_open = true;
    }

    /// 应用账号切换：直接替换凭证（不打开浏览器、不扫码）。
    fn apply_account_switch(&mut self, acc: crate::accounts::SavedAccount) {
        self.cfg.cookie = acc.cookie.clone();
        self.cfg.token = acc.token.clone();
        self.cfg.rate_limited_at = 0;
        self.own_account = Some((acc.nick_name.clone(), acc.user_name.clone()));
        self.save_cfg();
        self.account_dialog_open = false;
        self.log(format!(
            "已切换到账号：{}（{}）",
            acc.nick_name, acc.user_name
        ));
    }

    /// 账号管理弹窗：免扫码切换已保存账号 / 扫码登录新账号。
    fn ui_account_dialog(&mut self, ctx: &egui::Context) {
        if !self.account_dialog_open {
            return;
        }
        let mut open = true;
        egui::Window::new(egui::RichText::new("登录账号管理").strong())
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(560.0);
                ui.label(
                    egui::RichText::new(
                        "已保存的账号可直接切换（会先验证会话，有效则无需扫码）。",
                    )
                    .small()
                    .weak(),
                );
                ui.add_space(6.0);

                if self.accounts.is_empty() {
                    ui.label("（暂无已保存账号，请先扫码登录）");
                }

                let accounts = self.accounts.clone();
                egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                    for acc in &accounts {
                        ui.horizontal(|ui| {
                            let is_current = self
                                .own_account
                                .as_ref()
                                .map(|(_, u)| u == &acc.user_name)
                                .unwrap_or(false);
                            let status = if is_current {
                                egui::RichText::new("（当前）")
                                    .color(egui::Color32::from_rgb(120, 220, 120))
                            } else if acc.is_marked_expired() {
                                egui::RichText::new("（可能已过期）")
                                    .color(egui::Color32::from_rgb(240, 180, 80))
                            } else {
                                egui::RichText::new("（已保存）").weak()
                            };
                            ui.label(
                                egui::RichText::new(format!("{}（{}）", acc.nick_name, acc.user_name))
                                    .strong(),
                            );
                            ui.label(status);
                            let checking = self
                                .switch_checking
                                .as_deref()
                                .map(|u| u == acc.user_name)
                                .unwrap_or(false);
                            if ui
                                .add_enabled(
                                    !is_current && !checking,
                                    egui::Button::new(if checking { "验证中…" } else { "切换" }),
                                )
                                .clicked()
                            {
                                self.switch_checking = Some(acc.user_name.clone());
                                self.log(format!(
                                    "正在验证账号「{}」的会话…",
                                    acc.nick_name
                                ));
                                task::spawn_switch_check(acc.clone(), self.tx());
                            }
                            if ui
                                .add_enabled(!is_current, egui::Button::new("删除"))
                                .clicked()
                            {
                                let user = acc.user_name.clone();
                                crate::accounts::remove(&mut self.accounts, &user);
                                self.persist_accounts();
                                self.log(format!("已从列表删除账号：{user}"));
                            }
                        });
                    }
                });

                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.login_pending,
                            egui::Button::new("扫码登录新账号"),
                        )
                        .on_hover_text("清空当前凭证与浏览器登录态，打开登录窗口扫码")
                        .clicked()
                    {
                        self.account_dialog_open = false;
                        self.switch_account();
                    }
                    if self.login_pending {
                        ui.spinner();
                    }
                    ui.label(
                        egui::RichText::new("凭证以明文保存在安装目录 accounts.json，请勿分享")
                            .small()
                            .weak(),
                    );
                });
            });
        if !open {
            self.account_dialog_open = false;
        }
    }

    /// 更换登录账号：清空凭证 + 清除浏览器登录态 + 打开登录窗口。
    fn switch_account(&mut self) {
        if self.login_pending {
            return;
        }
        // 1) 清空凭证
        self.cfg.cookie.clear();
        self.cfg.token.clear();
        self.cfg.rate_limited_at = 0;
        self.own_account = None;
        self.save_cfg();
        // 2) 清除浏览器登录态（登录子进程启动时也会清一次，这里提前做以便尽快反馈）
        if let Err(e) = crate::login::clear_browser_session() {
            self.log(format!("⚠️ 清除浏览器登录态失败：{e:#}"));
        }
        self.log("已清空凭证与浏览器登录态，正在打开登录窗口，请扫码登录新账号…");
        // 3) 打开登录窗口（子进程带 --fresh，保证是全新扫码页）
        self.start_login();
    }

    fn start_login(&mut self) {
        if self.login_pending {
            return;
        }
        let (tx, rx) = channel();
        self.login_rx = Some(rx);
        self.login_pending = true;
        // 独立子进程承载登录窗口，避免与 GUI 事件循环冲突导致闪退
        crate::login::spawn_login_process(tx);
        self.log("已打开登录窗口：请在窗口中登录公众号平台（mp.weixin.qq.com），登录成功后窗口会自动关闭并抓取凭证。");
    }

    #[allow(dead_code)]
    fn start_search(&mut self) {
        let q = self.account_query.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.searching = true;
        task::spawn_search(self.cfg.cookie.clone(), self.cfg.token.clone(), q.clone(), self.tx());
        self.log(format!("正在搜索公众号“{q}”…"));
    }

    fn start_list(&mut self) {
        // 用户选择的公众号（可选）：用于与登录账号做一致性校验
        let expected = self.selected_biz.and_then(|i| {
            self.search_results
                .get(i)
                .map(|b| (b.fakeid.clone(), b.nickname.clone()))
        });
        let start = match self.start_date {
            Some(d) => d,
            None => {
                self.log("请先选择开始日期");
                return;
            }
        };
        let end = match self.end_date {
            Some(d) => d,
            None => {
                self.log("请先选择结束日期");
                return;
            }
        };
        if start > end {
            self.log("开始日期不能晚于结束日期，请调整");
            return;
        }
        // 账号级限频冷却提示：距上次被限频不足 30 分钟时大概率仍被限
        if self.cfg.rate_limited_at > 0 {
            let elapsed_min = (chrono::Utc::now().timestamp() - self.cfg.rate_limited_at) / 60;
            if elapsed_min < 30 {
                self.log(format!(
                    "⚠️ 距上次平台限频仅 {elapsed_min} 分钟——限频按操作账号计、通常持续 30-60 分钟，\
                     现在重试大概率仍被限。建议：等待冷却结束，或在登录窗口换一个微信账号登录平台。仍将继续尝试…"
                ));
            }
        }
        self.listing = true;
        task::spawn_list_articles(
            self.cfg.cookie.clone(),
            self.cfg.token.clone(),
            expected,
            start,
            end,
            &self.cfg,
            self.tx(),
        );
        self.log(format!(
            "正在拉取文章列表（{} ~ {}），受平台限频影响每页间隔几秒，请耐心等待…",
            start, end
        ));
    }

    fn start_links_batch(&mut self) {
        let urls: Vec<String> = self
            .links_text
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| l.starts_with("http"))
            .collect::<Vec<_>>();
        // 去重，保持顺序
        let mut seen = std::collections::HashSet::new();
        let urls: Vec<String> = urls
            .into_iter()
            .filter(|u| seen.insert(u.clone()))
            .collect();
        if urls.is_empty() {
            self.log("没有可提取的链接（每行需要以 http 开头）");
            return;
        }
        let mut pairs = Vec::new();
        let mut indices = Vec::new();
        for u in &urls {
            self.tasks.push(TaskItem::new(u));
            let idx = self.tasks.len() - 1;
            indices.push(idx);
            pairs.push((idx, u.clone()));
        }
        self.active_run = Some(indices);
        self.run_total = pairs.len();
        self.current_stage = None;
        self.progress_done = 0;
        self.progress_failed = 0;
        let job = task::ExtractJob::from_config(&self.cfg);
        self.cancel = Some(task::spawn_extract(pairs, job, self.tx()));
        self.busy = true;
    }

    fn import_links_file(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("文本文件", &["txt"])
            .add_filter("所有文件", &["*"])
            .set_title("选择链接列表文件")
            .pick_file()
        {
            let content = match std::fs::read(&path) {
                Ok(bytes) => match String::from_utf8(bytes.clone()) {
                    Ok(s) => s,
                    Err(_) => {
                        let (decoded, _, _) = encoding_rs::GB18030.decode(&bytes);
                        decoded.into_owned()
                    }
                },
                Err(e) => {
                    self.log(format!("读取文件失败：{e}"));
                    return;
                }
            };
            let n = content.lines().filter(|l| l.trim().starts_with("http")).count();
            self.links_text.push_str(&content);
            self.log(format!("已导入 {n} 个链接"));
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);
        self.ui_update_dialog(ctx);
        self.ui_account_dialog(ctx);
        self.ui_migration_dialog(ctx);

        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("微信公众号推文源码提取工具");
                ui.separator();
                // 导出模式开关：左源码 / 右文档
                let r1 = ui.radio_value(&mut self.cfg.doc_mode, false, "源码模式");
                let r2 = ui.radio_value(&mut self.cfg.doc_mode, true, "文档模式");
                if r1.changed() || r2.changed() {
                    self.save_cfg();
                    self.log(if self.cfg.doc_mode {
                        "已切换到文档模式：导出 Word 文档（含标题、排版与内嵌图片）"
                    } else {
                        "已切换到源码模式：导出正文 HTML 源码 txt"
                    });
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.selectable_label(self.tab == Tab::Settings, "设置").clicked() {
                        self.tab = Tab::Settings;
                    }
                    if ui.selectable_label(self.tab == Tab::Batch, "批量提取").clicked() {
                        self.tab = Tab::Batch;
                    }
                    if ui.selectable_label(self.tab == Tab::Single, "单篇提取").clicked() {
                        self.tab = Tab::Single;
                    }
                });
            });
        });

        egui::TopBottomPanel::bottom("log_panel").show(ctx, |ui| {
            ui.set_min_height(120.0);
            ui.horizontal(|ui| {
                ui.label("运行日志");
                if ui.small_button("清空").clicked() {
                    self.logs.clear();
                }
            });
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &self.logs {
                        ui.monospace(line);
                    }
                });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            match self.tab {
                Tab::Single => self.ui_single(ui),
                Tab::Batch => self.ui_batch(ui),
                Tab::Settings => self.ui_settings(ui),
            }
        });

        if self.busy || self.searching || self.listing || self.login_pending || self.update_downloading {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }
}

// ---------- 各页签 UI ----------

impl App {
    fn ui_single(&mut self, ui: &mut egui::Ui) {
        ui.heading("单篇提取");
        ui.add_space(6.0);
        ui.label("粘贴微信公众号推文链接（正文源码将保存为 txt，文件名即文章标题）：");
        egui::TextEdit::singleline(&mut self.single_url)
            .hint_text("https://mp.weixin.qq.com/s/…")
            .desired_width(f32::INFINITY)
            .show(ui);
        ui.add_space(6.0);
        ui.add_enabled_ui(!self.busy, |ui| {
            if ui.button("提取并保存").clicked() {
                self.start_single();
            }
        });
        if let Some(m) = &self.single_msg {
            ui.add_space(6.0);
            ui.label(m);
        }
        ui.add_space(10.0);
        ui.separator();
        ui.label("提取记录（单篇与批量共用，持久化保存）");
        self.ui_task_table(ui);
    }

    fn ui_batch(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.batch_mode, BatchMode::Platform, "公众号平台模式（按名称+时间范围）");
            ui.radio_value(&mut self.batch_mode, BatchMode::Links, "链接列表模式");
        });
        ui.separator();
        match self.batch_mode {
            BatchMode::Platform => self.ui_batch_platform(ui),
            BatchMode::Links => self.ui_batch_links(ui),
        }

        ui.add_space(10.0);
        ui.separator();
        self.ui_task_table(ui);
    }

    fn ui_batch_platform(&mut self, ui: &mut egui::Ui) {
        // 顶部：登录按钮（无凭证时=打开登录窗口；已有凭证时=更换登录账号）
        let has_creds = self.cfg.credentials_ready();
        ui.horizontal(|ui| {
            let label = if has_creds {
                "🔄 更换登录账号"
            } else {
                "🔓 打开登录窗口"
            };
            let hover = if has_creds {
                "清空当前凭证与浏览器登录态，并打开登录窗口扫码登录新账号"
            } else {
                "打开登录窗口，扫码登录公众号平台账号"
            };
            if ui
                .add_enabled(
                    !self.login_pending,
                    egui::Button::new(egui::RichText::new(label).strong()),
                )
                .on_hover_text(hover)
                .clicked()
            {
                if has_creds {
                    // 打开账号管理：可直接切换已保存账号（免扫码），也可扫码登录新账号
                    self.open_account_manager();
                } else {
                    self.start_login();
                }
            }
            if self.login_pending {
                ui.spinner();
                ui.label("登录窗口已打开，请扫码登录…");
            } else if has_creds {
                ui.colored_label(egui::Color32::from_rgb(120, 220, 120), "✅ 已获取登录凭证");
            } else {
                ui.colored_label(egui::Color32::from_rgb(240, 180, 80), "⚠️ 尚未获取登录凭证");
            }
        });

        // 当前登录账号（appmsg 只能拉登录账号自己的文章）
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            match &self.own_account {
                Some((nick, user_name)) => {
                    ui.colored_label(
                        egui::Color32::from_rgb(120, 220, 120),
                        format!("当前登录账号：{nick}（{user_name}）"),
                    );
                }
                None => {
                    ui.colored_label(
                        egui::Color32::from_rgb(240, 180, 80),
                        "当前登录账号：未知（登录后自动识别）",
                    );
                }
            }
            if ui.small_button("刷新账号").clicked() && self.cfg.credentials_ready() {
                task::spawn_fetch_own_account(
                    self.cfg.cookie.clone(),
                    self.cfg.token.clone(),
                    self.tx(),
                );
                self.log("正在获取当前登录账号…");
            }
        });
        ui.label(
            egui::RichText::new(
                "说明：微信已限制「文章列表」接口只能拉取当前登录账号自己的文章，要迁移某个公众号的文章，请用该公众号的运营账号登录。",
            )
            .small()
            .weak(),
        );

        // 时间范围（日历控件，无时分秒）
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("时间范围：");
            crate::datepick::date_field(ui, "batch_start_date", &mut self.start_date, 150.0);
            ui.label("至");
            crate::datepick::date_field(ui, "batch_end_date", &mut self.end_date, 150.0);
        });
        ui.horizontal(|ui| {
            let enabled = self.cfg.credentials_ready() && !self.busy && !self.listing;
            if ui
                .add_enabled(enabled, egui::Button::new("拉取文章列表并批量提取"))
                .clicked()
            {
                self.start_list();
            }
            if self.listing {
                ui.spinner();
                ui.label("正在获取登录账号与文章列表，请耐心等待…");
            }
        });
    }

    fn ui_batch_links(&mut self, ui: &mut egui::Ui) {
        ui.label("每行一个文章链接：");
        // 固定可见高度 + 内部滚动：即使粘贴上百条链接，下方按钮也不会被顶出屏幕
        egui::ScrollArea::vertical()
            .id_salt("links_edit_scroll")
            .max_height(200.0)
            .show(ui, |ui| {
                egui::TextEdit::multiline(&mut self.links_text)
                    .hint_text("https://mp.weixin.qq.com/s/…
https://mp.weixin.qq.com/s/…")
                    .desired_rows(8)
                    .desired_width(f32::INFINITY)
                    .show(ui);
            });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("导入链接 txt 文件").clicked() {
                self.import_links_file();
            }
            let enabled = !self.busy;
            if ui
                .add_enabled(enabled, egui::Button::new("开始批量提取"))
                .clicked()
            {
                self.start_links_batch();
            }
            if self.busy {
                ui.spinner();
                if ui.button("取消").clicked() {
                    if let Some(c) = &self.cancel {
                        c.store(true, Ordering::Relaxed);
                    }
                    self.log("已请求取消，正在处理的文章完成后停止…");
                }
            }
        });
    }

    fn ui_task_table(&mut self, ui: &mut egui::Ui) {
        let total = self.tasks.len();
        if total == 0 {
            return;
        }
        if self.busy {
            // ① 当前篇实时进度
            let (cur_frac, cur_text) = match &self.current_stage {
                Some((idx, stage, frac)) => {
                    let name = self
                        .tasks
                        .get(*idx)
                        .map(|t| t.title.clone().unwrap_or_else(|| t.url.clone()))
                        .unwrap_or_default();
                    (
                        *frac,
                        format!(
                            "当前篇（共 {} 篇）：{} — {}",
                            self.run_total.max(1),
                            truncate_title(&name, 24),
                            stage
                        ),
                    )
                }
                None => (
                    0.0,
                    format!("当前篇（共 {} 篇）：准备中…", self.run_total.max(1)),
                ),
            };
            ui.add(egui::ProgressBar::new(cur_frac).text(cur_text));

            // ② 总进度（多篇时显示）
            let run_total = self.run_total.max(1);
            let finished = self.progress_done + self.progress_failed;
            if run_total > 1 {
                let frac = (finished as f32 / run_total as f32).clamp(0.0, 1.0);
                ui.add(egui::ProgressBar::new(frac).text(format!(
                    "总进度：{finished} / 共 {run_total} 篇文章（成功 {}，失败 {}）",
                    self.progress_done, self.progress_failed
                )));
            }

            ui.horizontal(|ui| {
                if ui.button("取消任务").clicked() {
                    if let Some(c) = &self.cancel {
                        c.store(true, Ordering::Relaxed);
                    }
                    self.log("已请求取消…");
                }
            });
        } else {
            ui.horizontal(|ui| {
                ui.label(format!("共 {} 条提取记录（点击“保存位置”可直接打开文件）", total));
                if ui.small_button("清空历史").clicked() {
                    self.tasks.clear();
                    self.single_task_index = None;
                    self.persist_history();
                    self.log("已清空提取记录。");
                }
            });
        }
        ui.add_space(4.0);
        let tasks = self.tasks.clone();
        egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            egui::Grid::new("task_grid")
                .striped(true)
                .num_columns(6)
                .spacing([12.0, 3.0])
                .show(ui, |ui| {
                    ui.strong("文章标题");
                    ui.strong("状态");
                    ui.strong("耗时");
                    ui.strong("提取时间");
                    ui.strong("保存位置（点击打开）");
                    ui.strong("错误信息");
                    ui.end_row();
                    // 最新记录显示在最上面
                    for (i, t) in tasks.iter().enumerate().rev() {
                        let full_title = t.title.clone().unwrap_or_else(|| t.url.clone());
                        ui.label(truncate_title(&full_title, 26))
                            .on_hover_text(&full_title);
                        let (color, text) = match t.status {
                            TaskStatus::Pending => (egui::Color32::GRAY, t.status.label()),
                            TaskStatus::Fetching => (egui::Color32::YELLOW, t.status.label()),
                            TaskStatus::Done => {
                                (egui::Color32::from_rgb(120, 220, 120), t.status.label())
                            }
                            TaskStatus::Failed => (egui::Color32::from_rgb(240, 100, 100), t.status.label()),
                            TaskStatus::Cancelled => (egui::Color32::GRAY, t.status.label()),
                        };
                        ui.colored_label(color, text);
                        // 耗时列
                        ui.monospace(
                            t.elapsed_ms
                                .map(|ms| format!("{:.1}s", ms as f64 / 1000.0))
                                .unwrap_or_default(),
                        );
                        ui.monospace(t.finished_at.clone().unwrap_or_default());
                        // 保存位置：已完成的条目可点击，用默认应用打开
                        if let (TaskStatus::Done, Some(p)) = (&t.status, &t.path) {
                            let file_name = std::path::Path::new(p)
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| p.clone());
                            let resp = ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&file_name)
                                        .color(egui::Color32::from_rgb(110, 170, 255)),
                                )
                                .sense(egui::Sense::click()),
                            );
                            if resp.clicked() {
                                self.open_with_default_app(p);
                            }
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            resp.on_hover_text(p);
                        } else {
                            ui.label("");
                        }
                        ui.label(t.error.clone().unwrap_or_default());
                        ui.end_row();
                        let _ = i;
                    }
                });
        });
    }

    fn ui_settings(&mut self, ui: &mut egui::Ui) {
        // 设置页内容较多，整页可滚动（滚轮/拖拽滚动，不显示滚动条）
        egui::ScrollArea::vertical()
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                self.ui_settings_inner(ui);
            });
    }

    fn ui_settings_inner(&mut self, ui: &mut egui::Ui) {
        ui.heading("设置");
        ui.add_space(6.0);

        egui::Grid::new("settings_grid")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("输出目录：");
                ui.horizontal(|ui| {
                    egui::TextEdit::singleline(&mut self.cfg.output_dir)
                        .desired_width(380.0)
                        .show(ui);
                    if ui.button("浏览…").clicked() {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            self.cfg.output_dir = dir.display().to_string();
                            self.save_cfg();
                        }
                    }
                });
                ui.end_row();

                ui.label("输出编码：");
                egui::ComboBox::from_label("")
                    .selected_text(self.cfg.encoding.label())
                    .show_ui(ui, |ui| {
                        for e in OutputEncoding::all() {
                            ui.selectable_value(&mut self.cfg.encoding, e, e.label());
                        }
                    });
                ui.end_row();

                ui.label("起始关键词（留空=自动跳过开头动图/分隔线）：");
                ui.add(
                    egui::TextEdit::singleline(&mut self.cfg.rules.start_keyword)
                        .hint_text("如：正文以某句固定文案开头时填写")
                        .desired_width(380.0),
                );
                ui.end_row();

                ui.label("自动跳过开头无文本的前标配：");
                ui.checkbox(&mut self.cfg.rules.auto_skip_front, "");
                ui.end_row();

                ui.label("剔除视频/iframe 组件：");
                ui.checkbox(&mut self.cfg.rules.drop_iframes, "");
                ui.end_row();

                ui.label("图片宽度上限（轮播/多图组合不受限）：");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut self.cfg.rules.img_max_width_px)
                            .range(0..=2000)
                            .suffix(" px"),
                    );
                    ui.label("0 = 不限制");
                });
                ui.end_row();

                ui.label("文章列表翻页间隔：");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut self.cfg.list_delay_min_ms)
                            .range(1000..=60000)
                            .suffix(" ~ "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.cfg.list_delay_max_ms)
                            .range(1000..=120000)
                            .suffix(" ms"),
                    );
                });
                ui.end_row();

                ui.label("逐篇提取间隔：");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut self.cfg.extract_delay_min_ms)
                            .range(200..=60000)
                            .suffix(" ~ "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.cfg.extract_delay_max_ms)
                            .range(200..=120000)
                            .suffix(" ms"),
                    );
                });
                ui.end_row();
            });

        ui.add_space(8.0);
        // 结束关键词（多行）
        ui.label("结束关键词（每行一个；命中后，该处之前最近的分隔线到文末全部剔除）：");
        let mut kw_text = self.cfg.rules.end_keywords.join("\n");
        let resp = egui::TextEdit::multiline(&mut kw_text)
            .desired_rows(3)
            .desired_width(380.0)
            .show(ui);
        if resp.response.changed() {
            self.cfg.rules.end_keywords = kw_text
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect();
        }

        ui.add_space(8.0);
        if ui.button("保存设置").clicked() {
            self.save_cfg();
            self.log("设置已保存。");
        }

        ui.add_space(14.0);
        ui.heading("软件更新");
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(format!("当前版本：v{}", crate::update::current_version()));
            let checking = matches!(self.update_ui, UpdateUi::Checking);
            if ui
                .add_enabled(
                    !checking && !self.update_downloading,
                    egui::Button::new("检查更新"),
                )
                .clicked()
            {
                self.update_ui = UpdateUi::Checking;
                let tx = self.tx();
                std::thread::spawn(move || {
                    let _ = tx.send(TaskEvent::UpdateCheckDone(check_for_updates()));
                });
            }
            if checking || self.update_downloading {
                ui.spinner();
            }
        });
        match self.update_ui.clone() {
            UpdateUi::UpToDate => {
                ui.colored_label(egui::Color32::from_rgb(120, 220, 120), "✅ 已是最新版本");
            }
            UpdateUi::Available(info) => {
                ui.colored_label(
                    egui::Color32::from_rgb(240, 180, 80),
                    format!(
                        "🆕 发现新版本 v{}（{}）——覆盖安装，提取记录与设置保留",
                        info.version, info.asset_name
                    ),
                );
                if ui
                    .add_enabled(
                        !self.update_downloading,
                        egui::Button::new("下载并静默安装"),
                    )
                    .clicked()
                {
                    self.start_update_download(info);
                }
                if self.update_downloading {
                    ui.label(format!(
                        "{}（完成后软件会自动退出并静默安装，稍后请重新打开）",
                        download_progress_text(self.download_progress)
                    ));
                }
            }
            UpdateUi::Failed(e) => {
                ui.colored_label(egui::Color32::GRAY, format!("检查更新失败：{e}"));
            }
            UpdateUi::Idle | UpdateUi::Checking => {}
        }

        ui.add_space(14.0);
        ui.heading("软件占用");
        ui.add_space(4.0);
        let dir = crate::config::install_dir();
        ui.label(format!("安装 / 数据目录：{}", dir.display()));
        if self.usage_bytes.is_none() {
            self.usage_bytes = Some(dir_size_recursive(&dir));
        }
        ui.horizontal(|ui| {
            let size_text = self
                .usage_bytes
                .map(human_size)
                .unwrap_or_else(|| "未统计".to_string());
            ui.label(format!("当前占用：{size_text}（程序 + 日志 + 提取记录）"));
            if ui.small_button("刷新").clicked() {
                self.usage_bytes = Some(dir_size_recursive(&dir));
            }
            if ui.small_button("清空日志").clicked() {
                match crate::logger::clear_logs() {
                    Ok(()) => {
                        self.usage_bytes = None;
                        self.log("日志已清空。");
                    }
                    Err(e) => self.log(format!("清空日志失败：{e:#}")),
                }
            }
        });

        ui.add_space(14.0);
        ui.heading("登录凭证（公众号平台 mp.weixin.qq.com）");
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("打开登录窗口自动抓取").clicked() {
                self.start_login();
            }
            if self.login_pending {
                ui.spinner();
            }
            if ui.button("清除凭证").clicked() {
                self.cfg.cookie.clear();
                self.cfg.token.clear();
                self.cfg.rate_limited_at = 0;
                self.own_account = None;
                self.save_cfg();
                // 同时清除浏览器（WebView2）里的登录态，否则下次打开登录窗口
                // 会因旧会话仍有效而立刻判定"已登录"并自动关闭
                match crate::login::clear_browser_session() {
                    Ok(()) => self.log("已清除登录凭证与浏览器登录态（下次登录将重新扫码）。"),
                    Err(e) => self.log(format!("凭证已清除，但浏览器登录态清理失败：{e:#}")),
                }
            }
        });
        ui.add_space(4.0);
        ui.label("手动粘贴 Cookie（兜底方案：浏览器登录后，F12 → Network → 任意请求 → 请求标头 → Cookie 全文复制）：");
        let mut cookie_edit = self.cfg.cookie.clone();
        let resp = egui::TextEdit::multiline(&mut cookie_edit)
            .desired_rows(3)
            .desired_width(500.0)
            .password(false)
            .show(ui);
        if resp.response.changed() {
            self.cfg.cookie = cookie_edit.trim().to_string();
        }
        if ui.button("保存 Cookie 并自动获取 token").clicked() {
            if self.cfg.cookie.trim().is_empty() {
                self.log("Cookie 为空，请先粘贴。");
            } else {
                let (tx, rx) = channel();
                self.login_rx = Some(rx);
                self.login_pending = true;
                let cookie = self.cfg.cookie.clone();
                self.log("正在用 Cookie 获取 token…");
                std::thread::spawn(move || {
                    let res = (|| -> anyhow::Result<LoginOutcome> {
                        let client = crate::net::build_platform_client(&cookie)?;
                        let token = crate::platform::fetch_token(&client)?;
                        Ok(LoginOutcome { cookie, token })
                    })();
                    let _ = tx.send(res);
                });
            }
        }
        if self.cfg.credentials_ready() {
            ui.add_space(4.0);
            ui.colored_label(egui::Color32::from_rgb(120, 220, 120), "✅ 当前凭证可用");
        }
    }
}

/// 启动时的后台更新检查结果（带错误信息）。
fn check_for_updates() -> Result<Option<crate::update::ReleaseInfo>, String> {
    let client = crate::net::build_client().map_err(|e| format!("{e:#}"))?;
    crate::update::fetch_latest(&client).map_err(|e| format!("{e:#}"))
}

/// 递归统计目录大小。
fn dir_size_recursive(dir: &std::path::Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(&d) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if let Ok(meta) = e.metadata() {
                    total += meta.len();
                }
            }
        }
    }
    total
}

/// 人类可读的文件大小。
fn human_size(n: u64) -> String {
    let units = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i + 1 < units.len() {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", units[i])
    }
}

/// 把 Release 公告的 markdown 粗略清理成适合弹窗展示的纯文本
/// （去掉标题井号、加粗星号、反引号，压缩连续空行）。
pub fn clean_release_notes(md: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for raw in md.lines() {
        let line = raw
            .trim()
            .trim_start_matches('#')
            .trim()
            .replace("**", "")
            .replace('`', "");
        if line.is_empty() {
            if out.last().map(|s| !s.is_empty()).unwrap_or(false) {
                out.push(String::new());
            }
            continue;
        }
        out.push(line);
    }
    while out.last().map(|s| s.is_empty()).unwrap_or(false) {
        out.pop();
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_release_notes_strips_markdown() {
        let md = "# v0.1.3 更新\n\n- **新增**：更新弹窗\n- 修复`若干`问题\n";
        let cleaned = clean_release_notes(md);
        assert!(cleaned.contains("v0.1.3 更新"));
        assert!(cleaned.contains("- 新增：更新弹窗"));
        assert!(!cleaned.contains("**"));
        assert!(!cleaned.contains('`'));
    }

    #[test]
    fn clean_release_notes_collapses_blank_runs() {
        let md = "第一行\n\n\n\n第二行";
        let cleaned = clean_release_notes(md);
        assert_eq!(cleaned, "第一行\n\n第二行");
    }
}

/// 更新下载进度的展示文本。
fn download_progress_text(progress: Option<(u64, u64, usize)>) -> String {
    match progress {
        Some((d, t, r)) if t > 0 => format!(
            "正在下载安装包：{:.1} MB / {:.1} MB（线路 {}）",
            d as f64 / 1_048_576.0,
            t as f64 / 1_048_576.0,
            r + 1
        ),
        Some((d, _t, r)) => format!(
            "正在下载安装包：已下载 {:.1} MB（线路 {}）",
            d as f64 / 1_048_576.0,
            r + 1
        ),
        None => "正在准备下载…".to_string(),
    }
}

/// 截断过长文本（按字符计，CJK 算 1 个），超出部分以 … 结尾。
fn truncate_title(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let head: String = s.chars().take(max_chars).collect();
    format!("{head}…")
}
