#![allow(unused_imports)]

use crate::icons::{Icon, paint_icon};
use crate::state::{
    BgResult, ChatDatePreset, ChatTypeFilter, ContactFilter, ContactSort, ExportFormatChoice,
    FolioApp, GlobalSearchScope, JumpTarget, MonthlyChartRange, NavTab, ScrollGoal, StatsRankTab,
    is_service_or_system,
};
use crate::stats::{
    SpeakerSort, StatsDatePreset, StatsDirectionFilter, StatsPreviewTarget, StatsScope,
    StatsTypeFilter,
};
use crate::theme::{
    self, RADIUS_LG, RADIUS_MD, RADIUS_SM, compact_button, fixed_card, primary_button,
    secondary_button, styled_input,
};
use crate::ui::charts::*;
use crate::ui::widgets::*;
use crate::{cards, images};
use chrono::{Datelike, Local, NaiveDate, TimeZone};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, Vec2, pos2,
};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use wx_core::{Contact, Message, MessagePayload};
use wx_exporter::{ExportOptions, export_messages};

impl FolioApp {
    pub(crate) fn ui_stats_tab(&mut self, ctx: &egui::Context) {
        let p = theme::palette();
        let mut need_requery = false;
        let mut jump_to_chat_stats: Option<(String, String)> = None;
        let mut open_preview: Option<(StatsPreviewTarget, StatsTypeFilter)> = None;
        let mut open_person_detail_req: Option<(String, String, bool, Option<(String, String)>)> =
            None;
        let mut back_to_chat = false;
        let mut reset_filters = false;
        let mut want_pop_history = false;
        let mut want_restore_history_idx: Option<usize> = None;

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg_app).inner_margin(Margin::same(0)))
            .show(ctx, |ui| {
                let page_w = (ui.available_width() - 56.0).clamp(320.0, 1120.0);
                ScrollArea::vertical()
                    .id_salt("folio_stats_scroll")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        Frame::new().inner_margin(Margin::same(28)).show(ui, |ui| {
                            ui.set_min_width(page_w);
                            ui.set_max_width(page_w);

                            // 1. Header row: Title + Inline Scope Switcher + Actions
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                                ui.label(
                                    RichText::new("消息统计")
                                        .size(20.0)
                                        .strong()
                                        .color(p.text_primary),
                                );

                                let is_global = matches!(self.stats_scope, StatsScope::Global);
                                if filter_pill(ui, "全局总统计", is_global) && !is_global {
                                    self.push_stats_history();
                                    self.stats_scope = StatsScope::Global;
                                    self.stats_chat_picker_open = false;
                                    self.stats_member = None;
                                    self.stats_member_picker_open = false;
                                    need_requery = true;
                                }
                                if filter_pill(ui, "单会话统计", !is_global) && is_global {
                                    if let Some(wxid) = self.selected_wxid.clone() {
                                        let name = self.selected_name.clone();
                                        jump_to_chat_stats = Some((wxid, name));
                                    } else if let Some(first) = self
                                        .contacts
                                        .iter()
                                        .find(|c| !is_service_or_system(c))
                                        .or_else(|| self.contacts.first())
                                    {
                                        jump_to_chat_stats = Some((
                                            first.wxid.clone(),
                                            first.display_name().to_string(),
                                        ));
                                    }
                                }

                                if let StatsScope::Conversation { ref name, .. } = self.stats_scope
                                {
                                    let pick_lbl =
                                        format!("会话：{}", cards::truncate_chars(name, 16));
                                    if dropdown_secondary_button(
                                        ui,
                                        &pick_lbl,
                                        self.stats_chat_picker_open,
                                    )
                                    .clicked()
                                    {
                                        self.stats_chat_picker_open = !self.stats_chat_picker_open;
                                        if self.stats_chat_picker_open {
                                            self.stats_member_picker_open = false;
                                        }
                                    }
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let btn_lbl = if self.stats_loading {
                                            "统计中…"
                                        } else {
                                            "刷新统计"
                                        };
                                        if primary_button(
                                            ui,
                                            btn_lbl,
                                            self.db.is_some() && !self.stats_loading,
                                        )
                                        .clicked()
                                        {
                                            need_requery = true;
                                        }
                                        if matches!(
                                            self.stats_scope,
                                            StatsScope::Conversation { .. }
                                        ) && secondary_button(ui, "返回会话").clicked()
                                        {
                                            back_to_chat = true;
                                        }
                                        if let Some(prev) = self.stats_history.last() {
                                            if secondary_button(ui, "← 返回上一级")
                                                .on_hover_text(format!(
                                                    "返回上一级视图：{}",
                                                    prev.short_label()
                                                ))
                                                .clicked()
                                            {
                                                want_pop_history = true;
                                            }
                                        }
                                    },
                                );
                            });

                            // Inline searchable conversation picker when toggled from header
                            if self.stats_chat_picker_open {
                                ui.add_space(8.0);
                                fixed_card(ui, page_w, |ui| {
                                    let pw = (page_w - 40.0).max(180.0);
                                    styled_input(
                                        ui,
                                        &mut self.stats_chat_picker_query,
                                        "搜索联系人或群聊名称…",
                                        pw,
                                        false,
                                    );
                                    ui.add_space(6.0);
                                    let q = self.stats_chat_picker_query.trim().to_lowercase();
                                    let cur_wxid = match &self.stats_scope {
                                        StatsScope::Conversation { wxid, .. } => {
                                            Some(wxid.as_str())
                                        }
                                        StatsScope::Global => None,
                                    };
                                    ScrollArea::vertical()
                                        .id_salt("stats_chat_picker_scroll")
                                        .max_height(210.0)
                                        .auto_shrink([false, true])
                                        .show(ui, |ui| {
                                            let mut shown = 0usize;
                                            for c in &self.contacts {
                                                if !q.is_empty() {
                                                    let hay = format!(
                                                        "{} {} {} {}",
                                                        c.remark, c.nickname, c.alias, c.wxid
                                                    )
                                                    .to_lowercase();
                                                    if !fuzzy_contains(&hay, &q) {
                                                        continue;
                                                    }
                                                }
                                                shown += 1;
                                                if shown > 80 {
                                                    break;
                                                }
                                                let av = self
                                                    .image_cache
                                                    .get_avatar(&c.wxid, self.db.as_ref())
                                                    .map(|t| t.id());
                                                let label = if c.is_chatroom() {
                                                    format!("{}  [群聊]", c.display_name())
                                                } else {
                                                    c.display_name().to_string()
                                                };
                                                let active = cur_wxid == Some(c.wxid.as_str());
                                                if member_picker_row(
                                                    ui,
                                                    pw - 8.0,
                                                    &label,
                                                    av,
                                                    false,
                                                    active,
                                                    true,
                                                ) {
                                                    jump_to_chat_stats = Some((
                                                        c.wxid.clone(),
                                                        c.display_name().to_string(),
                                                    ));
                                                    self.stats_chat_picker_open = false;
                                                }
                                            }
                                        });
                                });
                            }

                            // Interactive breadcrumb trail when user has drilled down across levels
                            if !self.stats_history.is_empty() {
                                ui.add_space(6.0);
                                let cur_lbl = self.snapshot_stats().short_label();
                                let trail_start = self.stats_history.len().saturating_sub(4);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                                    ui.label(RichText::new("路径").size(11.0).color(p.text_muted));
                                    if trail_start > 0 {
                                        ui.label(RichText::new("…").size(11.0).color(p.text_muted));
                                        ui.label(RichText::new("›").size(11.0).color(p.text_muted));
                                    }
                                    for idx in trail_start..self.stats_history.len() {
                                        let lbl = self.stats_history[idx].short_label();
                                        let crumb = ui
                                            .add(
                                                egui::Label::new(
                                                    RichText::new(lbl)
                                                        .size(11.5)
                                                        .color(p.text_secondary),
                                                )
                                                .selectable(false).sense(Sense::click()),
                                            ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text("点击直接回到此层级");
                                        if crumb.hovered() {
                                            ui.ctx()
                                                .set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        if crumb.clicked() {
                                            want_restore_history_idx = Some(idx);
                                        }
                                        ui.label(RichText::new("›").size(11.0).color(p.text_muted));
                                    }
                                    ui.label(
                                        RichText::new(cur_lbl)
                                            .size(11.5)
                                            .strong()
                                            .color(p.accent),
                                    );
                                });
                            }
                            ui.add_space(10.0);

                            // 2. Compact 2-Row Filter Bar Card
                            fixed_card(ui, page_w, |ui| {
                                let inner_w = (page_w - 40.0).max(200.0);

                                // Row 1: Time Range + Services Toggle (Global) + Reset
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                    ui.label(RichText::new("时间").size(11.5).color(p.text_muted));
                                    for (preset, lbl) in StatsDatePreset::ALL {
                                        if filter_pill(ui, lbl, self.stats_date_preset == preset) {
                                            if self.stats_date_preset != preset
                                                || self.stats_focus_date.is_some()
                                                || self.stats_focus_weekday_hour.is_some()
                                            {
                                                self.push_stats_history();
                                            }
                                            self.stats_date_preset = preset;
                                            self.stats_focus_date = None;
                                            self.stats_focus_weekday_hour = None;
                                            if preset == StatsDatePreset::Custom {
                                                let today = Local::now().date_naive();
                                                if self.stats_start_date.trim().is_empty() {
                                                    self.stats_start_date = (today
                                                        - chrono::Duration::days(30))
                                                    .format("%Y-%m-%d")
                                                    .to_string();
                                                }
                                                if self.stats_end_date.trim().is_empty() {
                                                    self.stats_end_date =
                                                        today.format("%Y-%m-%d").to_string();
                                                }
                                            }
                                            need_requery = true;
                                        }
                                    }

                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui
                                                .add(
                                                    egui::Label::new(
                                                        RichText::new("重置筛选")
                                                            .size(11.5)
                                                            .color(p.text_muted),
                                                    )
                                                    .selectable(false).sense(Sense::click()),
                                                ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .clicked()
                                            {
                                                reset_filters = true;
                                            }
                                            if matches!(self.stats_scope, StatsScope::Global) {
                                                ui.add_space(6.0);
                                                if ui
                                                    .checkbox(
                                                        &mut self.stats_include_services,
                                                        RichText::new("含服务号")
                                                            .size(11.5)
                                                            .color(p.text_secondary),
                                                    )
                                                    .changed()
                                                {
                                                    need_requery = true;
                                                }
                                            }
                                        },
                                    );
                                });

                                if self.stats_date_preset == StatsDatePreset::Custom {
                                    let today = Local::now().date_naive();
                                    let default_start = today - chrono::Duration::days(30);
                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                        ui.spacing_mut().interact_size.y = 28.0;
                                        ui.label(RichText::new("从").size(12.0).color(p.text_muted));
                                        let c1 = numeric_date_picker(
                                            ui,
                                            "stats_start_ymd",
                                            &mut self.stats_start_date,
                                            default_start,
                                        );
                                        ui.label(RichText::new("至").size(12.0).color(p.text_muted));
                                        let c2 = numeric_date_picker(
                                            ui,
                                            "stats_end_ymd",
                                            &mut self.stats_end_date,
                                            today,
                                        );
                                        if c1 || c2 || secondary_button(ui, "应用日期").clicked() {
                                            need_requery = true;
                                        }
                                    });
                                }

                                ui.add_space(7.0);

                                // Row 2: Message Type
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                    ui.label(RichText::new("类型").size(11.5).color(p.text_muted));
                                    for (tf, lbl) in StatsTypeFilter::ALL {
                                        if filter_pill(ui, lbl, self.stats_type == tf) {
                                            self.stats_type = tf;
                                            need_requery = true;
                                        }
                                    }
                                });

                                ui.add_space(6.0);

                                // Row 3: Direction + Optional Group Member Picker
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                    ui.label(RichText::new("方向").size(11.5).color(p.text_muted));
                                    for (df, lbl) in StatsDirectionFilter::ALL {
                                        if filter_pill(ui, lbl, self.stats_direction == df) {
                                            self.stats_direction = df;
                                            need_requery = true;
                                        }
                                    }

                                    let is_group_scope = matches!(
                                        &self.stats_scope,
                                        StatsScope::Conversation { wxid, .. }
                                            if wxid.ends_with("@chatroom")
                                    );
                                    if is_group_scope {
                                        ui.add_space(4.0);
                                        let mem_lbl = match self.stats_member.as_deref() {
                                            None => "全部群成员".to_string(),
                                            Some("me") => "仅我".to_string(),
                                            Some(id) => self
                                                .stats_members_cache
                                                .iter()
                                                .find(|c| c.wxid == id)
                                                .map(|c| c.display_name().to_string())
                                                .unwrap_or_else(|| id.to_string()),
                                        };
                                        if dropdown_secondary_button(
                                            ui,
                                            &format!("成员：{mem_lbl}"),
                                            self.stats_member_picker_open,
                                        )
                                        .clicked()
                                        {
                                            self.stats_member_picker_open =
                                                !self.stats_member_picker_open;
                                        }
                                    }
                                });

                                if self.stats_member_picker_open {
                                    ui.add_space(8.0);
                                    let mem_opts: Vec<(String, String, String)> = self
                                        .stats_members_cache
                                        .iter()
                                        .map(|c| {
                                            (
                                                c.wxid.clone(),
                                                c.display_name().to_string(),
                                                format!(
                                                    "{} {} {} {}",
                                                    c.remark, c.nickname, c.alias, c.wxid
                                                )
                                                .to_lowercase(),
                                            )
                                        })
                                        .collect();
                                    let my_wxid = self.config.my_wxid.clone();
                                    if render_member_picker(
                                        ui,
                                        "stats_member_picker",
                                        inner_w,
                                        &mem_opts,
                                        &my_wxid,
                                        self.db.as_ref(),
                                        &mut self.image_cache,
                                        &mut self.stats_member,
                                        &mut self.stats_member_picker_open,
                                        &mut self.stats_member_picker_query,
                                    ) {
                                        need_requery = true;
                                    }
                                }
                            });
                            ui.add_space(12.0);

                            if self.stats_loading && self.stats_report.is_none() {
                                fixed_card(ui, page_w, |ui| {
                                    ui.horizontal(|ui| {
                                        paint_loading_dots(ui);
                                        ui.label(
                                            RichText::new("正在分析消息记录与生成排行榜、热力图，请稍候…")
                                                .size(13.5)
                                                .color(p.text_secondary),
                                        );
                                    });
                                });
                                return;
                            }

                            if self.stats_loading {
                                let target_lbl = self.snapshot_stats().short_label();
                                Frame::new()
                                    .fill(p.accent_soft)
                                    .corner_radius(CornerRadius::same(RADIUS_MD))
                                    .stroke(Stroke::new(1.0_f32, p.accent))
                                    .inner_margin(Margin::symmetric(16, 8))
                                    .show(ui, |ui| {
                                        let bw = (page_w - 32.0).max(160.0);
                                        ui.set_min_width(bw);
                                        ui.set_max_width(bw);
                                        ui.horizontal_wrapped(|ui| {
                                            paint_loading_dots(ui);
                                            ui.label(
                                                RichText::new(format!(
                                                    "正在更新「{target_lbl}」统计数据…"
                                                ))
                                                .size(12.5)
                                                .strong()
                                                .color(p.accent),
                                            );
                                        });
                                    });
                                ui.add_space(10.0);
                            }

                            let Some(report) = self.stats_report.clone() else {
                                fixed_card(ui, page_w, |ui| {
                                    let msg = if self.db.is_none() {
                                        "尚未载入数据库，请先在「导入与解密」中一键解析本机微信"
                                    } else {
                                        "点击右上角「刷新统计」生成消息总览、排行榜与时间热力图"
                                    };
                                    ui.label(
                                        RichText::new(msg).size(13.5).color(p.text_secondary),
                                    );
                                });
                                return;
                            };

                            let wd_names = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

                            // Active Heatmap Drill-Down Indicator Banner (placed RIGHT ABOVE KPIs so it's immediately visible!)
                            if report.focus_date.is_some() || report.focus_weekday_hour.is_some() {
                                let focus_desc = if let Some(fd) = report.focus_date {
                                    let wd = wd_names
                                        [fd.weekday().num_days_from_monday().min(6) as usize];
                                    format!(
                                        "已按热力图锁定日期：{}（{}）· 以下 KPI、排行榜与构成均为当日统计",
                                        fd.format("%Y-%m-%d"),
                                        wd
                                    )
                                } else if let Some((wd, hr)) = report.focus_weekday_hour {
                                    format!(
                                        "已按热力图锁定时段：{} {:02}:00–{:02}:59 · 以下 KPI、排行榜与构成均为该时段统计",
                                        wd_names[wd.min(6)],
                                        hr,
                                        hr
                                    )
                                } else {
                                    String::new()
                                };
                                Frame::new()
                                    .fill(p.accent_soft)
                                    .corner_radius(CornerRadius::same(RADIUS_MD))
                                    .stroke(Stroke::new(1.0_f32, p.accent))
                                    .inner_margin(Margin::symmetric(16, 9))
                                    .show(ui, |ui| {
                                        let bw = (page_w - 32.0).max(160.0);
                                        ui.set_min_width(bw);
                                        ui.set_max_width(bw);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                RichText::new(focus_desc)
                                                    .size(12.5)
                                                    .strong()
                                                    .color(p.accent),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui
                                                        .add(
                                                            egui::Label::new(
                                                                RichText::new("恢复全部时间")
                                                                    .size(12.0)
                                                                    .strong()
                                                                    .color(p.accent),
                                                            )
                                                            .selectable(false).sense(Sense::click()),
                                                        ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                                        .clicked()
                                                    {
                                                        self.push_stats_history();
                                                        self.stats_focus_date = None;
                                                        self.stats_focus_weekday_hour = None;
                                                        need_requery = true;
                                                    }
                                                },
                                            );
                                        });
                                    });
                                ui.add_space(12.0);
                            }

                            // 3. KPI Summary Cards (4 responsive cards)
                            let total = report.total_messages;
                            let sent_pct = if total > 0 {
                                (report.sent_messages as f64 * 100.0 / total as f64).round() as usize
                            } else {
                                0
                            };
                            let avg_day = if report.active_days > 0 {
                                total as f64 / report.active_days as f64
                            } else {
                                0.0
                            };
                            let kpi1_sub = match report.scope {
                                StatsScope::Global => {
                                    format!("涵盖 {} 个活跃会话", report.active_conversations)
                                }
                                StatsScope::Conversation { .. } => {
                                    format!("活跃日均 {:.1} 条", avg_day)
                                }
                            };
                            let kpi2_val =
                                format!("{} / {}", report.sent_messages, report.received_messages);
                            let kpi2_sub = format!("我发出占 {sent_pct}%");
                            let kpi3_sub = report
                                .peak_day
                                .as_ref()
                                .map(|(d, c)| format!("峰值 {d} ({c} 条)"))
                                .unwrap_or_else(|| "暂无峰值".to_string());
                            let kpi4_sub = format!(
                                "最活跃 {} {:02}:00",
                                wd_names[report.peak_weekday.0.min(6)],
                                report.peak_hour.0
                            );

                            if page_w >= 640.0 {
                                let gap = 12.0_f32;
                                let card_w = ((page_w - gap * 3.0) / 4.0).floor();
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;
                                    kpi_card_sub(
                                        ui,
                                        card_w,
                                        "发言总条数",
                                        &total.to_string(),
                                        &kpi1_sub,
                                        true,
                                    );
                                    kpi_card_sub(
                                        ui,
                                        card_w,
                                        "我发出 / 他人发出",
                                        &kpi2_val,
                                        &kpi2_sub,
                                        false,
                                    );
                                    kpi_card_sub(
                                        ui,
                                        card_w,
                                        "活跃天数",
                                        &report.active_days.to_string(),
                                        &kpi3_sub,
                                        false,
                                    );
                                    kpi_card_sub(
                                        ui,
                                        card_w,
                                        "文本总字数",
                                        &format_compact_num(report.total_chars),
                                        &kpi4_sub,
                                        false,
                                    );
                                });
                            } else {
                                let gap = 12.0_f32;
                                let card_w = ((page_w - gap) / 2.0).floor().max(136.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;
                                    kpi_card_sub(
                                        ui,
                                        card_w,
                                        "发言总条数",
                                        &total.to_string(),
                                        &kpi1_sub,
                                        true,
                                    );
                                    kpi_card_sub(
                                        ui,
                                        card_w,
                                        "我发出 / 他人发出",
                                        &kpi2_val,
                                        &kpi2_sub,
                                        false,
                                    );
                                });
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;
                                    kpi_card_sub(
                                        ui,
                                        card_w,
                                        "活跃天数",
                                        &report.active_days.to_string(),
                                        &kpi3_sub,
                                        false,
                                    );
                                    kpi_card_sub(
                                        ui,
                                        card_w,
                                        "文本总字数",
                                        &format_compact_num(report.total_chars),
                                        &kpi4_sub,
                                        false,
                                    );
                                });
                            }
                            ui.add_space(14.0);

                            // Effective initial type filter when opening the previewer from speaker sort
                            let speaker_preview_type = if self.stats_type != StatsTypeFilter::All {
                                self.stats_type
                            } else {
                                match self.stats_speaker_sort {
                                    SpeakerSort::Images => StatsTypeFilter::Image,
                                    SpeakerSort::Audio => StatsTypeFilter::Audio,
                                    SpeakerSort::Chars => StatsTypeFilter::Text,
                                    _ => StatsTypeFilter::All,
                                }
                            };

                            // 4. Core Overview Row: Leaderboards (Left) + Type Breakdown & Monthly Trend (Right)
                            let is_global_report = matches!(report.scope, StatsScope::Global);
                            let render_leaderboard =
                                |app: &mut FolioApp,
                                 ui: &mut egui::Ui,
                                 w: f32,
                                 target_card_h: Option<f32>,
                                 jump_stats: &mut Option<(String, String)>,
                                 open_prev: &mut Option<(StatsPreviewTarget, StatsTypeFilter)>,
                                 open_detail: &mut Option<(
                                     String,
                                     String,
                                     bool,
                                     Option<(String, String)>,
                                 )>| {
                                    let card_top = ui.cursor().top();
                                    fixed_card(ui, w, |ui| {
                                        if let Some(th) = target_card_h {
                                            ui.set_min_height((th - 40.0).max(0.0));
                                        }
                                        let inner_w = (w - 40.0).max(200.0);
                                        if is_global_report {
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                                if filter_pill(
                                                    ui,
                                                    &format!(
                                                        "最活跃会话 ({})",
                                                        report.top_chats.len().min(30)
                                                    ),
                                                    app.stats_rank_tab == StatsRankTab::TopChats,
                                                ) {
                                                    app.stats_rank_tab = StatsRankTab::TopChats;
                                                }
                                                if filter_pill(
                                                    ui,
                                                    &format!(
                                                        "发言人排行 ({})",
                                                        report.speakers.len()
                                                    ),
                                                    app.stats_rank_tab == StatsRankTab::Speakers,
                                                ) {
                                                    app.stats_rank_tab = StatsRankTab::Speakers;
                                                }
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.label(
                                                            RichText::new("点击行预览筛选消息")
                                                                .size(11.0)
                                                                .color(p.text_muted),
                                                        );
                                                    },
                                                );
                                            });
                                        } else {
                                            ui.horizontal_wrapped(|ui| {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "发言人详细统计（共 {} 人）",
                                                        report.speakers.len()
                                                    ))
                                                    .size(14.5)
                                                    .strong()
                                                    .color(p.text_primary),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.label(
                                                            RichText::new("点击行预览筛选消息")
                                                                .size(11.0)
                                                                .color(p.text_muted),
                                                        );
                                                    },
                                                );
                                            });
                                        }

                                        let show_top_chats = is_global_report
                                            && app.stats_rank_tab == StatsRankTab::TopChats;

                                        if show_top_chats {
                                            ui.add_space(10.0);
                                            if report.top_chats.is_empty() {
                                                ui.label(
                                                    RichText::new("当前筛选条件下暂无活跃会话")
                                                        .size(12.5)
                                                        .color(p.text_muted),
                                                );
                                            } else {
                                                let max_chat = report
                                                    .top_chats
                                                    .first()
                                                    .map(|c| c.total)
                                                    .unwrap_or(1)
                                                    .max(1);
                                                let chat_scroll_h = target_card_h
                                                    .map(|th| {
                                                        (card_top + th - 20.0 - ui.cursor().top())
                                                            .max(220.0)
                                                    })
                                                    .unwrap_or(520.0);
                                                ScrollArea::vertical()
                                                    .id_salt("stats_top_chats_scroll")
                                                    .min_scrolled_height(chat_scroll_h)
                                                    .max_height(chat_scroll_h)
                                                    .auto_shrink([false, false])
                                                    .show(ui, |ui| {
                                                        let list_w = (inner_w - 8.0).max(180.0);
                                                        for (idx, chat) in
                                                            report.top_chats.iter().take(30).enumerate()
                                                        {
                                                            let av = app
                                                                .image_cache
                                                                .get_avatar(
                                                                    &chat.wxid,
                                                                    app.db.as_ref(),
                                                                )
                                                                .map(|t| t.id());
                                                            let ratio =
                                                                chat.total as f32 / max_chat as f32;
                                                            let stats_btn_w = 60.0_f32;
                                                            let row_w =
                                                                (list_w - stats_btn_w - 8.0)
                                                                    .max(140.0);
                                                            ui.horizontal(|ui| {
                                                                ui.spacing_mut().item_spacing.x =
                                                                    6.0;
                                                                let (row_r, resp) =
                                                                    ui.allocate_exact_size(
                                                                        Vec2::new(row_w, 46.0),
                                                                        Sense::click(),
                                                                    );
                                                                if resp.hovered() {
                                                                    ui.painter().rect_filled(
                                                                        row_r,
                                                                        CornerRadius::same(
                                                                            RADIUS_MD,
                                                                        ),
                                                                        p.bg_subtle,
                                                                    );
                                                                }
                                                                ui.painter().text(
                                                                    pos2(
                                                                        row_r.left() + 12.0,
                                                                        row_r.center().y,
                                                                    ),
                                                                    Align2::CENTER_CENTER,
                                                                    format!("{}", idx + 1),
                                                                    FontId::monospace(11.5),
                                                                    if idx < 3 {
                                                                        p.accent
                                                                    } else {
                                                                        p.text_muted
                                                                    },
                                                                );
                                                                let av_r = Rect::from_center_size(
                                                                    pos2(
                                                                        row_r.left() + 40.0,
                                                                        row_r.center().y,
                                                                    ),
                                                                    Vec2::splat(28.0),
                                                                );
                                                                paint_avatar_in_rect(
                                                                    ui.painter(),
                                                                    av_r,
                                                                    av,
                                                                    &chat.name,
                                                                    false,
                                                                );
                                                                let text_x = row_r.left() + 62.0;
                                                                let right_x = row_r.right() - 8.0;
                                                                let tag = if chat.is_group {
                                                                    "群"
                                                                } else {
                                                                    "私"
                                                                };
                                                                let count_txt = if resp.hovered() {
                                                                    format!(
                                                                        "{} 条 · 预览 ›",
                                                                        chat.total
                                                                    )
                                                                } else {
                                                                    format!(
                                                                        "{} 条 ({}/{})",
                                                                        chat.total,
                                                                        chat.sent,
                                                                        chat.received
                                                                    )
                                                                };
                                                                let cnt_col = if resp.hovered() {
                                                                    p.accent
                                                                } else {
                                                                    p.text_secondary
                                                                };
                                                                let cnt_galley =
                                                                    ui.painter().layout_no_wrap(
                                                                        count_txt,
                                                                        FontId::monospace(11.0),
                                                                        cnt_col,
                                                                    );
                                                                let name_clip = Rect::from_min_max(
                                                                    pos2(text_x, row_r.top() + 4.0),
                                                                    pos2(
                                                                        (right_x
                                                                            - cnt_galley.size().x
                                                                            - 8.0)
                                                                            .max(text_x + 36.0),
                                                                        row_r.top() + 25.0,
                                                                    ),
                                                                );
                                                                ui.painter()
                                                                    .with_clip_rect(name_clip)
                                                                    .text(
                                                                        pos2(
                                                                            text_x,
                                                                            row_r.top() + 14.0,
                                                                        ),
                                                                        Align2::LEFT_CENTER,
                                                                        format!(
                                                                            "{} [{}]",
                                                                            chat.name, tag
                                                                        ),
                                                                        FontId::proportional(12.5),
                                                                        p.text_primary,
                                                                    );
                                                                ui.painter().galley(
                                                                    pos2(
                                                                        right_x
                                                                            - cnt_galley.size().x,
                                                                        row_r.top() + 14.0
                                                                            - cnt_galley.size().y
                                                                                * 0.5,
                                                                    ),
                                                                    cnt_galley,
                                                                    cnt_col,
                                                                );
                                                                let bar_y = row_r.bottom() - 9.0;
                                                                let bar_w =
                                                                    (right_x - text_x).max(40.0);
                                                                ui.painter().rect_filled(
                                                                    Rect::from_min_size(
                                                                        pos2(text_x, bar_y),
                                                                        Vec2::new(bar_w, 3.5),
                                                                    ),
                                                                    CornerRadius::same(2),
                                                                    p.bg_subtle,
                                                                );
                                                                ui.painter().rect_filled(
                                                                    Rect::from_min_size(
                                                                        pos2(text_x, bar_y),
                                                                        Vec2::new(
                                                                            (bar_w * ratio)
                                                                                .max(3.0),
                                                                            3.5,
                                                                        ),
                                                                    ),
                                                                    CornerRadius::same(2),
                                                                    if idx < 3 {
                                                                        p.accent
                                                                    } else {
                                                                        p.chart_bar_muted
                                                                    },
                                                                );
                                                                if resp
                                                                    .on_hover_text(format!(
                                                                        "在筛选预览器中查看「{}」的消息",
                                                                        chat.name
                                                                    ))
                                                                    .clicked()
                                                                {
                                                                    *open_prev = Some((
                                                                        StatsPreviewTarget::Conversation {
                                                                            wxid: chat.wxid.clone(),
                                                                            name: chat.name.clone(),
                                                                            is_group: chat.is_group,
                                                                        },
                                                                        app.stats_type,
                                                                    ));
                                                                }
                                                                if compact_button(ui, "看统计")
                                                                    .on_hover_text(
                                                                        "钻取该会话的专属统计页",
                                                                    )
                                                                    .clicked()
                                                                {
                                                                    *jump_stats = Some((
                                                                        chat.wxid.clone(),
                                                                        chat.name.clone(),
                                                                    ));
                                                                }
                                                            });
                                                            ui.add_space(2.0);
                                                        }
                                                    });
                                            }
                                        } else {
                                            // Speaker leaderboard (Global Speaker tab or Conversation mode)
                                            ui.add_space(8.0);
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                                                for (s, lbl) in SpeakerSort::ALL {
                                                    if filter_pill(
                                                        ui,
                                                        lbl,
                                                        app.stats_speaker_sort == s,
                                                    ) {
                                                        app.stats_speaker_sort = s;
                                                    }
                                                }
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        styled_input(
                                                            ui,
                                                            &mut app.stats_speaker_query,
                                                            "搜索发言人…",
                                                            138.0,
                                                            false,
                                                        );
                                                    },
                                                );
                                            });
                                            ui.add_space(8.0);

                                            let sq =
                                                app.stats_speaker_query.trim().to_lowercase();
                                            let mut spk_indices: Vec<usize> = report
                                                .speakers
                                                .iter()
                                                .enumerate()
                                                .filter(|(_, s)| {
                                                    sq.is_empty()
                                                        || fuzzy_contains(
                                                            &format!("{} {}", s.name, s.wxid)
                                                                .to_lowercase(),
                                                            &sq,
                                                        )
                                                })
                                                .map(|(i, _)| i)
                                                .collect();
                                            spk_indices.sort_by(|&a, &b| {
                                                let sa = &report.speakers[a];
                                                let sb = &report.speakers[b];
                                                match app.stats_speaker_sort {
                                                    SpeakerSort::Total => sb.total.cmp(&sa.total),
                                                    SpeakerSort::Chars => {
                                                        sb.total_chars.cmp(&sa.total_chars)
                                                    }
                                                    SpeakerSort::Images => {
                                                        sb.image_count.cmp(&sa.image_count)
                                                    }
                                                    SpeakerSort::Audio => {
                                                        sb.audio_count.cmp(&sa.audio_count)
                                                    }
                                                    SpeakerSort::ActiveDays => {
                                                        sb.active_days.cmp(&sa.active_days)
                                                    }
                                                }
                                            });
                                            let max_metric = spk_indices
                                                .first()
                                                .map(|&i| {
                                                    let s = &report.speakers[i];
                                                    match app.stats_speaker_sort {
                                                        SpeakerSort::Total => s.total,
                                                        SpeakerSort::Chars => s.total_chars,
                                                        SpeakerSort::Images => s.image_count,
                                                        SpeakerSort::Audio => s.audio_count,
                                                        SpeakerSort::ActiveDays => s.active_days,
                                                    }
                                                })
                                                .unwrap_or(1)
                                                .max(1);
                                            let grand_total = report.total_messages.max(1) as f64;

                                            if spk_indices.is_empty() {
                                                ui.label(
                                                    RichText::new("当前筛选条件下暂无发言人记录")
                                                        .size(12.5)
                                                        .color(p.text_muted),
                                                );
                                            } else {
                                                let spk_scroll_h = target_card_h
                                                    .map(|th| {
                                                        (card_top + th - 20.0 - ui.cursor().top())
                                                            .max(220.0)
                                                    })
                                                    .unwrap_or(480.0);
                                                ScrollArea::vertical()
                                                    .id_salt("stats_speakers_scroll")
                                                    .min_scrolled_height(spk_scroll_h)
                                                    .max_height(spk_scroll_h)
                                                    .auto_shrink([false, false])
                                                    .show(ui, |ui| {
                                                        let row_w = (inner_w - 8.0).max(180.0);
                                                        for (rank, &idx) in
                                                            spk_indices.iter().take(60).enumerate()
                                                        {
                                                            let sp = &report.speakers[idx];
                                                            let av_key = if sp.is_me {
                                                                app.config.my_wxid.as_str()
                                                            } else {
                                                                sp.wxid.as_str()
                                                            };
                                                            let av = if !av_key.is_empty()
                                                                && av_key != "__me__"
                                                            {
                                                                app.image_cache
                                                                    .get_avatar(
                                                                        av_key,
                                                                        app.db.as_ref(),
                                                                    )
                                                                    .map(|t| t.id())
                                                            } else {
                                                                None
                                                            };
                                                            let metric =
                                                                match app.stats_speaker_sort {
                                                                    SpeakerSort::Total => sp.total,
                                                                    SpeakerSort::Chars => {
                                                                        sp.total_chars
                                                                    }
                                                                    SpeakerSort::Images => {
                                                                        sp.image_count
                                                                    }
                                                                    SpeakerSort::Audio => {
                                                                        sp.audio_count
                                                                    }
                                                                    SpeakerSort::ActiveDays => {
                                                                        sp.active_days
                                                                    }
                                                                };
                                                            let ratio =
                                                                metric as f32 / max_metric as f32;
                                                            let pct =
                                                                sp.total as f64 * 100.0 / grand_total;
                                                            let detail_btn_w = 48.0_f32;
                                                            let main_row_w =
                                                                (row_w - detail_btn_w - 6.0)
                                                                    .max(140.0);

                                                            ui.horizontal(|ui| {
                                                                ui.spacing_mut().item_spacing.x = 6.0;
                                                                let (row_r, resp) =
                                                                    ui.allocate_exact_size(
                                                                        Vec2::new(main_row_w, 54.0),
                                                                        Sense::click(),
                                                                    );
                                                            if resp.hovered() {
                                                                ui.painter().rect_filled(
                                                                    row_r,
                                                                    CornerRadius::same(RADIUS_MD),
                                                                    p.bg_subtle,
                                                                );
                                                            }
                                                            ui.painter().text(
                                                                pos2(
                                                                    row_r.left() + 12.0,
                                                                    row_r.center().y,
                                                                ),
                                                                Align2::CENTER_CENTER,
                                                                format!("{}", rank + 1),
                                                                FontId::monospace(11.5),
                                                                if rank < 3 {
                                                                    p.accent
                                                                } else {
                                                                    p.text_muted
                                                                },
                                                            );
                                                            let av_r = Rect::from_center_size(
                                                                pos2(
                                                                    row_r.left() + 42.0,
                                                                    row_r.center().y,
                                                                ),
                                                                Vec2::splat(30.0),
                                                            );
                                                            paint_avatar_in_rect(
                                                                ui.painter(),
                                                                av_r,
                                                                av,
                                                                &sp.name,
                                                                sp.is_me,
                                                            );
                                                            let tx = row_r.left() + 66.0;
                                                            let rx = row_r.right() - 8.0;
                                                            let right_txt = if resp.hovered() {
                                                                format!(
                                                                    "{} 条 ({:.1}%) · 预览 ›",
                                                                    sp.total, pct
                                                                )
                                                            } else {
                                                                format!(
                                                                    "{} 条 ({:.1}%)",
                                                                    sp.total, pct
                                                                )
                                                            };
                                                            let right_col = if resp.hovered() {
                                                                p.accent
                                                            } else {
                                                                p.text_primary
                                                            };
                                                            let r_galley =
                                                                ui.painter().layout_no_wrap(
                                                                    right_txt,
                                                                    FontId::monospace(11.0),
                                                                    right_col,
                                                                );
                                                            let title = if sp.is_me {
                                                                format!("{} (我)", sp.name)
                                                            } else {
                                                                sp.name.clone()
                                                            };
                                                            let name_clip = Rect::from_min_max(
                                                                pos2(tx, row_r.top() + 3.0),
                                                                pos2(
                                                                    (rx - r_galley.size().x - 8.0)
                                                                        .max(tx + 36.0),
                                                                    row_r.top() + 24.0,
                                                                ),
                                                            );
                                                            ui.painter()
                                                                .with_clip_rect(name_clip)
                                                                .text(
                                                                    pos2(tx, row_r.top() + 13.0),
                                                                    Align2::LEFT_CENTER,
                                                                    title,
                                                                    FontId::proportional(12.5),
                                                                    if sp.is_me {
                                                                        p.accent
                                                                    } else {
                                                                        p.text_primary
                                                                    },
                                                                );
                                                            ui.painter().galley(
                                                                pos2(
                                                                    rx - r_galley.size().x,
                                                                    row_r.top() + 13.0
                                                                        - r_galley.size().y * 0.5,
                                                                ),
                                                                r_galley,
                                                                right_col,
                                                            );

                                                            let detail = format!(
                                                                "字 {} · 图 {} · 音 {} · 视 {} · 文 {} · 活跃 {} 天",
                                                                format_compact_num(sp.total_chars),
                                                                sp.image_count,
                                                                sp.audio_count,
                                                                sp.video_count,
                                                                sp.file_count,
                                                                sp.active_days,
                                                            );
                                                            let detail_clip = Rect::from_min_max(
                                                                pos2(tx, row_r.top() + 23.0),
                                                                pos2(rx, row_r.top() + 41.0),
                                                            );
                                                            ui.painter()
                                                                .with_clip_rect(detail_clip)
                                                                .text(
                                                                    pos2(tx, row_r.top() + 31.0),
                                                                    Align2::LEFT_CENTER,
                                                                    detail,
                                                                    FontId::proportional(10.8),
                                                                    p.text_muted,
                                                                );
                                                            let bar_y = row_r.bottom() - 6.0;
                                                            let bar_w = (rx - tx).max(40.0);
                                                            ui.painter().rect_filled(
                                                                Rect::from_min_size(
                                                                    pos2(tx, bar_y),
                                                                    Vec2::new(bar_w, 3.0),
                                                                ),
                                                                CornerRadius::same(2),
                                                                p.bg_subtle,
                                                            );
                                                            ui.painter().rect_filled(
                                                                Rect::from_min_size(
                                                                    pos2(tx, bar_y),
                                                                    Vec2::new(
                                                                        (bar_w * ratio).max(3.0),
                                                                        3.0,
                                                                    ),
                                                                ),
                                                                CornerRadius::same(2),
                                                                if rank < 3 || sp.is_me {
                                                                    p.accent
                                                                } else {
                                                                    p.chart_bar_muted
                                                                },
                                                            );

                                                            let scope_chat = match &report.scope {
                                                                StatsScope::Conversation {
                                                                    wxid,
                                                                    name,
                                                                } => Some((
                                                                    wxid.clone(),
                                                                    name.clone(),
                                                                )),
                                                                StatsScope::Global => None,
                                                            };
                                                            if resp
                                                                .on_hover_text(format!(
                                                                    "在筛选预览器中查看「{}」的发言记录",
                                                                    sp.name
                                                                ))
                                                                .clicked()
                                                            {
                                                                *open_prev = Some((
                                                                    StatsPreviewTarget::Speaker {
                                                                        wxid: sp.wxid.clone(),
                                                                        name: sp.name.clone(),
                                                                        is_me: sp.is_me,
                                                                        scope_chat: scope_chat.clone(),
                                                                    },
                                                                    speaker_preview_type,
                                                                ));
                                                            }
                                                            if compact_button(ui, "详情")
                                                                .on_hover_text(format!(
                                                                    "查看「{}」个人详细信息卡片",
                                                                    sp.name
                                                                ))
                                                                .clicked()
                                                            {
                                                                *open_detail = Some((
                                                                    sp.wxid.clone(),
                                                                    sp.name.clone(),
                                                                    sp.is_me,
                                                                    scope_chat,
                                                                ));
                                                            }
                                                            });
                                                            ui.add_space(2.0);
                                                        }
                                                    });
                                            }
                                        }
                                    });
                                };

                            let mut clicked_type_filter: Option<StatsTypeFilter> = None;
                            let render_types = |ui: &mut egui::Ui,
                                                w: f32,
                                                active_type: StatsTypeFilter,
                                                out_type: &mut Option<StatsTypeFilter>| {
                                fixed_card(ui, w, |ui| {
                                    let bar_w = (w - 40.0).max(120.0);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("消息类型构成")
                                                .size(14.5)
                                                .strong()
                                                .color(p.text_primary),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if active_type != StatsTypeFilter::All {
                                                    if compact_button(ui, "查看全部")
                                                        .on_hover_text("清除消息类型筛选，恢复查看全部类型")
                                                        .clicked()
                                                    {
                                                        *out_type = Some(StatsTypeFilter::All);
                                                    }
                                                } else {
                                                    ui.label(
                                                        RichText::new("点击看谁发最多")
                                                            .size(11.0)
                                                            .color(p.text_muted),
                                                    );
                                                }
                                            },
                                        );
                                    });
                                    ui.add_space(8.0);
                                    let tot = report.total_messages.max(1) as f32;
                                    for (idx, item) in
                                        report.type_counts.iter().take(8).enumerate()
                                    {
                                        let ratio = (item.count as f32) / tot;
                                        let pct = (ratio * 100.0).round() as usize;
                                        let is_selected = item
                                            .filter
                                            .is_some_and(|tf| active_type == tf);
                                        let sense = if item.filter.is_some() {
                                            Sense::click()
                                        } else {
                                            Sense::hover()
                                        };
                                        let (row_r, resp) = ui.allocate_exact_size(
                                            Vec2::new(bar_w, 34.0),
                                            sense,
                                        );
                                        if item.filter.is_some() && resp.hovered() {
                                            ui.ctx().set_cursor_icon(
                                                egui::CursorIcon::PointingHand,
                                            );
                                        }
                                        if is_selected {
                                            ui.painter().rect_filled(
                                                row_r,
                                                CornerRadius::same(RADIUS_SM),
                                                p.accent_soft,
                                            );
                                        } else if item.filter.is_some() && resp.hovered() {
                                            ui.painter().rect_filled(
                                                row_r,
                                                CornerRadius::same(RADIUS_SM),
                                                p.bg_subtle,
                                            );
                                        }

                                        let pad_x = 4.0;
                                        let tx = row_r.left() + pad_x;
                                        let rx = row_r.right() - pad_x;
                                        let label_col = if is_selected || (item.filter.is_some() && resp.hovered()) {
                                            p.accent
                                        } else {
                                            p.text_primary
                                        };
                                        let right_str = if item.top_sender_count > 0
                                            && !item.top_sender_name.is_empty()
                                        {
                                            let top_short: String = item
                                                .top_sender_name
                                                .chars()
                                                .take(8)
                                                .collect();
                                            let ellipsis = if item.top_sender_name.chars().count() > 8 {
                                                "…"
                                            } else {
                                                ""
                                            };
                                            format!(
                                                "最多 {top_short}{ellipsis}({}) · {} ({pct}%)",
                                                item.top_sender_count, item.count
                                            )
                                        } else {
                                            format!("{} ({pct}%)", item.count)
                                        };
                                        let r_galley = ui.painter().layout_no_wrap(
                                            right_str,
                                            FontId::proportional(11.0),
                                            if is_selected { p.accent } else { p.text_muted },
                                        );
                                        let name_clip = Rect::from_min_max(
                                            pos2(tx, row_r.top() + 2.0),
                                            pos2(
                                                (rx - r_galley.size().x - 6.0).max(tx + 44.0),
                                                row_r.top() + 22.0,
                                            ),
                                        );
                                        ui.painter().with_clip_rect(name_clip).text(
                                            pos2(tx, row_r.top() + 12.0),
                                            Align2::LEFT_CENTER,
                                            &item.label,
                                            FontId::proportional(12.0),
                                            label_col,
                                        );
                                        ui.painter().galley(
                                            pos2(
                                                rx - r_galley.size().x,
                                                row_r.top() + 12.0 - r_galley.size().y * 0.5,
                                            ),
                                            r_galley,
                                            if is_selected { p.accent } else { p.text_muted },
                                        );

                                        let bar_r = Rect::from_min_size(
                                            pos2(tx, row_r.bottom() - 8.0),
                                            Vec2::new((rx - tx).max(20.0), 4.0),
                                        );
                                        ui.painter().rect_filled(
                                            bar_r,
                                            CornerRadius::same(2),
                                            p.bg_subtle,
                                        );
                                        let fill_r = Rect::from_min_size(
                                            bar_r.min,
                                            Vec2::new((bar_r.width() * ratio).max(2.0), 4.0),
                                        );
                                        let col = if is_selected || idx == 0 {
                                            p.accent
                                        } else {
                                            p.text_muted
                                        };
                                        ui.painter().rect_filled(
                                            fill_r,
                                            CornerRadius::same(2),
                                            col,
                                        );

                                        if let Some(tf) = item.filter {
                                            let tip = if is_selected {
                                                format!("点击取消「{}」筛选", item.label)
                                            } else if item.top_sender_count > 0
                                                && !item.top_sender_name.is_empty()
                                            {
                                                format!(
                                                    "点击按「{}」查看发言人排行（最多：{} · {} 条）",
                                                    item.label,
                                                    item.top_sender_name,
                                                    item.top_sender_count
                                                )
                                            } else {
                                                format!("点击按「{}」查看发言人排行", item.label)
                                            };
                                            if resp.on_hover_text(tip).clicked() {
                                                *out_type = Some(tf);
                                            }
                                        }
                                        ui.add_space(2.0);
                                    }
                                });
                            };

                            let mut clicked_month: Option<String> = None;
                            let render_monthly = |app: &mut FolioApp,
                                                  ui: &mut egui::Ui,
                                                  w: f32,
                                                  out_month: &mut Option<String>| {
                                fixed_card(ui, w, |ui| {
                                    let inner_w = (w - 40.0).max(160.0);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("月度消息趋势")
                                                .size(14.5)
                                                .strong()
                                                .color(p.text_primary),
                                        );
                                        if let Some(ref fm) = app.stats_focus_month {
                                            ui.label(
                                                RichText::new(format!("· 已选 {fm}"))
                                                    .size(11.5)
                                                    .strong()
                                                    .color(p.accent),
                                            );
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let hint = if app.stats_focus_month.is_some() {
                                                    "再次点击已选柱条取消"
                                                } else {
                                                    "点击柱条筛选当月"
                                                };
                                                ui.label(
                                                    RichText::new(hint)
                                                        .size(11.0)
                                                        .color(p.text_muted),
                                                );
                                            },
                                        );
                                    });
                                    ui.add_space(8.0);
                                    let sel_m = app.stats_focus_month.clone();
                                    if let Some(ym) = paint_monthly_chart(
                                        ui,
                                        "stats_global_monthly",
                                        &report.monthly_counts,
                                        sel_m.as_deref(),
                                        inner_w,
                                        188.0,
                                        &mut app.stats_monthly_range,
                                        &mut app.stats_monthly_start,
                                        &mut app.stats_monthly_end,
                                    ) {
                                        *out_month = Some(ym);
                                    }
                                });
                            };

                            if page_w >= 820.0 {
                                let gap = 14.0_f32;
                                let left_w = ((page_w - gap) * 0.58).floor();
                                let right_w = page_w - gap - left_w;
                                let row_top = ui.cursor().min;

                                // Render right column first to measure its exact height on this frame,
                                // then size the left leaderboard card so both bottom edges align pixel-for-pixel.
                                let right_rect = Rect::from_min_size(
                                    pos2(row_top.x + left_w + gap, row_top.y),
                                    Vec2::new(right_w, 2000.0),
                                );
                                let active_type_now = self.stats_type;
                                let right_res = ui.allocate_new_ui(
                                    egui::UiBuilder::new().max_rect(right_rect),
                                    |ui| {
                                        ui.set_min_width(right_w);
                                        ui.set_max_width(right_w);
                                        render_types(
                                            ui,
                                            right_w,
                                            active_type_now,
                                            &mut clicked_type_filter,
                                        );
                                        ui.add_space(12.0);
                                        render_monthly(
                                            self,
                                            ui,
                                            right_w,
                                            &mut clicked_month,
                                        );
                                    },
                                );
                                let right_h = right_res.response.rect.height();

                                let left_rect = Rect::from_min_size(
                                    row_top,
                                    Vec2::new(left_w, right_h.max(200.0)),
                                );
                                let left_res = ui.allocate_new_ui(
                                    egui::UiBuilder::new().max_rect(left_rect),
                                    |ui| {
                                        render_leaderboard(
                                            self,
                                            ui,
                                            left_w,
                                            Some(right_h),
                                            &mut jump_to_chat_stats,
                                            &mut open_preview,
                                            &mut open_person_detail_req,
                                        );
                                    },
                                );
                                let total_h = right_h.max(left_res.response.rect.height());
                                ui.allocate_rect(
                                    Rect::from_min_size(row_top, Vec2::new(page_w, total_h)),
                                    Sense::hover(),
                                );
                            } else {
                                render_leaderboard(
                                    self,
                                    ui,
                                    page_w,
                                    None,
                                    &mut jump_to_chat_stats,
                                    &mut open_preview,
                                    &mut open_person_detail_req,
                                );
                                ui.add_space(12.0);
                                render_types(
                                    ui,
                                    page_w,
                                    self.stats_type,
                                    &mut clicked_type_filter,
                                );
                                ui.add_space(12.0);
                                render_monthly(
                                    self,
                                    ui,
                                    page_w,
                                    &mut clicked_month,
                                );
                            }
                            if let Some(tf) = clicked_type_filter {
                                self.push_stats_history();
                                if tf == StatsTypeFilter::All || self.stats_type == tf {
                                    self.stats_type = StatsTypeFilter::All;
                                } else {
                                    self.stats_type = tf;
                                    if is_global_report {
                                        self.stats_rank_tab = StatsRankTab::Speakers;
                                    }
                                }
                                need_requery = true;
                            }
                            if let Some(ym) = clicked_month {
                                if self.stats_focus_month.as_deref() == Some(ym.as_str()) {
                                    self.stats_focus_month = None;
                                } else {
                                    self.stats_focus_month = Some(ym);
                                }
                                self.stats_focus_date = None;
                                self.stats_focus_weekday_hour = None;
                                need_requery = true;
                            }
                            ui.add_space(16.0);

                            // 5. Time Distribution Section: Single-Year Calendar Heatmap (default latest year) + 7×24 Heatmap
                            fixed_card(ui, page_w, |ui| {
                                let inner_w = (page_w - 40.0).max(200.0);
                                let mut years: Vec<i32> = report
                                    .daily_counts
                                    .keys()
                                    .map(|d| d.year())
                                    .collect::<HashSet<_>>()
                                    .into_iter()
                                    .collect();
                                years.sort_by(|a, b| b.cmp(a));
                                if let Some(sel_y) = self.stats_calendar_year
                                    && !years.contains(&sel_y)
                                {
                                    self.stats_calendar_year = None;
                                }

                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new("年度日历热力图")
                                            .size(14.5)
                                            .strong()
                                            .color(p.text_primary),
                                    );
                                    ui.label(
                                        RichText::new("点击任意日期可下钻当日统计")
                                            .size(11.5)
                                            .color(p.text_muted),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            paint_heatmap_legend(ui);
                                        },
                                    );
                                });

                                if !years.is_empty() {
                                    let active_single_year =
                                        self.stats_calendar_year.unwrap_or(years[0]);
                                    ui.add_space(8.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                        ui.label(
                                            RichText::new("年份").size(11.5).color(p.text_muted),
                                        );
                                        for &y in years.iter().take(10) {
                                            let is_sel = !self.stats_calendar_show_all
                                                && active_single_year == y;
                                            if filter_pill(ui, &format!("{y}年"), is_sel) {
                                                self.stats_calendar_show_all = false;
                                                self.stats_calendar_year = Some(y);
                                            }
                                        }
                                        if years.len() > 1
                                            && filter_pill(
                                                ui,
                                                "展开近3年",
                                                self.stats_calendar_show_all,
                                            )
                                        {
                                            self.stats_calendar_show_all =
                                                !self.stats_calendar_show_all;
                                        }
                                    });
                                    ui.add_space(10.0);

                                    let shown_years: Vec<i32> = if self.stats_calendar_show_all {
                                        years.iter().copied().take(3).collect()
                                    } else {
                                        vec![active_single_year]
                                    };
                                    for (yi, year) in shown_years.iter().copied().enumerate() {
                                        let mut y_total = 0usize;
                                        let mut y_days = 0usize;
                                        let mut y_peak: Option<(NaiveDate, usize)> = None;
                                        for (&d, &cnt) in &report.daily_counts {
                                            if d.year() == year && cnt > 0 {
                                                y_total += cnt;
                                                y_days += 1;
                                                if y_peak.is_none_or(|(_, pc)| cnt > pc) {
                                                    y_peak = Some((d, cnt));
                                                }
                                            }
                                        }
                                        Frame::new()
                                            .fill(p.bg_app)
                                            .corner_radius(CornerRadius::same(RADIUS_MD))
                                            .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                            .inner_margin(Margin::symmetric(14, 12))
                                            .show(ui, |ui| {
                                                let sub_w = (inner_w - 28.0).max(160.0);
                                                ui.set_min_width(sub_w);
                                                ui.set_max_width(sub_w);
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.label(
                                                        RichText::new(format!("{year} 年"))
                                                            .size(13.5)
                                                            .strong()
                                                            .color(p.text_primary),
                                                    );
                                                    let peak_txt = y_peak
                                                        .map(|(d, c)| {
                                                            format!(
                                                                " · 峰值 {} ({} 条)",
                                                                d.format("%m-%d"),
                                                                c
                                                            )
                                                        })
                                                        .unwrap_or_default();
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{y_total} 条 · 活跃 {y_days} 天{peak_txt}"
                                                        ))
                                                        .size(11.5)
                                                        .color(p.text_muted),
                                                    );
                                                });
                                                ui.add_space(6.0);
                                                if let Some(clicked_day) =
                                                    paint_year_calendar_heatmap(
                                                        ui,
                                                        year,
                                                        &report.daily_counts,
                                                        sub_w,
                                                        self.stats_focus_date,
                                                    )
                                                {
                                                    self.push_stats_history();
                                                    self.stats_focus_weekday_hour = None;
                                                    if self.stats_focus_date == Some(clicked_day) {
                                                        self.stats_focus_date = None;
                                                    } else {
                                                        self.stats_focus_date = Some(clicked_day);
                                                    }
                                                    need_requery = true;
                                                }
                                            });
                                        if yi + 1 < shown_years.len() {
                                            ui.add_space(10.0);
                                        }
                                    }
                                } else {
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new("当前筛选条件下暂无每日记录")
                                            .size(12.5)
                                            .color(p.text_muted),
                                    );
                                }
                            });
                            ui.add_space(14.0);

                            // 6. 7×24 Weekday × Hour Heatmap Matrix
                            fixed_card(ui, page_w, |ui| {
                                let inner_w = (page_w - 40.0).max(200.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new("星期 × 24 小时时段热力图")
                                            .size(14.5)
                                            .strong()
                                            .color(p.text_primary),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "最活跃：{} {:02}:00–{:02}:59 · 点击格子可下钻时段",
                                            wd_names[report.peak_weekday.0.min(6)],
                                            report.peak_hour.0,
                                            report.peak_hour.0
                                        ))
                                        .size(11.5)
                                        .color(p.accent),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            paint_heatmap_legend(ui);
                                        },
                                    );
                                });
                                ui.add_space(10.0);
                                if let Some(clicked_slot) = paint_weekday_hour_heatmap(
                                    ui,
                                    &report.weekday_hour,
                                    inner_w,
                                    self.stats_focus_weekday_hour,
                                ) {
                                    self.push_stats_history();
                                    self.stats_focus_date = None;
                                    if self.stats_focus_weekday_hour == Some(clicked_slot) {
                                        self.stats_focus_weekday_hour = None;
                                    } else {
                                        self.stats_focus_weekday_hour = Some(clicked_slot);
                                    }
                                    need_requery = true;
                                }
                            });
                            ui.add_space(24.0);
                        });
                    });
            });

        if let Some((target, initial_type)) = open_preview {
            self.open_stats_preview(target, initial_type);
        } else if want_pop_history {
            self.pop_stats_history();
        } else if let Some(idx) = want_restore_history_idx {
            if idx < self.stats_history.len() {
                let snap = self.stats_history[idx].clone();
                self.stats_history.truncate(idx);
                self.restore_stats_snapshot(snap);
            }
        } else if back_to_chat {
            if let StatsScope::Conversation { wxid, name } = self.stats_scope.clone()
                && self.selected_wxid.as_deref() != Some(wxid.as_str())
            {
                self.load_messages_for(wxid, name);
            }
            self.tab = NavTab::Chat;
        } else if reset_filters {
            self.stats_history.clear();
            self.stats_date_preset = StatsDatePreset::All;
            self.stats_start_date.clear();
            self.stats_end_date.clear();
            self.stats_type = StatsTypeFilter::All;
            self.stats_direction = StatsDirectionFilter::All;
            self.stats_member = None;
            self.stats_member_picker_open = false;
            self.stats_member_picker_query.clear();
            self.stats_include_services = false;
            self.stats_speaker_query.clear();
            self.stats_calendar_year = None;
            self.stats_calendar_show_all = false;
            self.stats_focus_month = None;
            self.stats_focus_date = None;
            self.stats_focus_weekday_hour = None;
            self.trigger_stats_query();
        } else if let Some((wxid, name)) = jump_to_chat_stats {
            self.open_conversation_stats(wxid, name);
        } else if let Some((wxid, name, is_me, scope_chat)) = open_person_detail_req {
            self.open_person_detail(wxid, name, is_me, scope_chat);
        } else if need_requery {
            self.trigger_stats_query();
        }
    }

    /// Standalone Conversation Statistics Modal opened directly from the chat header
    /// without leaving the Chat tab or overwriting the Global Statistics tab state.
    pub(crate) fn ui_chat_stats_modal(&mut self, ctx: &egui::Context) {
        if self.chat_stats_modal_wxid.is_empty() {
            self.chat_stats_modal_open = false;
            return;
        }

        let p = theme::palette();
        let opened_this_frame = self.chat_stats_modal_opened_this_frame;
        self.chat_stats_modal_opened_this_frame = false;

        let mut close_now = false;
        let mut requery_now = false;
        let mut open_full_stats_tab = false;
        let mut open_speaker_preview: Option<(String, String, bool)> = None;
        let mut open_speaker_detail: Option<(String, String, bool)> = None;

        if !self.stats_preview_open
            && !self.person_detail_open
            && self.lightbox_path.is_none()
            && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            close_now = true;
        }

        let screen = ctx.screen_rect();
        let backdrop_alpha = if theme::is_dark() { 110 } else { 52 };
        egui::Area::new(egui::Id::new("folio_chat_stats_backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (_, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(backdrop_alpha));
                if !opened_this_frame
                    && !self.stats_preview_open
                    && !self.person_detail_open
                    && self.lightbox_path.is_none()
                    && !ctx.memory(|m| m.any_popup_open())
                    && bg_resp.clicked()
                {
                    close_now = true;
                }
            });

        let modal_w = (screen.width() - 96.0).clamp(580.0, 980.0);
        let modal_h = (screen.height() - 80.0).clamp(460.0, 760.0);
        let modal_pos = pos2(
            screen.center().x - modal_w * 0.5,
            screen.center().y - modal_h * 0.5,
        );

        let chat_wxid = self.chat_stats_modal_wxid.clone();
        let chat_name = self.chat_stats_modal_name.clone();
        let is_group = chat_wxid.ends_with("@chatroom");
        let my_wxid = self.config.my_wxid.clone();
        let wd_names = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

        let modal_resp = egui::Area::new(egui::Id::new("folio_chat_stats_modal"))
            .order(egui::Order::Middle)
            .fixed_pos(modal_pos)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.bg_modal)
                    .corner_radius(CornerRadius::same(RADIUS_LG))
                    .stroke(Stroke::new(1.0_f32, p.border_strong))
                    .shadow(egui::Shadow {
                        offset: [0, 12],
                        blur: 32,
                        spread: 0,
                        color: Color32::from_black_alpha(120),
                    })
                    .inner_margin(Margin::same(18))
                    .show(ui, |ui| {
                        ui.set_min_size(Vec2::new(modal_w - 36.0, modal_h - 36.0));
                        ui.set_max_size(Vec2::new(modal_w - 36.0, modal_h - 36.0));
                        let inner_w = modal_w - 36.0;

                        // Header row
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let av = self.image_cache.get_avatar(&chat_wxid, self.db.as_ref());
                            let (av_r, _) =
                                ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                            if let Some(tex) = av {
                                ui.painter().image(
                                    tex.id(),
                                    av_r,
                                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            } else {
                                ui.painter().circle_filled(av_r.center(), 17.0, p.accent_soft);
                                let ch: String = chat_name
                                    .chars()
                                    .next()
                                    .map(|c| c.to_string())
                                    .unwrap_or_else(|| "聊".into());
                                ui.painter().text(
                                    av_r.center(),
                                    Align2::CENTER_CENTER,
                                    ch,
                                    FontId::proportional(14.0),
                                    p.accent,
                                );
                            }
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                let title = format!("{chat_name} · 会话统计");
                                ui.label(
                                    RichText::new(title)
                                        .size(16.0)
                                        .strong()
                                        .color(p.text_primary),
                                );
                                let sub = if self.chat_stats_modal_loading {
                                    "正在统计消息…".to_string()
                                } else if let Some(ref r) = self.chat_stats_modal_report {
                                    if !r.first_time.is_empty() && !r.last_time.is_empty() {
                                        format!(
                                            "{} 条消息 · {} ~ {}",
                                            r.total_messages,
                                            &r.first_time[..r.first_time.len().min(10)],
                                            &r.last_time[..r.last_time.len().min(10)]
                                        )
                                    } else {
                                        format!("{} 条消息", r.total_messages)
                                    }
                                } else {
                                    if is_group {
                                        "群聊消息统计".to_string()
                                    } else {
                                        "单聊消息统计".to_string()
                                    }
                                };
                                ui.label(RichText::new(sub).size(11.5).color(p.text_muted));
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if compact_button(ui, "关闭").clicked() {
                                        close_now = true;
                                    }
                                    if compact_button(ui, "在统计页打开")
                                        .on_hover_text("跳转到完整统计页面查看日历热力图与时段热力图")
                                        .clicked()
                                    {
                                        open_full_stats_tab = true;
                                    }
                                },
                            );
                        });

                        ui.add_space(10.0);

                        // Compact filter bar
                        Frame::new()
                            .fill(p.bg_surface)
                            .corner_radius(CornerRadius::same(RADIUS_MD))
                            .stroke(Stroke::new(1.0_f32, p.border_hairline))
                            .inner_margin(Margin::symmetric(12, 9))
                            .show(ui, |ui| {
                                ui.set_min_width((inner_w - 24.0).max(200.0));
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                    ui.label(RichText::new("日期").size(11.5).color(p.text_muted));
                                    for (preset, lbl) in StatsDatePreset::ALL {
                                        if filter_pill(
                                            ui,
                                            lbl,
                                            self.chat_stats_modal_date_preset == preset,
                                        ) {
                                            self.chat_stats_modal_date_preset = preset;
                                            if preset != StatsDatePreset::Custom {
                                                requery_now = true;
                                            }
                                        }
                                    }
                                });
                                if self.chat_stats_modal_date_preset == StatsDatePreset::Custom {
                                    let today = Local::now().date_naive();
                                    let default_start = today - chrono::Duration::days(30);
                                    ui.add_space(5.0);
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                                        ui.spacing_mut().interact_size.y = 28.0;
                                        ui.label(
                                            RichText::new("从").size(11.5).color(p.text_muted),
                                        );
                                        if numeric_date_picker(
                                            ui,
                                            "chat_stats_modal_start_ymd",
                                            &mut self.chat_stats_modal_start_date,
                                            default_start,
                                        ) {
                                            requery_now = true;
                                        }
                                        ui.label(
                                            RichText::new("至").size(11.5).color(p.text_muted),
                                        );
                                        if numeric_date_picker(
                                            ui,
                                            "chat_stats_modal_end_ymd",
                                            &mut self.chat_stats_modal_end_date,
                                            today,
                                        ) {
                                            requery_now = true;
                                        }
                                        if compact_button(ui, "应用").clicked() {
                                            requery_now = true;
                                        }
                                    });
                                }

                                ui.add_space(5.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                    ui.label(RichText::new("类型").size(11.5).color(p.text_muted));
                                    for (tf, lbl) in StatsTypeFilter::ALL {
                                        if filter_pill(ui, lbl, self.chat_stats_modal_type == tf) {
                                            self.chat_stats_modal_type = tf;
                                            requery_now = true;
                                        }
                                    }
                                });

                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                    ui.label(RichText::new("方向").size(11.5).color(p.text_muted));
                                    for (dir, lbl) in StatsDirectionFilter::ALL {
                                        if filter_pill(
                                            ui,
                                            lbl,
                                            self.chat_stats_modal_direction == dir,
                                        ) {
                                            self.chat_stats_modal_direction = dir;
                                            requery_now = true;
                                        }
                                    }
                                });
                            });

                        ui.add_space(10.0);

                        // Scrollable report body
                        egui::ScrollArea::vertical()
                            .id_salt("folio_chat_stats_modal_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if self.chat_stats_modal_loading
                                    && self.chat_stats_modal_report.is_none()
                                {
                                    ui.add_space(48.0);
                                    ui.vertical_centered(|ui| {
                                        ui.spinner();
                                        ui.add_space(8.0);
                                        ui.label(
                                            RichText::new("正在汇总本会话统计…")
                                                .size(13.0)
                                                .color(p.text_muted),
                                        );
                                    });
                                    return;
                                }

                                let Some(report) = self.chat_stats_modal_report.clone() else {
                                    ui.add_space(40.0);
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new("暂无统计数据")
                                                .size(13.0)
                                                .color(p.text_muted),
                                        );
                                    });
                                    return;
                                };

                                let body_w = ui.available_width().max(320.0);
                                let total = report.total_messages;
                                let sent_pct = if total > 0 {
                                    (report.sent_messages as f64 * 100.0 / total as f64).round()
                                        as usize
                                } else {
                                    0
                                };
                                let avg_day = if report.active_days > 0 {
                                    total as f64 / report.active_days as f64
                                } else {
                                    0.0
                                };
                                let kpi2_val = format!(
                                    "{} / {}",
                                    report.sent_messages, report.received_messages
                                );
                                let kpi2_sub = format!("我发出占 {sent_pct}%");
                                let kpi3_sub = report
                                    .peak_day
                                    .as_ref()
                                    .map(|(d, c)| format!("峰值 {d} ({c} 条)"))
                                    .unwrap_or_else(|| "暂无峰值".to_string());
                                let kpi4_sub = format!(
                                    "最活跃 {} {:02}:00",
                                    wd_names[report.peak_weekday.0.min(6)],
                                    report.peak_hour.0
                                );

                                // 4 KPI cards
                                let gap = 10.0_f32;
                                let card_w = ((body_w - gap * 3.0) / 4.0).floor().max(110.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;
                                    kpi_card_sub(
                                        ui,
                                        card_w,
                                        "发言总条数",
                                        &total.to_string(),
                                        &format!("活跃日均 {avg_day:.1} 条"),
                                        true,
                                    );
                                    kpi_card_sub(
                                        ui,
                                        card_w,
                                        "我发出 / 他人发出",
                                        &kpi2_val,
                                        &kpi2_sub,
                                        false,
                                    );
                                    kpi_card_sub(
                                        ui,
                                        card_w,
                                        "活跃天数",
                                        &report.active_days.to_string(),
                                        &kpi3_sub,
                                        false,
                                    );
                                    kpi_card_sub(
                                        ui,
                                        card_w,
                                        "文本总字数",
                                        &format_compact_num(report.total_chars),
                                        &kpi4_sub,
                                        false,
                                    );
                                });

                                ui.add_space(12.0);

                                // 2-column core breakdown: Left = Speakers leaderboard, Right = Type + Monthly trend
                                let col_gap = 12.0_f32;
                                let left_w = ((body_w - col_gap) * 0.52).floor().max(240.0);
                                let right_w = (body_w - col_gap - left_w).max(220.0);
                                let row_top = ui.cursor().min;

                                // Render right column first to measure its exact height, then match
                                // left leaderboard card height so both bottoms align pixel-for-pixel.
                                let right_rect = Rect::from_min_size(
                                    pos2(row_top.x + left_w + col_gap, row_top.y),
                                    Vec2::new(right_w, 2000.0),
                                );
                                let right_res = ui.allocate_new_ui(
                                    egui::UiBuilder::new().max_rect(right_rect),
                                    |ui| {
                                        ui.set_min_width(right_w);
                                        ui.set_max_width(right_w);

                                        Frame::new()
                                            .fill(p.bg_surface)
                                            .corner_radius(CornerRadius::same(RADIUS_MD))
                                            .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                            .inner_margin(Margin::same(14))
                                            .show(ui, |ui| {
                                                ui.set_min_width(right_w - 28.0);
                                                ui.set_max_width(right_w - 28.0);
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new("消息类型构成")
                                                            .size(13.5)
                                                            .strong()
                                                            .color(p.text_primary),
                                                    );
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            if self.chat_stats_modal_type
                                                                != StatsTypeFilter::All
                                                            {
                                                                if compact_button(ui, "查看全部")
                                                                    .on_hover_text(
                                                                        "清除消息类型筛选，恢复查看全部类型",
                                                                    )
                                                                    .clicked()
                                                                {
                                                                    self.chat_stats_modal_type =
                                                                        StatsTypeFilter::All;
                                                                    requery_now = true;
                                                                }
                                                            } else {
                                                                ui.label(
                                                                    RichText::new("点击看谁发最多")
                                                                        .size(11.0)
                                                                        .color(p.text_muted),
                                                                );
                                                            }
                                                        },
                                                    );
                                                });
                                                ui.add_space(6.0);
                                                let max_t = report
                                                    .type_counts
                                                    .first()
                                                    .map(|t| t.count)
                                                    .unwrap_or(1)
                                                    .max(1);
                                                let bar_full = (right_w - 28.0).max(80.0);
                                                for (i, item) in
                                                    report.type_counts.iter().take(8).enumerate()
                                                {
                                                    let pct = if total > 0 {
                                                        (item.count as f64 * 100.0 / total as f64)
                                                            .round()
                                                            as usize
                                                    } else {
                                                        0
                                                    };
                                                    let is_selected = item.filter.is_some_and(
                                                        |tf| self.chat_stats_modal_type == tf,
                                                    );
                                                    let sense = if item.filter.is_some() {
                                                        Sense::click()
                                                    } else {
                                                        Sense::hover()
                                                    };
                                                    let (row_r, resp) = ui.allocate_exact_size(
                                                        Vec2::new(bar_full, 33.0),
                                                        sense,
                                                    );
                                                    if item.filter.is_some() && resp.hovered() {
                                                        ui.ctx().set_cursor_icon(
                                                            egui::CursorIcon::PointingHand,
                                                        );
                                                    }
                                                    if is_selected {
                                                        ui.painter().rect_filled(
                                                            row_r,
                                                            CornerRadius::same(RADIUS_SM),
                                                            p.accent_soft,
                                                        );
                                                    } else if item.filter.is_some()
                                                        && resp.hovered()
                                                    {
                                                        ui.painter().rect_filled(
                                                            row_r,
                                                            CornerRadius::same(RADIUS_SM),
                                                            p.bg_subtle,
                                                        );
                                                    }

                                                    let tx = row_r.left() + 4.0;
                                                    let rx = row_r.right() - 4.0;
                                                    let lbl_col = if is_selected
                                                        || (item.filter.is_some()
                                                            && resp.hovered())
                                                    {
                                                        p.accent
                                                    } else {
                                                        p.text_primary
                                                    };
                                                    let right_str = if item.top_sender_count > 0
                                                        && !item.top_sender_name.is_empty()
                                                    {
                                                        let top_short: String = item
                                                            .top_sender_name
                                                            .chars()
                                                            .take(7)
                                                            .collect();
                                                        let ellipsis = if item
                                                            .top_sender_name
                                                            .chars()
                                                            .count()
                                                            > 7
                                                        {
                                                            "…"
                                                        } else {
                                                            ""
                                                        };
                                                        format!(
                                                            "最多 {top_short}{ellipsis}({}) · {} ({pct}%)",
                                                            item.top_sender_count, item.count
                                                        )
                                                    } else {
                                                        format!("{} ({pct}%)", item.count)
                                                    };
                                                    let r_col = if is_selected {
                                                        p.accent
                                                    } else {
                                                        p.text_muted
                                                    };
                                                    let r_galley = ui.painter().layout_no_wrap(
                                                        right_str,
                                                        FontId::proportional(10.8),
                                                        r_col,
                                                    );
                                                    let name_clip = Rect::from_min_max(
                                                        pos2(tx, row_r.top() + 2.0),
                                                        pos2(
                                                            (rx - r_galley.size().x - 6.0)
                                                                .max(tx + 40.0),
                                                            row_r.top() + 21.0,
                                                        ),
                                                    );
                                                    ui.painter().with_clip_rect(name_clip).text(
                                                        pos2(tx, row_r.top() + 11.5),
                                                        Align2::LEFT_CENTER,
                                                        &item.label,
                                                        FontId::proportional(11.8),
                                                        lbl_col,
                                                    );
                                                    ui.painter().galley(
                                                        pos2(
                                                            rx - r_galley.size().x,
                                                            row_r.top() + 11.5
                                                                - r_galley.size().y * 0.5,
                                                        ),
                                                        r_galley,
                                                        r_col,
                                                    );
                                                    let br = Rect::from_min_size(
                                                        pos2(tx, row_r.bottom() - 8.0),
                                                        Vec2::new((rx - tx).max(20.0), 4.0),
                                                    );
                                                    ui.painter().rect_filled(
                                                        br,
                                                        CornerRadius::same(2),
                                                        p.bg_app,
                                                    );
                                                    let fw = (br.width()
                                                        * (item.count as f32 / max_t as f32))
                                                        .max(3.0);
                                                    ui.painter().rect_filled(
                                                        Rect::from_min_size(
                                                            br.min,
                                                            Vec2::new(fw, 4.0),
                                                        ),
                                                        CornerRadius::same(2),
                                                        if is_selected || i == 0 {
                                                            p.accent
                                                        } else {
                                                            p.border_strong
                                                        },
                                                    );
                                                    if let Some(tf) = item.filter {
                                                        let tip = if is_selected {
                                                            format!(
                                                                "点击取消「{}」筛选",
                                                                item.label
                                                            )
                                                        } else if item.top_sender_count > 0
                                                            && !item.top_sender_name.is_empty()
                                                        {
                                                            format!(
                                                                "点击按「{}」查看发言人排行（最多：{} · {} 条）",
                                                                item.label,
                                                                item.top_sender_name,
                                                                item.top_sender_count
                                                            )
                                                        } else {
                                                            format!(
                                                                "点击按「{}」查看发言人排行",
                                                                item.label
                                                            )
                                                        };
                                                        if resp.on_hover_text(tip).clicked() {
                                                            self.chat_stats_modal_type =
                                                                if is_selected {
                                                                    StatsTypeFilter::All
                                                                } else {
                                                                    tf
                                                                };
                                                            requery_now = true;
                                                        }
                                                    }
                                                    ui.add_space(2.0);
                                                }
                                            });

                                        ui.add_space(10.0);

                                        Frame::new()
                                            .fill(p.bg_surface)
                                            .corner_radius(CornerRadius::same(RADIUS_MD))
                                            .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                            .inner_margin(Margin::same(14))
                                            .show(ui, |ui| {
                                                ui.set_min_width(right_w - 28.0);
                                                ui.set_max_width(right_w - 28.0);
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new("月度消息趋势")
                                                            .size(13.5)
                                                            .strong()
                                                            .color(p.text_primary),
                                                    );
                                                    if let Some(ref fm) =
                                                        self.chat_stats_modal_focus_month
                                                    {
                                                        ui.label(
                                                            RichText::new(format!("· 已选 {fm}"))
                                                                .size(11.0)
                                                                .strong()
                                                                .color(p.accent),
                                                        );
                                                    }
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            let hint = if self
                                                                .chat_stats_modal_focus_month
                                                                .is_some()
                                                            {
                                                                "再次点击已选柱条取消"
                                                            } else {
                                                                "点击柱条筛选当月"
                                                            };
                                                            ui.label(
                                                                RichText::new(hint)
                                                                    .size(11.0)
                                                                    .color(p.text_muted),
                                                            );
                                                        },
                                                    );
                                                });
                                                ui.add_space(8.0);
                                                let sel_modal_m =
                                                    self.chat_stats_modal_focus_month.clone();
                                                if let Some(ym) = paint_monthly_chart(
                                                    ui,
                                                    "chat_stats_modal_monthly",
                                                    &report.monthly_counts,
                                                    sel_modal_m.as_deref(),
                                                    (right_w - 28.0).max(160.0),
                                                    156.0,
                                                    &mut self.chat_stats_monthly_range,
                                                    &mut self.chat_stats_monthly_start,
                                                    &mut self.chat_stats_monthly_end,
                                                ) {
                                                    if self
                                                        .chat_stats_modal_focus_month
                                                        .as_deref()
                                                        == Some(ym.as_str())
                                                    {
                                                        self.chat_stats_modal_focus_month = None;
                                                    } else {
                                                        self.chat_stats_modal_focus_month =
                                                            Some(ym);
                                                    }
                                                    requery_now = true;
                                                }
                                            });
                                    },
                                );
                                let right_h = right_res.response.rect.height();

                                // Left: Speakers leaderboard aligned to exact right column bottom
                                let left_rect = Rect::from_min_size(
                                    row_top,
                                    Vec2::new(left_w, right_h.max(200.0)),
                                );
                                let left_res = ui.allocate_new_ui(
                                    egui::UiBuilder::new().max_rect(left_rect),
                                    |ui| {
                                        let card_top = ui.cursor().top();
                                        Frame::new()
                                            .fill(p.bg_surface)
                                            .corner_radius(CornerRadius::same(RADIUS_MD))
                                            .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                            .inner_margin(Margin::same(14))
                                            .show(ui, |ui| {
                                                ui.vertical(|ui| {
                                                    ui.set_min_width(left_w - 28.0);
                                                    ui.set_max_width(left_w - 28.0);
                                                    ui.set_min_height((right_h - 28.0).max(0.0));
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "发言人排行 ({})",
                                                                report.speakers.len()
                                                            ))
                                                            .size(13.5)
                                                            .strong()
                                                            .color(p.text_primary),
                                                        );
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.label(
                                                                    RichText::new("点击预览发言")
                                                                        .size(11.0)
                                                                        .color(p.text_muted),
                                                                );
                                                            },
                                                        );
                                                    });
                                                    ui.add_space(8.0);

                                                    if report.speakers.is_empty() {
                                                        ui.label(
                                                            RichText::new("当前筛选条件下暂无发言人")
                                                                .size(12.0)
                                                                .color(p.text_muted),
                                                        );
                                                    } else {
                                                        let max_sp = report
                                                            .speakers
                                                            .first()
                                                            .map(|s| s.total)
                                                            .unwrap_or(1)
                                                            .max(1);
                                                        let spk_scroll_h = (card_top + right_h
                                                            - 14.0
                                                            - ui.cursor().top())
                                                        .max(180.0);
                                                        egui::ScrollArea::vertical()
                                                            .id_salt("chat_stats_modal_speakers")
                                                            .min_scrolled_height(spk_scroll_h)
                                                            .max_height(spk_scroll_h)
                                                            .auto_shrink([false, false])
                                                            .show(ui, |ui| {
                                                                let list_w =
                                                                    (left_w - 36.0).max(160.0);
                                                                for (idx, sp) in report
                                                                    .speakers
                                                                    .iter()
                                                                    .take(60)
                                                                    .enumerate()
                                                                {
                                                                    let frac = sp.total as f32
                                                                        / max_sp as f32;
                                                                    let row_w =
                                                                        (list_w - 50.0).max(120.0);
                                                                    ui.horizontal(|ui| {
                                                                        ui.spacing_mut()
                                                                            .item_spacing
                                                                            .x = 6.0;
                                                                        let (row_r, row_resp) = ui
                                                                            .allocate_exact_size(
                                                                                Vec2::new(
                                                                                    row_w, 42.0,
                                                                                ),
                                                                                Sense::click(),
                                                                            );
                                                                        if row_resp.hovered() {
                                                                            ui.ctx().set_cursor_icon(
                                                                                egui::CursorIcon::PointingHand,
                                                                            );
                                                                            ui.painter().rect_filled(
                                                                                row_r,
                                                                                CornerRadius::same(
                                                                                    RADIUS_SM,
                                                                                ),
                                                                                p.bg_subtle,
                                                                            );
                                                                        }
                                                                        let rank_col = if idx < 3 {
                                                                            p.accent
                                                                        } else {
                                                                            p.text_muted
                                                                        };
                                                                        ui.painter().text(
                                                                            pos2(
                                                                                row_r.left() + 14.0,
                                                                                row_r.center().y,
                                                                            ),
                                                                            Align2::CENTER_CENTER,
                                                                            format!("{}", idx + 1),
                                                                            FontId::monospace(11.5),
                                                                            rank_col,
                                                                        );
                                                                        let av_key = if sp.is_me
                                                                            && !my_wxid.is_empty()
                                                                        {
                                                                            my_wxid.as_str()
                                                                        } else {
                                                                            sp.wxid.as_str()
                                                                        };
                                                                        let av_tex = self
                                                                            .image_cache
                                                                            .get_avatar(
                                                                                av_key,
                                                                                self.db.as_ref(),
                                                                            );
                                                                        let av_rect =
                                                                            Rect::from_center_size(
                                                                                pos2(
                                                                                    row_r.left()
                                                                                        + 40.0,
                                                                                    row_r.center().y,
                                                                                ),
                                                                                Vec2::splat(24.0),
                                                                            );
                                                                        if let Some(tex) = av_tex {
                                                                            ui.painter().image(
                                                                                tex.id(),
                                                                                av_rect,
                                                                                Rect::from_min_max(
                                                                                    pos2(0.0, 0.0),
                                                                                    pos2(1.0, 1.0),
                                                                                ),
                                                                                Color32::WHITE,
                                                                            );
                                                                        } else {
                                                                            ui.painter()
                                                                                .circle_filled(
                                                                                    av_rect
                                                                                        .center(),
                                                                                    12.0,
                                                                                    p.accent_soft,
                                                                                );
                                                                            let ch: String = sp
                                                                                .name
                                                                                .chars()
                                                                                .next()
                                                                                .map(|c| {
                                                                                    c.to_string()
                                                                                })
                                                                                .unwrap_or_else(
                                                                                    || "友".into(),
                                                                                );
                                                                            ui.painter().text(
                                                                                av_rect.center(),
                                                                                Align2::CENTER_CENTER,
                                                                                ch,
                                                                                FontId::proportional(
                                                                                    11.0,
                                                                                ),
                                                                                p.accent,
                                                                            );
                                                                        }
                                                                        let text_left =
                                                                            row_r.left() + 60.0;
                                                                        let right_edge =
                                                                            row_r.right() - 8.0;
                                                                        let pct = if total > 0 {
                                                                            (sp.total as f64 * 100.0
                                                                                / total as f64)
                                                                                .round()
                                                                                as usize
                                                                        } else {
                                                                            0
                                                                        };
                                                                        let stat_str = format!(
                                                                            "{} 条 ({pct}%)",
                                                                            sp.total
                                                                        );
                                                                        ui.painter().text(
                                                                            pos2(
                                                                                right_edge,
                                                                                row_r.top() + 13.0,
                                                                            ),
                                                                            Align2::RIGHT_CENTER,
                                                                            &stat_str,
                                                                            FontId::monospace(11.0),
                                                                            p.accent,
                                                                        );
                                                                        let name_clip =
                                                                            Rect::from_min_max(
                                                                                pos2(
                                                                                    text_left,
                                                                                    row_r.top(),
                                                                                ),
                                                                                pos2(
                                                                                    (right_edge
                                                                                        - 86.0)
                                                                                        .max(
                                                                                            text_left
                                                                                                + 36.0,
                                                                                        ),
                                                                                    row_r.top()
                                                                                        + 26.0,
                                                                                ),
                                                                            );
                                                                        ui.painter()
                                                                            .with_clip_rect(
                                                                                name_clip,
                                                                            )
                                                                            .text(
                                                                                pos2(
                                                                                    text_left,
                                                                                    row_r.top()
                                                                                        + 13.0,
                                                                                ),
                                                                                Align2::LEFT_CENTER,
                                                                                &sp.name,
                                                                                FontId::proportional(
                                                                                    12.5,
                                                                                ),
                                                                                p.text_primary,
                                                                            );
                                                                        let bar_w =
                                                                            (right_edge - text_left)
                                                                                .max(40.0);
                                                                        let bar_bg =
                                                                            Rect::from_min_size(
                                                                                pos2(
                                                                                    text_left,
                                                                                    row_r.bottom()
                                                                                        - 9.0,
                                                                                ),
                                                                                Vec2::new(
                                                                                    bar_w, 4.0,
                                                                                ),
                                                                            );
                                                                        ui.painter().rect_filled(
                                                                            bar_bg,
                                                                            CornerRadius::same(2),
                                                                            p.bg_app,
                                                                        );
                                                                        let bar_fg =
                                                                            Rect::from_min_size(
                                                                                bar_bg.min,
                                                                                Vec2::new(
                                                                                    (bar_w * frac)
                                                                                        .max(3.0),
                                                                                    4.0,
                                                                                ),
                                                                            );
                                                                        ui.painter().rect_filled(
                                                                            bar_fg,
                                                                            CornerRadius::same(2),
                                                                            if idx == 0 {
                                                                                p.accent
                                                                            } else {
                                                                                p.border_strong
                                                                            },
                                                                        );
                                                                        if row_resp.clicked() {
                                                                            open_speaker_preview =
                                                                                Some((
                                                                                    sp.wxid.clone(),
                                                                                    sp.name.clone(),
                                                                                    sp.is_me,
                                                                                ));
                                                                        }
                                                                        if compact_button(
                                                                            ui, "详情",
                                                                        )
                                                                        .on_hover_text(format!(
                                                                            "查看「{}」个人详细信息卡片",
                                                                            sp.name
                                                                        ))
                                                                        .clicked()
                                                                        {
                                                                            open_speaker_detail =
                                                                                Some((
                                                                                    sp.wxid.clone(),
                                                                                    sp.name.clone(),
                                                                                    sp.is_me,
                                                                                ));
                                                                        }
                                                                    });
                                                                    ui.add_space(3.0);
                                                                }
                                                            });
                                                    }
                                                });
                                            });
                                    },
                                );
                                let total_h = right_h.max(left_res.response.rect.height());
                                ui.allocate_rect(
                                    Rect::from_min_size(row_top, Vec2::new(body_w, total_h)),
                                    Sense::hover(),
                                );
                            });
                    });
            });
        if !self.stats_preview_open && !self.person_detail_open && self.lightbox_path.is_none() {
            ctx.move_to_top(modal_resp.response.layer_id);
        }

        if close_now {
            self.chat_stats_modal_open = false;
        } else if open_full_stats_tab {
            self.chat_stats_modal_open = false;
            self.open_conversation_stats(chat_wxid, chat_name);
        } else if let Some((sp_wxid, sp_name, sp_is_me)) = open_speaker_detail {
            self.open_person_detail(sp_wxid, sp_name, sp_is_me, Some((chat_wxid, chat_name)));
        } else if let Some((sp_wxid, sp_name, sp_is_me)) = open_speaker_preview {
            self.open_stats_preview(
                StatsPreviewTarget::Speaker {
                    wxid: sp_wxid,
                    name: sp_name,
                    is_me: sp_is_me,
                    scope_chat: Some((chat_wxid, chat_name)),
                },
                self.chat_stats_modal_type,
            );
        } else if requery_now {
            self.trigger_chat_stats_modal_query();
        }
    }

    /// Standalone Filter & Previewer Modal opened from any Statistics leaderboard row.
    /// Keeps the user inside the Statistics workflow while allowing keyword/date/type/chat filtering
    /// and rich message preview (with optional one-click jump to original conversation context).
    pub(crate) fn ui_stats_preview_modal(&mut self, ctx: &egui::Context) {
        let Some(target) = self.stats_preview_target.clone() else {
            self.stats_preview_open = false;
            return;
        };

        let p = theme::palette();
        let opened_this_frame = self.stats_preview_opened_this_frame;
        self.stats_preview_opened_this_frame = false;

        let mut close_now = false;
        let mut requery_now = false;
        let mut jump_to_context: Option<(String, String, JumpTarget)> = None;
        let mut drill_chat_stats: Option<(String, String)> = None;
        let mut open_lb: Option<PathBuf> = None;
        let mut toggle_voice: Option<(i64, bool)> = None;

        if self.lightbox_path.is_none() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_now = true;
        }

        let screen = ctx.screen_rect();
        // Subtle dimmed backdrop
        let preview_backdrop_alpha = if theme::is_dark() { 110 } else { 52 };
        egui::Area::new(egui::Id::new("folio_stats_preview_backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (_, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    screen,
                    CornerRadius::ZERO,
                    Color32::from_black_alpha(preview_backdrop_alpha),
                );
                if !opened_this_frame
                    && self.lightbox_path.is_none()
                    && !ctx.memory(|m| m.any_popup_open())
                    && bg_resp.clicked()
                {
                    close_now = true;
                }
            });

        let modal_w = (screen.width() - 96.0).clamp(540.0, 960.0);
        let modal_h = (screen.height() - 80.0).clamp(440.0, 760.0);
        let modal_pos = pos2(
            screen.center().x - modal_w * 0.5,
            screen.center().y - modal_h * 0.5,
        );

        let wx_dir = self.config.wx_dir.clone();
        let res_dir = self.config.resources_dir.clone();
        let xor_hint = (self.config.xor_key != 0).then_some(self.config.xor_key);
        let my_wxid = self.config.my_wxid.clone();
        let wd_names = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

        let (title_text, subtitle_text, header_avatar_key, header_is_me, can_open_chat_stats) =
            match &target {
                StatsPreviewTarget::Conversation {
                    wxid,
                    name,
                    is_group,
                } => (
                    format!("「{}」消息筛选与预览", name),
                    if *is_group {
                        "群聊记录预览 · 可按关键词、日期、类型和方向筛选".to_string()
                    } else {
                        "私聊记录预览 · 可按关键词、日期、类型和方向筛选".to_string()
                    },
                    wxid.clone(),
                    false,
                    matches!(self.stats_scope, StatsScope::Global)
                        .then(|| (wxid.clone(), name.clone())),
                ),
                StatsPreviewTarget::Speaker {
                    wxid,
                    name,
                    is_me,
                    scope_chat,
                } => (
                    format!("发言人「{}」消息筛选与预览", name),
                    match scope_chat {
                        Some((_, cname)) => format!("限定会话「{cname}」内的发言记录"),
                        None => "全局跨会话聚合 · 可在下方按所属会话进一步筛选".to_string(),
                    },
                    if *is_me { my_wxid.clone() } else { wxid.clone() },
                    *is_me,
                    None,
                ),
            };

        egui::Area::new(egui::Id::new("folio_stats_preview_modal"))
            .order(egui::Order::Foreground)
            .fixed_pos(modal_pos)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.bg_modal)
                    .corner_radius(CornerRadius::same(RADIUS_LG))
                    .stroke(Stroke::new(1.0_f32, p.border_strong))
                    .shadow(egui::Shadow {
                        offset: [0, 12],
                        blur: 32,
                        spread: 0,
                        color: Color32::from_black_alpha(60),
                    })
                    .inner_margin(Margin::same(20))
                    .show(ui, |ui| {
                        let inner_w = (modal_w - 40.0).max(300.0);
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);
                        ui.set_min_height((modal_h - 40.0).max(320.0));
                        ui.set_max_height((modal_h - 40.0).max(320.0));

                        // Modal Header
                        ui.horizontal(|ui| {
                            let av = if !header_avatar_key.is_empty()
                                && header_avatar_key != "__me__"
                            {
                                self.image_cache
                                    .get_avatar(&header_avatar_key, self.db.as_ref())
                                    .map(|t| t.id())
                            } else {
                                None
                            };
                            let (av_r, _) =
                                ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                            paint_avatar_in_rect(
                                ui.painter(),
                                av_r,
                                av,
                                &title_text,
                                header_is_me,
                            );
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(&title_text)
                                        .size(15.5)
                                        .strong()
                                        .color(p.text_primary),
                                );
                                ui.label(
                                    RichText::new(&subtitle_text)
                                        .size(11.5)
                                        .color(p.text_muted),
                                );
                            });

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if secondary_button(ui, "关闭").clicked() {
                                        close_now = true;
                                    }
                                    if let Some((cw, cn)) = can_open_chat_stats
                                        && secondary_button(ui, "查看该会话统计").clicked()
                                    {
                                        drill_chat_stats = Some((cw, cn));
                                    }
                                },
                            );
                        });
                        ui.add_space(12.0);

                        // Filter Panel inside Modal
                        Frame::new()
                            .fill(p.bg_app)
                            .corner_radius(CornerRadius::same(RADIUS_MD))
                            .stroke(Stroke::new(1.0_f32, p.border_hairline))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                let fw = (inner_w - 28.0).max(200.0);
                                ui.set_min_width(fw);
                                ui.set_max_width(fw);

                                // Row 1: Keyword input + Search + Reset + Sort order
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                    let input_w = (fw - 280.0).clamp(160.0, 380.0);
                                    let resp = styled_input(
                                        ui,
                                        &mut self.stats_preview_query,
                                        "在当前预览结果中输入关键词筛选…",
                                        input_w,
                                        false,
                                    );
                                    if resp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                    {
                                        requery_now = true;
                                    }
                                    if primary_button(ui, "筛选", !self.stats_preview_loading)
                                        .clicked()
                                    {
                                        requery_now = true;
                                    }
                                    if compact_button(ui, "清空条件").clicked() {
                                        self.stats_preview_query.clear();
                                        self.stats_preview_date_preset = StatsDatePreset::All;
                                        self.stats_preview_start_date.clear();
                                        self.stats_preview_end_date.clear();
                                        self.stats_preview_type = StatsTypeFilter::All;
                                        self.stats_preview_direction = StatsDirectionFilter::All;
                                        self.stats_preview_chat_filter = None;
                                        self.stats_preview_member_filter = None;
                                        self.stats_preview_focus_date = None;
                                        self.stats_preview_focus_weekday_hour = None;
                                        requery_now = true;
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let sort_lbl = if self.stats_preview_newest_first {
                                                "时间：最新在前"
                                            } else {
                                                "时间：最早在前"
                                            };
                                            if compact_button(ui, sort_lbl).clicked() {
                                                self.stats_preview_newest_first =
                                                    !self.stats_preview_newest_first;
                                            }
                                        },
                                    );
                                });

                                ui.add_space(6.0);

                                // Row 2: Active heatmap focus chips + Date presets
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                                    if let Some(fd) = self.stats_preview_focus_date {
                                        let wd = wd_names
                                            [fd.weekday().num_days_from_monday().min(6) as usize];
                                        if filter_pill(
                                            ui,
                                            &format!("锁定日期 {} ({}) ×", fd.format("%Y-%m-%d"), wd),
                                            true,
                                        ) {
                                            self.stats_preview_focus_date = None;
                                            requery_now = true;
                                        }
                                    }
                                    if let Some((wd, hr)) = self.stats_preview_focus_weekday_hour {
                                        if filter_pill(
                                            ui,
                                            &format!(
                                                "锁定时段 {} {:02}:00 ×",
                                                wd_names[wd.min(6)],
                                                hr
                                            ),
                                            true,
                                        ) {
                                            self.stats_preview_focus_weekday_hour = None;
                                            requery_now = true;
                                        }
                                    }
                                    ui.label(RichText::new("日期").size(11.0).color(p.text_muted));
                                    for (preset, lbl) in StatsDatePreset::ALL {
                                        if filter_pill(
                                            ui,
                                            lbl,
                                            self.stats_preview_date_preset == preset,
                                        ) {
                                            self.stats_preview_date_preset = preset;
                                            self.stats_preview_focus_date = None;
                                            self.stats_preview_focus_weekday_hour = None;
                                            if preset == StatsDatePreset::Custom {
                                                let today = Local::now().date_naive();
                                                if self.stats_preview_start_date.trim().is_empty() {
                                                    self.stats_preview_start_date = (today
                                                        - chrono::Duration::days(30))
                                                    .format("%Y-%m-%d")
                                                    .to_string();
                                                }
                                                if self.stats_preview_end_date.trim().is_empty() {
                                                    self.stats_preview_end_date =
                                                        today.format("%Y-%m-%d").to_string();
                                                }
                                            }
                                            requery_now = true;
                                        }
                                    }
                                });

                                if self.stats_preview_date_preset == StatsDatePreset::Custom {
                                    let today = Local::now().date_naive();
                                    let default_start = today - chrono::Duration::days(30);
                                    ui.add_space(5.0);
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                                        ui.spacing_mut().interact_size.y = 26.0;
                                        ui.label(RichText::new("从").size(11.5).color(p.text_muted));
                                        let c1 = numeric_date_picker(
                                            ui,
                                            "stats_prev_start_ymd",
                                            &mut self.stats_preview_start_date,
                                            default_start,
                                        );
                                        ui.label(RichText::new("至").size(11.5).color(p.text_muted));
                                        let c2 = numeric_date_picker(
                                            ui,
                                            "stats_prev_end_ymd",
                                            &mut self.stats_preview_end_date,
                                            today,
                                        );
                                        if c1 || c2 || compact_button(ui, "应用").clicked() {
                                            requery_now = true;
                                        }
                                    });
                                }

                                ui.add_space(5.0);

                                // Row 3: Type pills
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                                    ui.label(RichText::new("类型").size(11.0).color(p.text_muted));
                                    for (tf, lbl) in StatsTypeFilter::ALL {
                                        if filter_pill(ui, lbl, self.stats_preview_type == tf) {
                                            self.stats_preview_type = tf;
                                            requery_now = true;
                                        }
                                    }
                                });

                                // Row 3b: Direction pills (for Conversation target)
                                if matches!(target, StatsPreviewTarget::Conversation { .. }) {
                                    ui.add_space(5.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                                        ui.label(
                                            RichText::new("方向").size(11.0).color(p.text_muted),
                                        );
                                        for (df, lbl) in StatsDirectionFilter::ALL {
                                            if filter_pill(
                                                ui,
                                                lbl,
                                                self.stats_preview_direction == df,
                                            ) {
                                                self.stats_preview_direction = df;
                                                requery_now = true;
                                            }
                                        }
                                    });
                                }

                                // Row 4: Cross-chat facet pills when previewing a Global Speaker across multiple chats
                                if matches!(
                                    target,
                                    StatsPreviewTarget::Speaker {
                                        scope_chat: None,
                                        ..
                                    }
                                ) && self.stats_preview_result.chat_facets.len() > 1
                                {
                                    ui.add_space(5.0);
                                    let facets = self.stats_preview_result.chat_facets.clone();
                                    let facet_total: usize = facets.iter().map(|f| f.3).sum();
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                                        ui.label(
                                            RichText::new("会话").size(11.0).color(p.text_muted),
                                        );
                                        if filter_pill(
                                            ui,
                                            &format!("全部会话 ({facet_total})"),
                                            self.stats_preview_chat_filter.is_none(),
                                        ) {
                                            self.stats_preview_chat_filter = None;
                                            requery_now = true;
                                        }
                                        for (cw, cn, _, cnt) in facets.iter().take(8) {
                                            let active = self
                                                .stats_preview_chat_filter
                                                .as_deref()
                                                == Some(cw.as_str());
                                            let lbl = format!(
                                                "{} ({})",
                                                cards::truncate_chars(cn, 10),
                                                cnt
                                            );
                                            if filter_pill(ui, &lbl, active) {
                                                self.stats_preview_chat_filter = if active {
                                                    None
                                                } else {
                                                    Some(cw.clone())
                                                };
                                                requery_now = true;
                                            }
                                        }
                                    });
                                }
                            });

                        ui.add_space(10.0);

                        // Status / Match count strip
                        ui.horizontal(|ui| {
                            if self.stats_preview_loading {
                                paint_loading_dots(ui);
                                ui.label(
                                    RichText::new("正在检索并加载消息预览…")
                                        .size(12.0)
                                        .color(p.accent),
                                );
                            } else {
                                let total_m = self.stats_preview_result.total_matched;
                                let shown_m = self.stats_preview_result.items.len();
                                let summary = if total_m > shown_m {
                                    format!("共命中 {total_m} 条消息（展示前 {shown_m} 条）")
                                } else {
                                    format!("共命中 {total_m} 条消息")
                                };
                                ui.label(
                                    RichText::new(summary)
                                        .size(12.0)
                                        .strong()
                                        .color(p.text_secondary),
                                );
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new("点击消息卡片右侧「定位」可跳转查看完整上下文")
                                            .size(11.0)
                                            .color(p.text_muted),
                                    );
                                },
                            );
                        });
                        ui.add_space(8.0);

                        // Scrollable Preview Message List
                        let list_h = ui.available_height().max(140.0);
                        let is_multi_chat = matches!(
                            target,
                            StatsPreviewTarget::Speaker {
                                scope_chat: None,
                                ..
                            }
                        );
                        let hl = self.stats_preview_query.trim().to_string();

                        ScrollArea::vertical()
                            .id_salt("folio_stats_preview_scroll")
                            .min_scrolled_height(list_h)
                            .max_height(list_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let card_w = (inner_w - 12.0).max(240.0);
                                ui.set_min_width(card_w);

                                if self.stats_preview_result.items.is_empty()
                                    && !self.stats_preview_loading
                                {
                                    ui.add_space(28.0);
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new("当前筛选条件下未找到匹配消息")
                                                .size(13.0)
                                                .color(p.text_muted),
                                        );
                                    });
                                } else {
                                    let items_len = self.stats_preview_result.items.len();
                                    let iter_indices: Vec<usize> =
                                        if self.stats_preview_newest_first {
                                            (0..items_len).collect()
                                        } else {
                                            (0..items_len).rev().collect()
                                        };
                                    for idx in iter_indices {
                                        let item = self.stats_preview_result.items[idx].clone();
                                        let m = &item.message;

                                        if is_multi_chat {
                                            ui.horizontal(|ui| {
                                                let badge = if item.is_group {
                                                    format!("群聊 · {}", item.chat_name)
                                                } else {
                                                    format!("私聊 · {}", item.chat_name)
                                                };
                                                let lbl_resp = ui
                                                    .add(
                                                        egui::Label::new(
                                                            RichText::new(badge)
                                                                .size(11.0)
                                                                .color(p.accent),
                                                        )
                                                        .selectable(false).sense(Sense::click()),
                                                    ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .on_hover_text("点击仅看该会话中的发言");
                                                if lbl_resp.hovered() {
                                                    ui.ctx().set_cursor_icon(
                                                        egui::CursorIcon::PointingHand,
                                                    );
                                                }
                                                if lbl_resp.clicked() {
                                                    self.stats_preview_chat_filter =
                                                        Some(item.chat_wxid.clone());
                                                    requery_now = true;
                                                }
                                            });
                                            ui.add_space(2.0);
                                        }

                                        let show_av = item.is_group || is_multi_chat;
                                        let av_tex = if show_av {
                                            let av_wxid = if m.is_sender {
                                                my_wxid.as_str()
                                            } else if !m.sender_id.is_empty() {
                                                m.sender_id.as_str()
                                            } else {
                                                item.chat_wxid.as_str()
                                            };
                                            if !av_wxid.is_empty() {
                                                self.image_cache
                                                    .get_avatar(av_wxid, self.db.as_ref())
                                                    .map(|t| t.id())
                                            } else {
                                                None
                                            }
                                        } else {
                                            None
                                        };
                                        let v_state = self.voice_player.state_for(m.server_id);
                                        let (act, want_jump) = chat_search_hit_card(
                                            ui,
                                            card_w,
                                            m,
                                            show_av,
                                            av_tex,
                                            &wx_dir,
                                            &res_dir,
                                            xor_hint,
                                            &mut self.image_cache,
                                            &mut self.expanded_merged_ids,
                                            self.db.as_ref(),
                                            &v_state,
                                            &hl,
                                        );
                                        if act.open_lightbox.is_some() {
                                            open_lb = act.open_lightbox;
                                        }
                                        if act.toggle_voice.is_some() {
                                            toggle_voice = act.toggle_voice;
                                        }
                                        if want_jump {
                                            jump_to_context = Some((
                                                item.chat_wxid.clone(),
                                                item.chat_name.clone(),
                                                JumpTarget::from_message(m),
                                            ));
                                        }
                                        ui.add_space(6.0);
                                    }
                                }
                            });
                    });
            });

        if let Some(lb) = open_lb {
            self.open_lightbox(lb);
        }
        if let Some((sid, is_open_im)) = toggle_voice {
            self.voice_player
                .toggle(sid, is_open_im, self.db.as_ref(), &res_dir);
        }
        if let Some((cw, cn, jt)) = jump_to_context {
            self.stats_preview_open = false;
            self.tab = NavTab::Chat;
            self.global_search_open = false;
            self.chat_search_open = false;
            self.chat_export_open = false;
            self.load_messages_around(cw, cn, jt);
            return;
        }
        if let Some((cw, cn)) = drill_chat_stats {
            self.stats_preview_open = false;
            self.open_conversation_stats(cw, cn);
            return;
        }
        if requery_now {
            self.trigger_stats_preview_query();
        }
        if close_now {
            self.stats_preview_open = false;
        }
    }

    pub(crate) fn ui_person_detail_modal(&mut self, ctx: &egui::Context) {
        let p = theme::palette();
        let screen = ctx.screen_rect();
        let opened_this_frame = self.person_detail_opened_this_frame;
        self.person_detail_opened_this_frame = false;

        let mut close_now = false;
        if !opened_this_frame
            && !self.stats_preview_open
            && self.lightbox_path.is_none()
            && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            close_now = true;
        }

        // Soft backdrop scrim (matching other frosted modals)
        egui::Area::new(egui::Id::new("person_detail_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (_, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(screen, 0.0, Color32::from_black_alpha(64));
                if !opened_this_frame && resp.clicked() {
                    close_now = true;
                }
            });

        let modal_w = (screen.width() - 80.0).clamp(560.0, 680.0);
        let modal_h = (screen.height() - 80.0).clamp(480.0, 740.0);
        let modal_pos = pos2(
            screen.center().x - modal_w * 0.5,
            screen.center().y - modal_h * 0.5,
        );

        let mut open_preview_req: Option<(String, String, bool, Option<(String, String)>)> = None;
        let my_wxid = self.config.my_wxid.clone();

        let modal_resp = egui::Area::new(egui::Id::new("person_detail_modal"))
            .order(egui::Order::Foreground)
            .fixed_pos(modal_pos)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.bg_modal)
                    .corner_radius(CornerRadius::same(RADIUS_LG))
                    .stroke(Stroke::new(1.0_f32, p.border_hairline))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 12],
                        blur: 32,
                        spread: 0,
                        color: Color32::from_black_alpha(52),
                    })
                    .inner_margin(Margin::same(22))
                    .show(ui, |ui| {
                        let inner_w = modal_w - 44.0;
                        ui.set_min_size(Vec2::new(inner_w, modal_h - 44.0));
                        ui.set_max_size(Vec2::new(inner_w, modal_h - 44.0));

                        if self.person_detail_loading && self.person_detail_report.is_none() {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("个人详细信息")
                                        .size(16.0)
                                        .strong()
                                        .color(p.text_primary),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if compact_button(ui, "关闭").clicked() {
                                            close_now = true;
                                        }
                                    },
                                );
                            });
                            ui.add_space(64.0);
                            ui.vertical_centered(|ui| {
                                ui.spinner();
                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new("正在统计个人资料、好友时间与转账红包记录…")
                                        .size(12.5)
                                        .color(p.text_muted),
                                );
                            });
                            return;
                        }

                        let Some(report) = self.person_detail_report.clone() else {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("未能加载个人详细信息")
                                        .size(14.0)
                                        .color(p.text_muted),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if compact_button(ui, "关闭").clicked() {
                                            close_now = true;
                                        }
                                    },
                                );
                            });
                            return;
                        };

                        // ── Hero Header: Rounded Avatar + Identity + Friendship Badge + Close ──
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 14.0;
                            let av_key = if report.is_me && !my_wxid.is_empty() {
                                my_wxid.as_str()
                            } else {
                                report.wxid.as_str()
                            };
                            let av_tex = self.image_cache.get_avatar(av_key, self.db.as_ref());
                            let (av_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
                            if let Some(tex) = av_tex {
                                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                                ui.painter().add(egui::Shape::Rect(
                                    egui::epaint::RectShape::filled(
                                        av_rect,
                                        CornerRadius::same(12),
                                        Color32::WHITE,
                                    )
                                    .with_texture(tex.id(), uv),
                                ));
                            } else {
                                ui.painter().rect_filled(
                                    av_rect,
                                    CornerRadius::same(12),
                                    p.accent_soft,
                                );
                                let ch: String = report
                                    .name
                                    .chars()
                                    .next()
                                    .map(|c| c.to_string())
                                    .unwrap_or_else(|| "友".into());
                                ui.painter().text(
                                    av_rect.center(),
                                    Align2::CENTER_CENTER,
                                    ch,
                                    FontId::proportional(22.0),
                                    p.accent,
                                );
                            }
                            ui.painter().rect_stroke(
                                av_rect,
                                CornerRadius::same(12),
                                Stroke::new(1.0_f32, p.border_hairline),
                                StrokeKind::Inside,
                            );

                            ui.vertical(|ui| {
                                ui.set_max_width((inner_w - 136.0).max(200.0));
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.label(
                                        RichText::new(&report.name)
                                            .size(17.5)
                                            .strong()
                                            .color(p.text_primary),
                                    );
                                    let (badge_text, badge_bg, badge_fg) = if report.is_me {
                                        ("本人", p.accent_soft, p.accent)
                                    } else if report.is_friend {
                                        (
                                            "已添加好友",
                                            Color32::from_rgba_unmultiplied(
                                                p.status_ok.r(),
                                                p.status_ok.g(),
                                                p.status_ok.b(),
                                                28,
                                            ),
                                            p.status_ok,
                                        )
                                    } else {
                                        ("非好友", p.bg_subtle, p.text_muted)
                                    };
                                    Frame::new()
                                        .fill(badge_bg)
                                        .corner_radius(CornerRadius::same(RADIUS_SM))
                                        .inner_margin(Margin::symmetric(8, 2))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(badge_text)
                                                    .size(11.0)
                                                    .strong()
                                                    .color(badge_fg),
                                            );
                                        });
                                    if self.person_detail_loading {
                                        ui.spinner();
                                    }
                                });

                                ui.add_space(2.0);
                                let mut meta_parts: Vec<String> = Vec::new();
                                if !report.alias.is_empty() && report.alias != report.wxid {
                                    meta_parts.push(format!("微信号 {}", report.alias));
                                } else if !report.wxid.is_empty() {
                                    meta_parts.push(format!("ID {}", report.wxid));
                                }
                                if !report.nickname.is_empty() && report.nickname != report.name {
                                    meta_parts.push(format!("昵称 {}", report.nickname));
                                }
                                if !report.gender.is_empty() {
                                    meta_parts.push(report.gender.clone());
                                }
                                if !report.region.is_empty() {
                                    meta_parts.push(report.region.clone());
                                }
                                if !meta_parts.is_empty() {
                                    ui.label(
                                        RichText::new(meta_parts.join("  ·  "))
                                            .size(11.5)
                                            .color(p.text_muted),
                                    );
                                }
                                if !report.signature.is_empty() {
                                    ui.add_space(2.0);
                                    ui.label(
                                        RichText::new(&report.signature)
                                            .size(11.5)
                                            .color(p.text_secondary),
                                    );
                                }
                                if !report.labels.is_empty() {
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        for lbl in report.labels.iter().take(6) {
                                            Frame::new()
                                                .fill(p.bg_subtle)
                                                .corner_radius(CornerRadius::same(RADIUS_SM))
                                                .inner_margin(Margin::symmetric(6, 1))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new(lbl)
                                                            .size(10.5)
                                                            .color(p.text_secondary),
                                                    );
                                                });
                                        }
                                    });
                                }
                            });

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::TOP),
                                |ui| {
                                    if compact_button(ui, "关闭").clicked() {
                                        close_now = true;
                                    }
                                },
                            );
                        });

                        ui.add_space(14.0);
                        ui.painter().line_segment(
                            [
                                pos2(ui.cursor().left(), ui.cursor().top()),
                                pos2(ui.cursor().left() + inner_w, ui.cursor().top()),
                            ],
                            Stroke::new(1.0_f32, p.border_hairline),
                        );
                        ui.add_space(12.0);

                        let body_h = (ui.available_height() - 48.0).max(180.0);
                        ScrollArea::vertical()
                            .id_salt("person_detail_scroll")
                            .max_height(body_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let card_w = (inner_w - 10.0).max(240.0);
                                let card_inner_w = (card_w - 32.0).max(200.0);
                                ui.set_min_width(card_w);
                                ui.set_max_width(card_w);

                                // Helper: 2-column info cell (vertical stack: muted label + crisp value + optional sub note)
                                let info_cell = |ui: &mut egui::Ui,
                                                 cell_w: f32,
                                                 label: &str,
                                                 value: &str,
                                                 sub: Option<&str>,
                                                 mono: bool| {
                                    Frame::new()
                                        .fill(p.bg_subtle)
                                        .corner_radius(CornerRadius::same(RADIUS_SM))
                                        .inner_margin(Margin::symmetric(12, 9))
                                        .show(ui, |ui| {
                                            ui.vertical(|ui| {
                                                let cw = (cell_w - 24.0).max(60.0);
                                                ui.set_min_width(cw);
                                                ui.set_max_width(cw);
                                                ui.label(
                                                    RichText::new(label)
                                                        .size(11.0)
                                                        .color(p.text_muted),
                                                );
                                                ui.add_space(3.0);
                                                let rt = RichText::new(value)
                                                    .size(13.0)
                                                    .strong()
                                                    .color(p.text_primary);
                                                ui.label(if mono { rt.monospace() } else { rt });
                                                if let Some(note) = sub {
                                                    ui.add_space(1.0);
                                                    ui.label(
                                                        RichText::new(note)
                                                            .size(10.5)
                                                            .color(p.text_muted),
                                                    );
                                                }
                                            });
                                        });
                                };

                                // Helper: 3-column vertical KPI tile
                                let kpi_tile = |ui: &mut egui::Ui,
                                                tile_w: f32,
                                                title: &str,
                                                val: &str,
                                                sub: &str,
                                                highlight: bool| {
                                    Frame::new()
                                        .fill(p.bg_subtle)
                                        .corner_radius(CornerRadius::same(RADIUS_SM))
                                        .inner_margin(Margin::symmetric(12, 10))
                                        .show(ui, |ui| {
                                            ui.vertical(|ui| {
                                                let tw = (tile_w - 24.0).max(60.0);
                                                ui.set_min_width(tw);
                                                ui.set_max_width(tw);
                                                ui.label(
                                                    RichText::new(title)
                                                        .size(11.0)
                                                        .color(p.text_muted),
                                                );
                                                ui.add_space(4.0);
                                                ui.label(
                                                    RichText::new(val)
                                                        .size(18.5)
                                                        .strong()
                                                        .color(if highlight {
                                                            p.accent
                                                        } else {
                                                            p.text_primary
                                                        }),
                                                );
                                                ui.add_space(2.0);
                                                ui.label(
                                                    RichText::new(sub)
                                                        .size(11.0)
                                                        .color(p.text_secondary),
                                                );
                                            });
                                        });
                                };

                                // ── Section 1: 关系与时间节点 (Balanced 2-column grid) ──
                                Frame::new()
                                    .fill(p.bg_surface)
                                    .corner_radius(CornerRadius::same(RADIUS_MD))
                                    .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                    .inner_margin(Margin::same(16))
                                    .show(ui, |ui| {
                                        ui.vertical(|ui| {
                                            ui.set_min_width(card_inner_w);
                                            ui.set_max_width(card_inner_w);
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new("关系与时间节点")
                                                        .size(13.0)
                                                        .strong()
                                                        .color(p.text_primary),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        let scope_badge = match &report.scope_chat {
                                                            Some((_, cn)) => format!("当前会话 · {cn}"),
                                                            None => "全局统计".to_string(),
                                                        };
                                                        ui.label(
                                                            RichText::new(scope_badge)
                                                                .size(11.0)
                                                                .color(p.text_muted),
                                                        );
                                                    },
                                                );
                                            });
                                            ui.add_space(10.0);

                                            let col_gap = 10.0_f32;
                                            let half_w = ((card_inner_w - col_gap) * 0.5).floor();

                                            let (add_val, add_sub): (String, Option<&str>) =
                                                if report.is_me {
                                                    ("本人账号".to_string(), None)
                                                } else if let Some(t) = &report.friend_add_time {
                                                    (t.clone(), Some("来自好友验证记录"))
                                                } else if let Some(t) = &report.private_first_time {
                                                    (t.clone(), Some("未检出验证提示 · 最早私聊"))
                                                } else {
                                                    ("未检出".to_string(), Some("本地无私聊记录"))
                                                };

                                            let first_str = if report.first_speak_time.is_empty() {
                                                "—"
                                            } else {
                                                &report.first_speak_time
                                            };
                                            let last_str = if report.last_speak_time.is_empty() {
                                                "—"
                                            } else {
                                                &report.last_speak_time
                                            };

                                            // Row 1
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = col_gap;
                                                info_cell(
                                                    ui,
                                                    half_w,
                                                    if report.is_me {
                                                        "账号身份"
                                                    } else {
                                                        "添加好友时间"
                                                    },
                                                    &add_val,
                                                    add_sub,
                                                    !report.is_me
                                                        && (report.friend_add_time.is_some()
                                                            || report.private_first_time.is_some()),
                                                );

                                                if report.is_group_scope {
                                                    let (join_val, join_sub): (
                                                        String,
                                                        Option<&str>,
                                                    ) = if let Some(t) = &report.group_join_time {
                                                        (t.clone(), Some("来自入群系统提示"))
                                                    } else if !report.first_speak_time.is_empty() {
                                                        (
                                                            report.first_speak_time.clone(),
                                                            Some("未检出入群提示 · 回退首次发言"),
                                                        )
                                                    } else {
                                                        (
                                                            "未检出".to_string(),
                                                            Some("本地无记录"),
                                                        )
                                                    };
                                                    info_cell(
                                                        ui,
                                                        half_w,
                                                        "进群时间",
                                                        &join_val,
                                                        join_sub,
                                                        report.group_join_time.is_some()
                                                            || !report.first_speak_time.is_empty(),
                                                    );
                                                } else {
                                                    let fr_val = if report.is_me {
                                                        "本人"
                                                    } else if report.is_friend {
                                                        "已添加好友"
                                                    } else {
                                                        "非好友"
                                                    };
                                                    let fr_sub = if report.is_me {
                                                        None
                                                    } else if report.is_friend {
                                                        Some("通讯录好友")
                                                    } else {
                                                        Some("仅群聊成员或已删除")
                                                    };
                                                    info_cell(
                                                        ui, half_w, "好友状态", fr_val, fr_sub,
                                                        false,
                                                    );
                                                }
                                            });

                                            ui.add_space(8.0);

                                            // Row 2: First & Last speak time
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = col_gap;
                                                info_cell(
                                                    ui,
                                                    half_w,
                                                    "首次发言时间",
                                                    first_str,
                                                    None,
                                                    !report.first_speak_time.is_empty(),
                                                );
                                                info_cell(
                                                    ui,
                                                    half_w,
                                                    "最后发言时间",
                                                    last_str,
                                                    None,
                                                    !report.last_speak_time.is_empty(),
                                                );
                                            });
                                        });
                                    });

                                ui.add_space(12.0);

                                // ── Section 2: 转账与红包 (3 equal-width vertical KPI tiles) ──
                                Frame::new()
                                    .fill(p.bg_surface)
                                    .corner_radius(CornerRadius::same(RADIUS_MD))
                                    .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                    .inner_margin(Margin::same(16))
                                    .show(ui, |ui| {
                                        ui.vertical(|ui| {
                                            ui.set_min_width(card_inner_w);
                                            ui.set_max_width(card_inner_w);
                                            ui.label(
                                                RichText::new("转账与红包记录")
                                                    .size(13.0)
                                                    .strong()
                                                    .color(p.text_primary),
                                            );
                                            ui.add_space(10.0);

                                            let gap = 10.0_f32;
                                            let tile_w = ((card_inner_w - gap * 2.0) / 3.0).floor();
                                            let sent_title = if report.is_me {
                                                "我发出的转账"
                                            } else {
                                                "我向TA转账"
                                            };
                                            let recv_title = if report.is_me {
                                                "收到的转账"
                                            } else {
                                                "TA向我转账"
                                            };
                                            let total_hb = report.red_envelope_sent_count
                                                + report.red_envelope_recv_count;

                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = gap;
                                                kpi_tile(
                                                    ui,
                                                    tile_w,
                                                    sent_title,
                                                    &format!("¥{:.2}", report.transfer_sent_amount),
                                                    &format!("共 {} 笔", report.transfer_sent_count),
                                                    report.transfer_sent_count > 0,
                                                );
                                                kpi_tile(
                                                    ui,
                                                    tile_w,
                                                    recv_title,
                                                    &format!("¥{:.2}", report.transfer_recv_amount),
                                                    &format!("共 {} 笔", report.transfer_recv_count),
                                                    report.transfer_recv_count > 0,
                                                );
                                                kpi_tile(
                                                    ui,
                                                    tile_w,
                                                    "红包个数",
                                                    &format!("{total_hb} 个"),
                                                    &format!(
                                                        "我发 {} · TA发 {}",
                                                        report.red_envelope_sent_count,
                                                        report.red_envelope_recv_count
                                                    ),
                                                    total_hb > 0,
                                                );
                                            });
                                        });
                                    });

                                ui.add_space(12.0);

                                // ── Section 3: 发言统计 (3 vertical KPI tiles + type breakdown + top chats) ──
                                Frame::new()
                                    .fill(p.bg_surface)
                                    .corner_radius(CornerRadius::same(RADIUS_MD))
                                    .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                    .inner_margin(Margin::same(16))
                                    .show(ui, |ui| {
                                        ui.vertical(|ui| {
                                            ui.set_min_width(card_inner_w);
                                            ui.set_max_width(card_inner_w);
                                            ui.label(
                                                RichText::new("发言统计")
                                                    .size(13.0)
                                                    .strong()
                                                    .color(p.text_primary),
                                            );
                                            ui.add_space(10.0);

                                            let gap = 10.0_f32;
                                            let tile_w = ((card_inner_w - gap * 2.0) / 3.0).floor();
                                            let avg = if report.active_days > 0 {
                                                report.total_messages as f64
                                                    / report.active_days as f64
                                            } else {
                                                0.0
                                            };

                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = gap;
                                                kpi_tile(
                                                    ui,
                                                    tile_w,
                                                    "发言总数",
                                                    &format!("{} 条", report.total_messages),
                                                    &format!("日均 {:.1} 条", avg),
                                                    false,
                                                );
                                                kpi_tile(
                                                    ui,
                                                    tile_w,
                                                    "文本总字数",
                                                    &format_compact_num(report.total_chars),
                                                    &format!("文本/引用 {} 条", report.text_count),
                                                    false,
                                                );
                                                kpi_tile(
                                                    ui,
                                                    tile_w,
                                                    "活跃天数",
                                                    &format!("{} 天", report.active_days),
                                                    "有发言记录的自然日",
                                                    false,
                                                );
                                            });

                                            ui.add_space(12.0);
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                                let breakdown = [
                                                    ("文本", report.text_count),
                                                    ("图片", report.image_count),
                                                    ("表情包", report.emoji_count),
                                                    ("语音", report.audio_count),
                                                    ("视频", report.video_count),
                                                    ("文件", report.file_count),
                                                    ("链接/笔记", report.link_count),
                                                    ("拍一拍", report.pat_count),
                                                ];
                                                for (lbl, cnt) in breakdown {
                                                    Frame::new()
                                                        .fill(if cnt > 0 {
                                                            p.accent_soft
                                                        } else {
                                                            p.bg_subtle
                                                        })
                                                        .corner_radius(CornerRadius::same(RADIUS_SM))
                                                        .stroke(Stroke::new(
                                                            1.0_f32,
                                                            if cnt > 0 {
                                                                Color32::from_rgba_unmultiplied(
                                                                    p.accent.r(),
                                                                    p.accent.g(),
                                                                    p.accent.b(),
                                                                    45,
                                                                )
                                                            } else {
                                                                p.border_hairline
                                                            },
                                                        ))
                                                        .inner_margin(Margin::symmetric(9, 4))
                                                        .show(ui, |ui| {
                                                            ui.label(
                                                                RichText::new(format!("{lbl}  {cnt}"))
                                                                    .size(11.5)
                                                                    .color(if cnt > 0 {
                                                                        p.accent
                                                                    } else {
                                                                        p.text_muted
                                                                    }),
                                                            );
                                                        });
                                                }
                                            });

                                            if report.scope_chat.is_none()
                                                && !report.top_chats.is_empty()
                                            {
                                                ui.add_space(12.0);
                                                ui.label(
                                                    RichText::new("最常活跃会话")
                                                        .size(12.0)
                                                        .strong()
                                                        .color(p.text_secondary),
                                                );
                                                ui.add_space(6.0);
                                                for (idx, (_, cname, cnt)) in
                                                    report.top_chats.iter().enumerate()
                                                {
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            RichText::new(format!("{}.", idx + 1))
                                                                .size(11.5)
                                                                .monospace()
                                                                .color(p.text_muted),
                                                        );
                                                        ui.label(
                                                            RichText::new(cname)
                                                                .size(12.0)
                                                                .color(p.text_primary),
                                                        );
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.label(
                                                                    RichText::new(format!(
                                                                        "{cnt} 条"
                                                                    ))
                                                                    .size(11.5)
                                                                    .monospace()
                                                                    .color(p.accent),
                                                                );
                                                            },
                                                        );
                                                    });
                                                    ui.add_space(2.0);
                                                }
                                            }
                                        });
                                    });
                            });

                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("按 Esc 或点击空白处关闭")
                                    .size(11.0)
                                    .color(p.text_muted),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if primary_button(ui, "查看TA的发言记录", true).clicked() {
                                        open_preview_req = Some((
                                            report.wxid.clone(),
                                            report.name.clone(),
                                            report.is_me,
                                            report.scope_chat.clone(),
                                        ));
                                    }
                                },
                            );
                        });
                    });
            });

        if !self.stats_preview_open && self.lightbox_path.is_none() {
            ctx.move_to_top(modal_resp.response.layer_id);
        }

        if let Some((wxid, name, is_me, scope_chat)) = open_preview_req {
            self.person_detail_open = false;
            self.open_stats_preview(
                StatsPreviewTarget::Speaker {
                    wxid,
                    name,
                    is_me,
                    scope_chat,
                },
                StatsTypeFilter::All,
            );
        } else if close_now {
            self.person_detail_open = false;
        }
    }
}
