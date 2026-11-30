//! 日期选择控件：无时分秒，点按钮弹出日历（月份导航 + 点选日期）。

use chrono::{Datelike, NaiveDate};
use eframe::egui;

/// 渲染一个日期字段：按钮显示当前值，点击弹出日历弹层。
/// * `id_salt` —— 控件唯一标识（弹层/状态存储用）
/// * `value` —— 当前日期；None 显示“请选择日期”
pub fn date_field(ui: &mut egui::Ui, id_salt: &str, value: &mut Option<NaiveDate>, width: f32) {
    let id = egui::Id::new(id_salt);
    let open_id = id.with("open");
    let ym_id = id.with("ym");

    let label = match value {
        Some(d) => format!("🗓 {} ▾", d.format("%Y-%m-%d")),
        None => "🗓 请选择日期 ▾".to_string(),
    };
    let resp = ui.add_sized([width, 22.0], egui::Button::new(label));

    let mut open = ui.ctx().data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
    if resp.clicked() {
        open = !open;
        // 打开时把浏览月份重置为当前值所在月
        if open {
            let (y, m) = value
                .map(|d| (d.year(), d.month()))
                .unwrap_or_else(|| (chrono::Local::now().year(), chrono::Local::now().month()));
            ui.ctx().data_mut(|d| d.insert_temp(ym_id, (y, m)));
        }
        ui.ctx().data_mut(|d| d.insert_temp(open_id, open));
    }

    if !open {
        return;
    }

    let area_resp = egui::Area::new(id.with("popup"))
        .order(egui::Order::Foreground)
        .fixed_pos(resp.rect.left_bottom() + egui::vec2(0.0, 2.0))
        .constrain(true)
        .show(ui.ctx(), |ui| {
            // 固定宽度，杜绝“内容撑大 → Area 记忆尺寸变大 → 下帧更宽”的正反馈
            ui.set_min_size(egui::vec2(238.0, 0.0));
            ui.set_max_width(238.0);
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_size(egui::vec2(232.0, 0.0));
                ui.set_max_width(232.0);
                calendar_ui(ui, ym_id, value);
            });
        });

    // 点击弹层与按钮以外的区域 → 关闭
    let popup_rect = area_resp.response.rect;
    let clicked = ui.input(|i| i.pointer.any_click());
    if clicked {
        let pos = ui.input(|i| i.pointer.interact_pos());
        let inside_popup = pos.map(|p| popup_rect.contains(p)).unwrap_or(false);
        let inside_button = pos.map(|p| resp.rect.contains(p)).unwrap_or(false);
        if !inside_popup && !inside_button {
            ui.ctx().data_mut(|d| d.insert_temp(open_id, false));
        }
    }
}

/// 日历主体：月份导航 + 星期表头 + 日期网格。
fn calendar_ui(ui: &mut egui::Ui, ym_id: egui::Id, value: &mut Option<NaiveDate>) {
    let (mut year, mut month) = ui
        .ctx()
        .data(|d| d.get_temp::<(i32, u32)>(ym_id).unwrap_or_else(|| {
            let today = chrono::Local::now().date_naive();
            (today.year(), today.month())
        }));

    ui.horizontal(|ui| {
        if ui.small_button("‹").clicked() {
            month -= 1;
            if month == 0 {
                month = 12;
                year -= 1;
            }
        }
        ui.strong(format!("{year}年{month}月"));
        if ui.small_button("›").clicked() {
            month += 1;
            if month > 12 {
                month = 1;
                year += 1;
            }
        }
        if ui.small_button("今天").clicked() {
            let today = chrono::Local::now().date_naive();
            *value = Some(today);
            year = today.year();
            month = today.month();
        }
        // 月份状态每帧统一持久化（导航/今天 都生效）
        ui.ctx().data_mut(|d| d.insert_temp(ym_id, (year, month)));
    });

    ui.add_space(2.0);
    // Grid id 按日历实例区分，避免两个日历共享列宽状态互相干扰
    egui::Grid::new(ym_id.with("grid"))
        .num_columns(7)
        .spacing([2.0, 2.0])
        .show(ui, |ui| {
            for w in ["一", "二", "三", "四", "五", "六", "日"] {
                ui.strong(egui::RichText::new(w).size(12.0));
            }
            ui.end_row();

            let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
            let first_weekday = first.weekday().num_days_from_monday() as u32;
            let next_month_first = if month == 12 {
                NaiveDate::from_ymd_opt(year + 1, 1, 1).unwrap()
            } else {
                NaiveDate::from_ymd_opt(year, month + 1, 1).unwrap()
            };
            let days_in_month = (next_month_first - first).num_days() as u32;

            // 首行前置空位
            for _ in 0..first_weekday {
                ui.label("");
            }
            for day in 1..=days_in_month {
                let date = NaiveDate::from_ymd_opt(year, month, day).unwrap();
                let is_selected = Some(date) == *value;
                let btn = if is_selected {
                    egui::Button::new(egui::RichText::new(day.to_string()).strong())
                        .fill(egui::Color32::from_rgb(60, 130, 80))
                } else {
                    egui::Button::new(egui::RichText::new(day.to_string()).size(12.0))
                };
                if ui.add_sized([30.0, 20.0], btn).clicked() {
                    *value = Some(date);
                }
                // 周日换行
                if date.weekday() == chrono::Weekday::Sun {
                    ui.end_row();
                }
            }
        });
}
