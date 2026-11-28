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

pub struct App {
    cfg: Config,
    tab: Tab,
    batch_mode: BatchMode,

    // 单篇
    single_url: String,
    single_msg: Option<String>,

    // 批量（平台模式）
    account_query: String,
    search_results: Vec<BizAccount>,
    selected_biz: Option<usize>,
    start_date_s: String,
    end_date_s: String,

    // 批量（链接模式）
    links_text: String,

    // 任务
    tasks: Vec<TaskItem>,
    progress_done: usize,
    progress_failed: usize,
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

    // 日志
    logs: Vec<String>,
}

impl App {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let cfg = Config::load();
        let (tx, rx) = channel();
        App {
            cfg,
            tab: Tab::Single,
            batch_mode: BatchMode::Platform,
            single_url: String::new(),
            single_msg: None,
            account_query: String::new(),
            search_results: Vec::new(),
            selected_biz: None,
            start_date_s: String::new(),
            end_date_s: String::new(),
            links_text: String::new(),
            tasks: Vec::new(),
            progress_done: 0,
            progress_failed: 0,
            busy: false,
            searching: false,
            listing: false,
            cancel: None,
            events_tx: Some(tx),
            events_rx: Some(rx),
            login_rx: None,
            login_pending: false,
            logs: vec!["欢迎使用微信公众号推文源码提取工具。".to_string()],
        }
    }

    fn log(&mut self, msg: impl Into<String>) {
        self.logs.push(msg.into());
        if self.logs.len() > 500 {
            let drop = self.logs.len() - 500;
            self.logs.drain(0..drop);
        }
    }

    fn save_cfg(&mut self) {
        if let Err(e) = self.cfg.save() {
            self.log(format!("保存设置失败：{e:#}"));
        }
    }

    fn tx(&self) -> Sender<TaskEvent> {
        self.events_tx.clone().expect("events_tx")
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
                self.log(format!("时间范围内共 {} 篇文章，开始自动提取…", list.len()));
                if list.is_empty() {
                    return;
                }
                let mut tasks = Vec::new();
                let mut urls = Vec::new();
                for a in &list {
                    let mut t = TaskItem::new(&a.link);
                    t.title = Some(a.title.clone());
                    tasks.push(t);
                    urls.push(a.link.clone());
                }
                self.tasks = tasks;
                self.progress_done = 0;
                self.progress_failed = 0;
                let job = task::ExtractJob::from_config(&self.cfg);
                self.cancel = Some(task::spawn_extract(urls, job, self.tx()));
                self.busy = true;
            }
            TaskEvent::ListFailed(e) => {
                self.listing = false;
                self.log(format!("拉取文章列表失败：{e}"));
            }
            TaskEvent::ItemUpdate { index, item } => {
                if index < self.tasks.len() {
                    self.tasks[index] = item.clone();
                }
                if self.tab == Tab::Single && index == 0 {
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
            TaskEvent::Finished { cancelled } => {
                self.busy = false;
                self.cancel = None;
                if cancelled {
                    self.log("批量任务已取消。");
                }
            }
        }
        ctx.request_repaint();
    }

    fn apply_login(&mut self, res: anyhow::Result<LoginOutcome>) {
        match res {
            Ok(outcome) => {
                self.cfg.cookie = outcome.cookie;
                if !outcome.token.is_empty() {
                    self.cfg.token = outcome.token;
                    self.log("✅ 登录凭证已自动获取并保存。");
                    self.save_cfg();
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
        self.tasks = vec![TaskItem::new(&url)];
        self.single_msg = Some("提取中…".to_string());
        self.progress_done = 0;
        self.progress_failed = 0;
        let job = task::ExtractJob::from_config(&self.cfg);
        self.cancel = Some(task::spawn_extract(vec![url], job, self.tx()));
        self.busy = true;
    }

    fn start_login(&mut self) {
        if self.login_pending {
            return;
        }
        let (tx, rx) = channel();
        self.login_rx = Some(rx);
        self.login_pending = true;
        crate::login::open_login_window(tx);
        self.log("已打开登录窗口：请在窗口中登录公众号平台（mp.weixin.qq.com），登录成功后窗口会自动关闭并抓取凭证。");
    }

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
        let fakeid = match self.selected_biz {
            Some(i) if i < self.search_results.len() => self.search_results[i].fakeid.clone(),
            _ => return,
        };
        let start = match NaiveDate::parse_from_str(self.start_date_s.trim(), "%Y-%m-%d") {
            Ok(d) => d,
            Err(_) => {
                self.log("开始日期格式不正确，请用 yyyy-MM-dd，例如 2024-09-01");
                return;
            }
        };
        let end = match NaiveDate::parse_from_str(self.end_date_s.trim(), "%Y-%m-%d") {
            Ok(d) => d,
            Err(_) => {
                self.log("结束日期格式不正确，请用 yyyy-MM-dd，例如 2024-09-30");
                return;
            }
        };
        self.listing = true;
        task::spawn_list_articles(
            self.cfg.cookie.clone(),
            self.cfg.token.clone(),
            fakeid,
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
        let mut tasks = Vec::new();
        for u in &urls {
            tasks.push(TaskItem::new(u));
        }
        self.tasks = tasks;
        self.progress_done = 0;
        self.progress_failed = 0;
        let job = task::ExtractJob::from_config(&self.cfg);
        self.cancel = Some(task::spawn_extract(urls, job, self.tx()));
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

        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("微信公众号推文源码提取工具");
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

        if self.busy || self.searching || self.listing || self.login_pending {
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
        // 凭证状态
        ui.horizontal(|ui| {
            if self.cfg.credentials_ready() {
                ui.colored_label(egui::Color32::from_rgb(120, 220, 120), "✅ 已获取登录凭证");
            } else {
                ui.colored_label(egui::Color32::from_rgb(240, 180, 80), "⚠️ 尚未获取登录凭证");
            }
            if ui.small_button("打开登录窗口自动抓取").clicked() {
                self.start_login();
            }
            if self.login_pending {
                ui.spinner();
            }
        });

        ui.add_space(4.0);
        // 搜索公众号
        ui.horizontal(|ui| {
            ui.label("公众号名称或微信号：");
            let resp = egui::TextEdit::singleline(&mut self.account_query)
                .hint_text("如：HLJ外院信工（支持公众号名称或微信号）")
                .desired_width(320.0)
                .show(ui);
            let enter = resp.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let enabled = self.cfg.credentials_ready() && !self.searching && !self.busy;
            if (ui.add_enabled(enabled, egui::Button::new("搜索公众号")).clicked() || enter)
                && enabled
                && !self.account_query.trim().is_empty()
            {
                self.start_search();
            }
            if self.searching {
                ui.spinner();
            }
        });
        if !self.cfg.credentials_ready() {
            ui.label("提示：请先在右上角【设置】页登录，或粘贴 Cookie。");
        }

        // 搜索结果
        if !self.search_results.is_empty() {
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                let results = self.search_results.clone();
                for (i, b) in results.iter().enumerate() {
                    let text = format!("{} —— {}", b.nickname, b.signature);
                    if ui
                        .selectable_label(self.selected_biz == Some(i), text)
                        .clicked()
                    {
                        self.selected_biz = Some(i);
                    }
                }
            });
        }

        // 时间范围
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("时间范围：");
            ui.add(
                egui::TextEdit::singleline(&mut self.start_date_s)
                    .hint_text("开始 yyyy-MM-dd")
                    .desired_width(130.0),
            );
            ui.label("至");
            ui.add(
                egui::TextEdit::singleline(&mut self.end_date_s)
                    .hint_text("结束 yyyy-MM-dd")
                    .desired_width(130.0),
            );
        });
        ui.horizontal(|ui| {
            let enabled = self.cfg.credentials_ready()
                && self.selected_biz.is_some()
                && !self.busy
                && !self.listing;
            if ui
                .add_enabled(enabled, egui::Button::new("拉取文章列表并批量提取"))
                .clicked()
            {
                self.start_list();
            }
            if self.listing {
                ui.spinner();
                ui.label("受平台限频影响，每页之间有几秒间隔，请耐心等待…");
            }
        });
    }

    fn ui_batch_links(&mut self, ui: &mut egui::Ui) {
        ui.label("每行一个文章链接：");
        egui::TextEdit::multiline(&mut self.links_text)
            .hint_text("https://mp.weixin.qq.com/s/…\nhttps://mp.weixin.qq.com/s/…")
            .desired_rows(10)
            .desired_width(f32::INFINITY)
            .show(ui);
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
        let frac = if total == 0 {
            0.0
        } else {
            (self.progress_done as f32) / (total as f32)
        };
        ui.add(
            egui::ProgressBar::new(frac).text(format!(
                "成功 {} / {}，失败 {}",
                self.progress_done, total, self.progress_failed
            )),
        );
        if self.busy {
            ui.horizontal(|ui| {
                if ui.button("取消批量任务").clicked() {
                    if let Some(c) = &self.cancel {
                        c.store(true, Ordering::Relaxed);
                    }
                    self.log("已请求取消…");
                }
            });
        }
        ui.add_space(4.0);
        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
            egui::Grid::new("task_grid")
                .striped(true)
                .num_columns(4)
                .spacing([12.0, 3.0])
                .show(ui, |ui| {
                    ui.strong("文章标题");
                    ui.strong("状态");
                    ui.strong("保存位置");
                    ui.strong("错误信息");
                    ui.end_row();
                    let tasks = self.tasks.clone();
                    for t in &tasks {
                        ui.label(t.title.clone().unwrap_or_else(|| t.url.clone()));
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
                        ui.label(t.path.clone().unwrap_or_default());
                        ui.label(t.error.clone().unwrap_or_default());
                        ui.end_row();
                    }
                });
        });
    }

    fn ui_settings(&mut self, ui: &mut egui::Ui) {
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
                self.save_cfg();
                self.log("已清除登录凭证。");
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
