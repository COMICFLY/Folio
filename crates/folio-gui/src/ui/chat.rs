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
    pub(crate) fn ui_chat_tab(&mut self, ctx: &egui::Context) {
        let p = theme::palette();
        let mut global_anchor_rect: Option<Rect> = None;
        let mut chat_panel_rect: Option<Rect> = None;
        let mut chat_search_opened_this_frame = false;
        let mut chat_export_opened_this_frame = false;
        let mut chat_date_jump_opened_this_frame = false;

        // Resizable contact column (176px..dynamic max, strictly clips & reflows -> ZERO bounce-back!)
        let max_col_w = (ctx.screen_rect().width() - 196.0 - 260.0).clamp(200.0, 480.0);
        egui::SidePanel::left("folio_contacts")
            .default_width(280.0)
            .width_range(176.0..=max_col_w)
            .resizable(true)
            .show_separator_line(false)
            .frame(Frame::new().fill(p.bg_surface).inner_margin(Margin::same(0)))
            .show(ctx, |ui| {
                // Clip children inside the dragged panel width so no widget can ever force bounce-back
                let col_rect = ui.max_rect();
                ui.set_clip_rect(col_rect);
                let col_w = col_rect.width();

                // Subtle right hairline border (highlights softly when hovering drag edge)
                let edge_hovered = ctx
                    .pointer_hover_pos()
                    .is_some_and(|hp| (hp.x - col_rect.right()).abs() <= 4.0 && hp.y >= col_rect.top() && hp.y <= col_rect.bottom());
                ui.painter().line_segment(
                    [col_rect.right_top(), col_rect.right_bottom()],
                    Stroke::new(
                        if edge_hovered { 2.0_f32 } else { 1.0_f32 },
                        if edge_hovered { p.accent } else { p.border_hairline },
                    ),
                );

                // Top search trigger + sort/refresh bar (fluid widths <= inner available width)
                let mut header_bottom = col_rect.top() + 88.0;
                let mut want_toggle_sort = false;
                let mut want_reload = false;
                Frame::new()
                    .inner_margin(Margin {
                        left: 12,
                        right: 12,
                        top: 12,
                        bottom: 8,
                    })
                    .show(ui, |ui| {
                        let inner_w = (col_w - 24.0).max(120.0);
                        ui.set_max_width(inner_w);

                        // Row 1: Global search input (opens tall global dropdown panel below!) + inline sort/refresh when wide enough
                        // Exact inline widths: sort(42) + refresh(30) + 2*spacing(12) = 84px (+4px safety margin = 88px)
                        let inline_btns = inner_w >= 224.0;
                        let extra_w = if inline_btns { 88.0 } else { 0.0 };
                        let search_w = (inner_w - extra_w).max(80.0);

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let search_resp = styled_input(
                                ui,
                                &mut self.global_search_query,
                                if inner_w >= 230.0 {
                                    "全局搜索联系人 / 群聊 / 消息…"
                                } else {
                                    "全局搜索…"
                                },
                                search_w,
                                false,
                            );
                            if self.global_search_focus {
                                search_resp.request_focus();
                                self.global_search_focus = false;
                            }
                            global_anchor_rect = Some(search_resp.rect);

                            if search_resp.gained_focus() || search_resp.changed() {
                                self.global_search_open = true;
                                self.chat_search_open = false;
                                self.chat_export_open = false;
                            }
                            if search_resp.changed() {
                                let trimmed = self.global_search_query.trim().to_string();
                                if trimmed.is_empty() {
                                    self.global_search_hits.clear();
                                    self.global_search_last_dispatched.clear();
                                } else if trimmed.chars().count() >= 2 {
                                    self.trigger_global_search();
                                }
                            }
                            if search_resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                && !self.global_search_query.trim().is_empty()
                            {
                                self.global_search_open = true;
                                self.chat_search_open = false;
                                self.trigger_global_search();
                            }

                            if inline_btns {
                                if compact_sort_btn(ui, self.contact_sort, 32.0) {
                                    want_toggle_sort = true;
                                }
                                if compact_refresh_btn(ui, 32.0) {
                                    want_reload = true;
                                }
                            }
                        });

                        ui.add_space(8.0);
                        // Row 2: Wrapping filter pills (automatically wrap + absorb sort/refresh when dragged narrow!)
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                            for (cf, lbl) in ContactFilter::ALL {
                                let active = self.category_filter == cf;
                                let pill_w = if lbl.chars().count() >= 3 { 48.0 } else { 38.0 };
                                let (pr, presp) =
                                    ui.allocate_exact_size(Vec2::new(pill_w, 24.0), Sense::click());
                                let pfill = if active {
                                    p.accent_soft
                                } else if presp.hovered() {
                                    p.bg_app
                                } else {
                                    Color32::TRANSPARENT
                                };
                                if pfill != Color32::TRANSPARENT {
                                    ui.painter().rect_filled(
                                        pr,
                                        CornerRadius::same(RADIUS_SM),
                                        pfill,
                                    );
                                }
                                ui.painter().text(
                                    pr.center(),
                                    Align2::CENTER_CENTER,
                                    lbl,
                                    FontId::proportional(11.5),
                                    if active { p.accent } else { p.text_secondary },
                                );
                                if presp.clicked() {
                                    self.category_filter = cf;
                                }
                            }
                            if !inline_btns {
                                if compact_sort_btn(ui, self.contact_sort, 24.0) {
                                    want_toggle_sort = true;
                                }
                                if compact_refresh_btn(ui, 24.0) {
                                    want_reload = true;
                                }
                            }
                        });
                        header_bottom = ui.min_rect().bottom() + 8.0;
                    });
                if want_toggle_sort {
                    self.contact_sort = match self.contact_sort {
                        ContactSort::RecentTime => ContactSort::NameAsc,
                        ContactSort::NameAsc => ContactSort::RecentTime,
                    };
                }
                if want_reload {
                    self.reload_database();
                }

                ui.painter().line_segment(
                    [
                        pos2(col_rect.left(), header_bottom),
                        pos2(col_rect.right(), header_bottom),
                    ],
                    Stroke::new(1.0_f32, p.border_hairline),
                );

                let selected_wxid = self.selected_wxid.clone();
                let mut clicked: Option<(String, String)> = None;
                let mut toggle_services = false;

                enum ListRow {
                    ServiceFolder { count: usize, latest_ts: i64 },
                    ContactItem { idx: usize, indented: bool },
                }

                let mut normal_indices: Vec<usize> = Vec::new();
                let mut service_indices: Vec<usize> = Vec::new();
                for (i, c) in self.contacts.iter().enumerate() {
                    let is_svc = is_service_or_system(c);
                    match self.category_filter {
                        ContactFilter::All => {
                            if is_svc {
                                service_indices.push(i);
                            } else {
                                normal_indices.push(i);
                            }
                        }
                        ContactFilter::Friends => {
                            if !is_svc && !c.is_chatroom() && !c.is_open_im() {
                                normal_indices.push(i);
                            }
                        }
                        ContactFilter::Groups => {
                            if c.is_chatroom() {
                                normal_indices.push(i);
                            }
                        }
                        ContactFilter::OpenIm => {
                            if c.is_open_im() {
                                normal_indices.push(i);
                            }
                        }
                        ContactFilter::Services => {
                            if is_svc {
                                normal_indices.push(i);
                            }
                        }
                    }
                }

                let sort_indices = |vec: &mut Vec<usize>| match self.contact_sort {
                    ContactSort::RecentTime => {
                        vec.sort_by(|&a, &b| {
                            let ta = self
                                .session_times
                                .get(&self.contacts[a].wxid)
                                .copied()
                                .unwrap_or(0);
                            let tb = self
                                .session_times
                                .get(&self.contacts[b].wxid)
                                .copied()
                                .unwrap_or(0);
                            tb.cmp(&ta).then_with(|| {
                                self.contacts[a]
                                    .display_name()
                                    .to_lowercase()
                                    .cmp(&self.contacts[b].display_name().to_lowercase())
                            })
                        });
                    }
                    ContactSort::NameAsc => {
                        vec.sort_by(|&a, &b| {
                            self.contacts[a]
                                .display_name()
                                .to_lowercase()
                                .cmp(&self.contacts[b].display_name().to_lowercase())
                        });
                    }
                };
                sort_indices(&mut normal_indices);
                sort_indices(&mut service_indices);

                let mut rows: Vec<ListRow> =
                    Vec::with_capacity(normal_indices.len() + service_indices.len() + 1);
                if self.category_filter == ContactFilter::All && !service_indices.is_empty() {
                    let latest_svc_ts = service_indices
                        .iter()
                        .filter_map(|&i| self.session_times.get(&self.contacts[i].wxid).copied())
                        .max()
                        .unwrap_or(0);
                    rows.push(ListRow::ServiceFolder {
                        count: service_indices.len(),
                        latest_ts: latest_svc_ts,
                    });
                    if self.services_expanded {
                        for idx in service_indices {
                            rows.push(ListRow::ContactItem {
                                idx,
                                indented: true,
                            });
                        }
                    }
                    for idx in normal_indices {
                        rows.push(ListRow::ContactItem {
                            idx,
                            indented: false,
                        });
                    }
                } else {
                    for idx in normal_indices {
                        rows.push(ListRow::ContactItem {
                            idx,
                            indented: false,
                        });
                    }
                }

                let mut avatar_detail_req: Option<(String, String, bool)> = None;
                Frame::new()
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ScrollArea::vertical()
                            .id_salt("contacts_scroll")
                            .auto_shrink([false; 2])
                            .show_rows(ui, 54.0, rows.len(), |ui, row_range| {
                                let row_w = ui.available_width().max(80.0);
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for r_idx in row_range {
                                    match rows[r_idx] {
                                        ListRow::ServiceFolder { count, latest_ts } => {
                                            if service_folder_row(
                                                ui,
                                                row_w,
                                                count,
                                                latest_ts,
                                                self.services_expanded,
                                            ) {
                                                toggle_services = true;
                                            }
                                        }
                                        ListRow::ContactItem { idx, indented } => {
                                            let c = &self.contacts[idx];
                                            let is_sel =
                                                selected_wxid.as_deref() == Some(c.wxid.as_str());
                                            let ts = self
                                                .session_times
                                                .get(&c.wxid)
                                                .copied()
                                                .unwrap_or(0);
                                            let preview = self
                                                .session_summaries
                                                .get(&c.wxid)
                                                .map(|s| s.as_str())
                                                .unwrap_or("");
                                            let avatar_id = self
                                                .image_cache
                                                .get_avatar(&c.wxid, self.db.as_ref())
                                                .map(|t| t.id());
                                            let (row_sel, av_click) = contact_row_ex(
                                                ui, row_w, c, is_sel, avatar_id, ts, preview,
                                                indented, "",
                                            );
                                            if av_click {
                                                let is_me = !self.config.my_wxid.is_empty()
                                                    && c.wxid == self.config.my_wxid;
                                                avatar_detail_req = Some((
                                                    c.wxid.clone(),
                                                    c.display_name().to_string(),
                                                    is_me,
                                                ));
                                            } else if row_sel {
                                                clicked = Some((
                                                    c.wxid.clone(),
                                                    c.display_name().to_string(),
                                                ));
                                            }
                                        }
                                    }
                                }
                            });
                    });

                if toggle_services {
                    self.services_expanded = !self.services_expanded;
                }
                if let Some((wxid, name, is_me)) = avatar_detail_req {
                    self.global_search_open = false;
                    self.chat_export_open = false;
                    self.open_person_detail(wxid.clone(), name.clone(), is_me, Some((wxid, name)));
                } else if let Some((wxid, name)) = clicked {
                    self.global_search_open = false;
                    self.chat_export_open = false;
                    self.load_messages_for(wxid, name);
                }
            });

        // Main Chat Reader Canvas (clean minimal top bar so dragging left panel NEVER bounces back!)
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg_app).inner_margin(Margin::same(0)))
            .show(ctx, |ui| {
                let area = ui.max_rect();
                chat_panel_rect = Some(area);
                ui.set_clip_rect(area);

                // Compact 60px top bar: truncated title on left + In-Chat Search & Export buttons on right
                Frame::new()
                    .fill(p.bg_surface)
                    .inner_margin(Margin::symmetric(20, 14))
                    .show(ui, |ui| {
                        let bar_w = (area.width() - 40.0).max(120.0);
                        ui.set_min_height(32.0);
                        ui.set_max_width(bar_w);
                        ui.horizontal(|ui| {
                            let mut open_header_person = false;
                            let header_has_av = self.selected_wxid.is_some();
                            if let Some(sel_wxid) = self.selected_wxid.clone() {
                                let av_tex = self
                                    .image_cache
                                    .get_avatar(&sel_wxid, self.db.as_ref())
                                    .map(|t| t.id());
                                let is_group_hdr = sel_wxid.ends_with("@chatroom");
                                let av_resp = paint_small_avatar(
                                    ui,
                                    28.0,
                                    av_tex,
                                    &self.selected_name,
                                    false,
                                );
                                if !is_group_hdr {
                                    if av_resp
                                        .on_hover_text("点击查看个人详细信息卡片")
                                        .clicked()
                                    {
                                        open_header_person = true;
                                    }
                                } else {
                                    let _ = av_resp.on_hover_text("当前群聊");
                                }
                            }
                            let chat_search_lbl = if bar_w >= 490.0 { "搜本会话" } else { "搜索" };
                            let right_reserve = if bar_w >= 490.0 { 380.0 } else { 340.0 }
                                + if header_has_av { 36.0 } else { 0.0 };
                            let title_w = (bar_w - right_reserve).max(40.0);
                            let (t_rect, _) =
                                ui.allocate_exact_size(Vec2::new(title_w, 32.0), Sense::hover());
                            let t_painter = ui.painter().with_clip_rect(t_rect);
                            let title_text = if self.selected_name.is_empty() {
                                "会话记录".to_string()
                            } else {
                                format!(
                                    "{}  ({} 条)",
                                    self.selected_name,
                                    self.messages_total.max(self.messages.len())
                                )
                            };
                            t_painter.text(
                                pos2(t_rect.left(), t_rect.center().y),
                                Align2::LEFT_CENTER,
                                title_text,
                                FontId::proportional(14.5),
                                p.text_primary,
                            );
                            if open_header_person
                                && let Some(wxid) = self.selected_wxid.clone()
                            {
                                let name = self.selected_name.clone();
                                let is_me =
                                    !self.config.my_wxid.is_empty() && wxid == self.config.my_wxid;
                                self.global_search_open = false;
                                self.chat_search_open = false;
                                self.chat_export_open = false;
                                self.chat_date_jump_open = false;
                                self.open_person_detail(
                                    wxid.clone(),
                                    name.clone(),
                                    is_me,
                                    Some((wxid, name)),
                                );
                            }

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if dropdown_secondary_button(ui, "导出", self.chat_export_open)
                                        .on_hover_text("导出当前会话聊天记录")
                                        .clicked()
                                    {
                                        self.chat_export_open = !self.chat_export_open;
                                        if self.chat_export_open {
                                            self.global_search_open = false;
                                            self.chat_search_open = false;
                                            self.chat_date_jump_open = false;
                                            chat_export_opened_this_frame = true;
                                        }
                                    }
                                    if secondary_button(ui, "统计")
                                        .on_hover_text("在弹出窗口查看本会话的消息统计与发言人排行")
                                        .clicked()
                                        && let Some(wxid) = self.selected_wxid.clone()
                                    {
                                        let name = self.selected_name.clone();
                                        self.global_search_open = false;
                                        self.chat_search_open = false;
                                        self.chat_export_open = false;
                                        self.chat_date_jump_open = false;
                                        self.open_chat_stats_modal(wxid, name);
                                    }
                                    if self
                                        .selected_wxid
                                        .as_deref()
                                        .is_some_and(|w| !w.ends_with("@chatroom"))
                                        && secondary_button(ui, "资料")
                                            .on_hover_text("查看对方个人详细信息卡片（好友时间、转账红包、发言统计）")
                                            .clicked()
                                        && let Some(wxid) = self.selected_wxid.clone()
                                    {
                                        let name = self.selected_name.clone();
                                        let is_me = !self.config.my_wxid.is_empty()
                                            && wxid == self.config.my_wxid;
                                        self.global_search_open = false;
                                        self.chat_search_open = false;
                                        self.chat_export_open = false;
                                        self.chat_date_jump_open = false;
                                        self.open_person_detail(
                                            wxid.clone(),
                                            name.clone(),
                                            is_me,
                                            Some((wxid, name)),
                                        );
                                    }
                                    if secondary_button(ui, "日期")
                                        .on_hover_text("按日期快速跳转到本会话的历史消息")
                                        .clicked()
                                    {
                                        self.chat_date_jump_open = !self.chat_date_jump_open;
                                        if self.chat_date_jump_open {
                                            self.global_search_open = false;
                                            self.chat_search_open = false;
                                            self.chat_export_open = false;
                                            chat_date_jump_opened_this_frame = true;
                                            self.load_chat_active_dates();
                                        }
                                    }
                                    if secondary_button(ui, chat_search_lbl)
                                        .on_hover_text("在当前会话中搜索消息 (Ctrl+F)")
                                        .clicked()
                                    {
                                        self.chat_search_open = !self.chat_search_open;
                                        if self.chat_search_open {
                                            self.global_search_open = false;
                                            self.chat_export_open = false;
                                            self.chat_date_jump_open = false;
                                            self.chat_search_focus = true;
                                            chat_search_opened_this_frame = true;
                                        }
                                    }
                                },
                            );
                        });
                    });

                ui.painter().line_segment(
                    [
                        pos2(area.left(), area.top() + 60.0),
                        pos2(area.right(), area.top() + 60.0),
                    ],
                    Stroke::new(1.0_f32, p.border_hairline),
                );

                // Empty state (vertically + horizontally centered in the remaining panel area)
                if self.messages.is_empty() {
                    let est_h = if self.db.is_none() {
                        if self.one_click_status.is_empty() { 104.0 } else { 132.0 }
                    } else if self.selected_wxid.is_some() {
                        26.0
                    } else {
                        52.0
                    };
                    let top_pad = ((ui.available_height() - est_h) * 0.46).max(32.0);
                    ui.add_space(top_pad);
                    ui.vertical_centered(|ui| {
                        if self.db.is_none() {
                            ui.label(
                                RichText::new("一键解析本机微信")
                                    .size(18.0)
                                    .strong()
                                    .color(p.text_primary),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(
                                    "无需手动填密钥或路径，自动识别已登录的微信 3.x / 4.x 并本地解密",
                                )
                                .size(13.0)
                                .color(p.text_muted),
                            );
                            ui.add_space(16.0);
                            if primary_button(ui, "一键解析本机微信", !self.busy).clicked() {
                                self.trigger_one_click();
                            }
                            if !self.one_click_status.is_empty() {
                                ui.add_space(12.0);
                                let col = if self.last_error { p.status_err } else { p.text_secondary };
                                ui.label(RichText::new(&self.one_click_status).size(12.5).color(col));
                            }
                        } else if self.selected_wxid.is_some() {
                            let msg = if self.busy {
                                "正在加载会话记录…"
                            } else {
                                "暂无聊天记录"
                            };
                            ui.label(RichText::new(msg).size(13.0).color(p.text_muted));
                        } else {
                            ui.label(
                                RichText::new("选择一位联系人")
                                    .size(16.0)
                                    .strong()
                                    .color(p.text_primary),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("从左侧列表中点选任意会话以浏览完整历史记录")
                                    .size(13.0)
                                    .color(p.text_muted),
                            );
                        }
                    });
                    return;
                }

                let remaining = self.messages_total.saturating_sub(self.messages.len());
                let avail_w = ui.available_width();
                let bubble_max_w = ((avail_w - 56.0) * 0.72).clamp(150.0, 560.0);
                let mut want_load_more = false;
                let mut want_back_to_latest = false;
                let mut want_recenter_jump = false;
                let res_dir = self.config.resources_dir.clone();

                // Top quiet jump-context banner when viewing a historical search slice or jumped message
                if self.viewing_historical_slice || self.jump_target_msg.is_some() {
                    let banner_text = if self.viewing_historical_slice {
                        "正在查看搜索定位的历史上下文"
                    } else {
                        "已定位到搜索结果"
                    };
                    Frame::new()
                        .fill(p.accent_soft)
                        .inner_margin(Margin::symmetric(20, 7))
                        .show(ui, |ui| {
                            ui.set_min_width((avail_w - 40.0).max(120.0));
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(banner_text)
                                        .size(12.0)
                                        .color(p.accent),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add(
                                                egui::Label::new(
                                                    RichText::new("回到最新消息")
                                                        .size(12.0)
                                                        .strong()
                                                        .color(p.accent),
                                                )
                                                .selectable(false).sense(Sense::click()),
                                            ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            want_back_to_latest = true;
                                        }
                                        if self.jump_target_msg.is_some() {
                                            ui.label(
                                                RichText::new("·")
                                                    .size(12.0)
                                                    .color(p.text_muted),
                                            );
                                            if ui
                                                .add(
                                                    egui::Label::new(
                                                        RichText::new("重新定位")
                                                            .size(12.0)
                                                            .color(p.accent),
                                                    )
                                                    .selectable(false).sense(Sense::click()),
                                                ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .clicked()
                                            {
                                                want_recenter_jump = true;
                                            }
                                        }
                                    },
                                );
                            });
                        });
                }

                // Cancel automatic scroll settling immediately if the user manually scrolls or navigates
                if ctx.input(|i| {
                    i.raw_scroll_delta.y.abs() > 0.1
                        || i.smooth_scroll_delta.y.abs() > 0.1
                        || i.key_pressed(egui::Key::PageUp)
                        || i.key_pressed(egui::Key::PageDown)
                        || i.key_pressed(egui::Key::Home)
                        || i.key_pressed(egui::Key::End)
                }) {
                    self.cancel_scroll_goal();
                }

                // Always keep `stick_to_bottom(false)` here! egui's built-in `stick_to_bottom`
                // mutates `state.offset.y` *after* painting without calling `request_discard()`,
                // which causes a 1-frame downward shift + next-frame snap-back whenever async
                // images change content height. We manage `ScrollGoal::{Bottom, Target}` directly
                // with `ctx.request_discard("folio_scroll_snap")` for zero-jitter same-frame snaps.
                let scroll_salt = (
                    "messages_scroll",
                    self.loaded_wxid.as_deref().unwrap_or(""),
                );
                let mut target_row_rect: Option<Rect> = None;
                let mut open_lb_after: Option<PathBuf> = None;
                let mut toggle_voice_after: Option<(i64, bool)> = None;
                let mut open_person_after: Option<(String, String, bool)> = None;

                let scroll_out = ScrollArea::vertical()
                    .id_salt(scroll_salt)
                    .auto_shrink([false; 2])
                    .stick_to_bottom(false)
                    .show(ui, |ui| {
                        let inner_w = (ui.available_width() - 48.0).max(120.0);
                        Frame::new()
                            .inner_margin(Margin::symmetric(24, 20))
                            .show(ui, |ui| {
                                ui.set_min_width(inner_w);

                                if remaining > 0 && !self.viewing_historical_slice {
                                    ui.vertical_centered(|ui| {
                                        if secondary_button(
                                            ui,
                                            &format!("加载更早消息（余 {remaining} 条）"),
                                        )
                                        .clicked()
                                        {
                                            want_load_more = true;
                                        }
                                    });
                                    ui.add_space(16.0);
                                }

                                let is_group = self
                                    .loaded_wxid
                                    .as_deref()
                                    .is_some_and(|id| id.ends_with("@chatroom"));
                                let my_wxid = self.config.my_wxid.clone();
                                let jump_target = self.jump_target_msg;
                                let mut prev_day = String::new();
                                for m in &self.messages {
                                    let day: String = m.str_time.chars().take(10).collect();
                                    if !day.is_empty() && day != prev_day {
                                        prev_day = day.clone();
                                        ui.add_space(4.0);
                                        ui.vertical_centered(|ui| {
                                            Frame::new()
                                                .fill(p.bg_subtle)
                                                .corner_radius(CornerRadius::same(RADIUS_SM))
                                                .inner_margin(Margin::symmetric(10, 3))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new(&day)
                                                            .size(11.0)
                                                            .color(p.text_muted),
                                                    );
                                                });
                                        });
                                        ui.add_space(12.0);
                                    }

                                    let is_jump_target =
                                        jump_target.is_some_and(|t| t.matches(m));

                                    if cards::is_centered_notice(&m.payload) {
                                        let notice_resp = ui
                                            .scope(|ui| {
                                                cards::render_notice(ui, m);
                                            })
                                            .response;
                                        if is_jump_target && target_row_rect.is_none() {
                                            target_row_rect = Some(notice_resp.rect);
                                        }
                                        ui.add_space(10.0);
                                        continue;
                                    }

                                    let align = if m.is_sender {
                                        egui::Align::RIGHT
                                    } else {
                                        egui::Align::LEFT
                                    };
                                    let time_only = m
                                        .str_time
                                        .split(' ')
                                        .nth(1)
                                        .unwrap_or(&m.str_time);

                                    let wx_dir = self.config.wx_dir.clone();
                                    let xor_hint =
                                        (self.config.xor_key != 0).then_some(self.config.xor_key);
                                    let mut open_lb: Option<PathBuf> = None;
                                    let mut toggle_voice: Option<(i64, bool)> = None;
                                    let voice_state = self.voice_player.state_for(m.server_id);

                                    let row_frame = if is_jump_target {
                                        Frame::new()
                                            .fill(p.accent_soft)
                                            .corner_radius(CornerRadius::same(RADIUS_LG))
                                            .stroke(Stroke::new(1.5_f32, p.accent))
                                            .inner_margin(Margin::symmetric(10, 8))
                                    } else {
                                        Frame::NONE
                                    };
                                    let row_resp = row_frame
                                        .show(ui, |ui| {
                                            let av_wxid = if m.is_sender {
                                                my_wxid.as_str()
                                            } else if is_group {
                                                m.sender_id.as_str()
                                            } else {
                                                self.loaded_wxid.as_deref().unwrap_or("")
                                            };
                                            let clip = ui.clip_rect();
                                            let cy = ui.cursor().top();
                                            let near_view = cy >= clip.top() - 400.0
                                                && cy <= clip.bottom() + 400.0;
                                            let av_tex = if !av_wxid.is_empty() {
                                                if near_view {
                                                    self.image_cache
                                                        .get_avatar(av_wxid, self.db.as_ref())
                                                        .map(|t| t.id())
                                                } else {
                                                    self.image_cache
                                                        .peek_avatar(av_wxid)
                                                        .map(|t| t.id())
                                                }
                                            } else {
                                                None
                                            };
                                            let msg_bubble_w = (bubble_max_w - 42.0).max(140.0);
                                            let row_layout = if m.is_sender {
                                                egui::Layout::right_to_left(egui::Align::TOP)
                                            } else {
                                                egui::Layout::left_to_right(egui::Align::TOP)
                                            };
                                            ui.with_layout(row_layout, |ui| {
                                                let av_resp = paint_small_avatar(
                                                    ui,
                                                    30.0,
                                                    av_tex,
                                                    &m.display_name,
                                                    m.is_sender,
                                                );
                                                if av_resp
                                                    .on_hover_text(format!(
                                                        "查看「{}」个人详细信息卡片",
                                                        m.display_name
                                                    ))
                                                    .clicked()
                                                {
                                                    open_person_after = Some((
                                                        av_wxid.to_string(),
                                                        m.display_name.clone(),
                                                        m.is_sender,
                                                    ));
                                                }
                                                ui.add_space(4.0);
                                                ui.with_layout(
                                                    egui::Layout::top_down(align),
                                                    |ui| {
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "{}  {}",
                                                                m.display_name, time_only
                                                            ))
                                                            .size(11.5)
                                                            .color(p.text_muted),
                                                        );
                                                        ui.add_space(3.0);
                                                        let act = cards::render_message_card(
                                                            ui,
                                                            m,
                                                            msg_bubble_w,
                                                            &wx_dir,
                                                            &res_dir,
                                                            xor_hint,
                                                            &mut self.image_cache,
                                                            &mut self.expanded_merged_ids,
                                                            self.db.as_ref(),
                                                            &voice_state,
                                                        );
                                                        if act.open_lightbox.is_some() {
                                                            open_lb = act.open_lightbox;
                                                        }
                                                        if act.toggle_voice.is_some() {
                                                            toggle_voice = act.toggle_voice;
                                                        }
                                                    },
                                                );
                                            });
                                        })
                                        .response;

                                    if is_jump_target && target_row_rect.is_none() {
                                        target_row_rect = Some(row_resp.rect);
                                    }
                                    if let Some(lb) = open_lb {
                                        open_lb_after = Some(lb);
                                    }
                                    if let Some(tv) = toggle_voice {
                                        toggle_voice_after = Some(tv);
                                    }
                                    ui.add_space(12.0);
                                }
                            });
                    });

                if let Some(lb) = open_lb_after {
                    self.open_lightbox(lb);
                }
                if let Some((sid, is_open_im)) = toggle_voice_after {
                    self.voice_player
                        .toggle(sid, is_open_im, self.db.as_ref(), &res_dir);
                }
                if let Some((wxid, name, is_me)) = open_person_after {
                    let scope = self
                        .loaded_wxid
                        .clone()
                        .map(|cw| (cw, self.selected_name.clone()));
                    self.open_person_detail(wxid, name, is_me, scope);
                }

                // Also cancel auto-scroll if user drags the scrollbar
                let user_dragged_scroll = ctx.input(|i| {
                    i.pointer.primary_down()
                        && i.pointer.delta().y.abs() > 0.5
                        && i.pointer.hover_pos().is_some_and(|pos| {
                            scroll_out.inner_rect.expand2(Vec2::new(24.0, 0.0)).contains(pos)
                        })
                });
                if user_dragged_scroll {
                    self.cancel_scroll_goal();
                }

                // Exact pixel-accurate ScrollArea positioning (both jump-to-target and snap-to-bottom).
                // Because `.stick_to_bottom(false)`, `scroll_out.state.offset.y` is guaranteed to be
                // the EXACT offset painted in this pass. Whenever the desired offset differs by >0.5px
                // (conversation switch, search jump, async image decode, or window resize), we store
                // the exact offset and call `ctx.request_discard("folio_scroll_snap")` so Pass 0 is
                // NEVER presented to the GPU and Pass 1 renders rock-steady in the same vsync frame!
                if self.scroll_goal != ScrollGoal::None && self.loaded_wxid == self.selected_wxid {
                    let viewport = scroll_out.inner_rect;
                    let max_offset = (scroll_out.content_size.y - viewport.height()).max(0.0);
                    let old_offset = scroll_out.state.offset.y;

                    let desired_offset = match self.scroll_goal {
                        ScrollGoal::Target(_) => target_row_rect.map(|t_rect| {
                            let delta = if t_rect.height() > viewport.height() * 0.82 {
                                t_rect.top() - (viewport.top() + 24.0)
                            } else {
                                t_rect.center().y - viewport.center().y
                            };
                            (old_offset + delta).clamp(0.0, max_offset)
                        }),
                        ScrollGoal::Bottom => Some(max_offset),
                        ScrollGoal::None => None,
                    };

                    if let Some(new_offset) = desired_offset {
                        let moved = (new_offset - old_offset).abs();
                        if moved > 0.5 {
                            let mut st = scroll_out.state;
                            st.offset.y = new_offset;
                            st.store(ctx, scroll_out.id);
                            ctx.request_discard("folio_scroll_snap");
                            if !ctx.will_discard() {
                                ctx.request_repaint();
                            }
                        }
                    }
                }

                if want_recenter_jump && let Some(target) = self.jump_target_msg {
                    self.arm_scroll_goal(ScrollGoal::Target(target));
                    ctx.request_repaint();
                }
                if want_back_to_latest {
                    if self.viewing_historical_slice
                        && let Some(wxid) = self.selected_wxid.clone()
                    {
                        let name = self.selected_name.clone();
                        self.load_messages_for(wxid, name);
                    } else {
                        self.jump_target_msg = None;
                        self.arm_scroll_goal(ScrollGoal::Bottom);
                        ctx.request_repaint();
                    }
                } else if want_load_more {
                    self.load_more_messages();
                }
            });

        // 1. Left Global Search Dropdown (Contacts + Groups + All Chats)
        if self.global_search_open {
            self.ui_global_search_dropdown(ctx, global_anchor_rect);
        }
        // 2. Right In-Conversation Search Dropdown (Current Chat Only)
        if self.chat_search_open {
            self.ui_chat_search_dropdown(ctx, chat_panel_rect, chat_search_opened_this_frame);
        }
        // 3. Right Single-Conversation Export Dropdown Menu
        if self.chat_export_open {
            self.ui_chat_export_dropdown(ctx, chat_panel_rect, chat_export_opened_this_frame);
        }
        // 4. Right Per-Conversation Date Jump Dropdown (Numeric Picker + Interactive Month Calendar)
        if self.chat_date_jump_open {
            self.ui_chat_date_jump_dropdown(
                ctx,
                chat_panel_rect,
                chat_date_jump_opened_this_frame,
            );
        }
    }

    fn ui_chat_date_jump_dropdown(
        &mut self,
        ctx: &egui::Context,
        chat_rect: Option<Rect>,
        opened_this_frame: bool,
    ) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.chat_date_jump_open = false;
            return;
        }

        let p = theme::palette();
        let screen = ctx.screen_rect();
        let host = chat_rect.unwrap_or(screen);
        let drop_w = (host.width() - 28.0).clamp(300.0, 360.0);
        let pos = pos2(
            (host.right() - drop_w - 16.0).max(host.left() + 12.0),
            host.top() + 62.0,
        );

        let today = Local::now().date_naive();
        let mut jump_target_date: Option<NaiveDate> = None;
        let mut close_now = false;

        let area_resp = egui::Area::new(egui::Id::new("folio_chat_date_jump_dropdown"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.bg_surface)
                    .corner_radius(CornerRadius::same(RADIUS_LG))
                    .stroke(Stroke::new(1.0_f32, p.border_hairline))
                    .shadow(egui::Shadow {
                        offset: [0, 10],
                        blur: 28,
                        spread: 0,
                        color: Color32::from_black_alpha(p.shadow_alpha),
                    })
                    .inner_margin(Margin::same(16))
                    .show(ui, |ui| {
                        let inner_w = drop_w - 32.0;
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);

                        // Header
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("按日期跳转")
                                    .size(13.5)
                                    .strong()
                                    .color(p.text_primary),
                            );
                            if self.chat_active_dates_loading {
                                ui.label(
                                    RichText::new("加载日历中…")
                                        .size(11.0)
                                        .color(p.accent),
                                );
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Label::new(
                                                RichText::new("关闭 (Esc)")
                                                    .size(11.5)
                                                    .color(p.text_muted),
                                            )
                                            .selectable(false).sense(Sense::click()),
                                        ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        close_now = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(10.0);

                        if self.selected_wxid.is_none() || self.db.is_none() {
                            ui.label(
                                RichText::new("请先在左侧选择一位联系人或群聊")
                                    .size(12.5)
                                    .color(p.text_muted),
                            );
                            return;
                        }

                        // Numeric Year / Month / Day selector + Jump button
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                            ui.spacing_mut().interact_size.y = 32.0;
                            numeric_date_picker(
                                ui,
                                "chat_jump_ymd",
                                &mut self.chat_date_jump_str,
                                today,
                            );
                            if primary_button(ui, "跳转", true).clicked()
                                && let Ok(d) = NaiveDate::parse_from_str(
                                    self.chat_date_jump_str.trim(),
                                    "%Y-%m-%d",
                                )
                            {
                                jump_target_date = Some(d);
                            }
                        });

                        ui.add_space(8.0);

                        // Quick date presets
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                            if let Some(&latest_d) = self.chat_active_dates.keys().next_back()
                                && filter_pill(ui, "最新一天", false)
                            {
                                jump_target_date = Some(latest_d);
                            }
                            if filter_pill(ui, "7天前", false) {
                                jump_target_date = Some(today - chrono::Duration::days(7));
                            }
                            if filter_pill(ui, "30天前", false) {
                                jump_target_date = Some(today - chrono::Duration::days(30));
                            }
                            if let Some(y_start) = NaiveDate::from_ymd_opt(today.year(), 1, 1)
                                && filter_pill(ui, "今年初", false)
                            {
                                jump_target_date = Some(y_start);
                            }
                            if let Some(&earliest_d) = self.chat_active_dates.keys().next()
                                && filter_pill(ui, "最早一天", false)
                            {
                                jump_target_date = Some(earliest_d);
                            }
                        });

                        ui.add_space(10.0);

                        // Interactive Month Calendar synced with `chat_date_jump_str`
                        let cur_date = NaiveDate::parse_from_str(
                            self.chat_date_jump_str.trim(),
                            "%Y-%m-%d",
                        )
                        .unwrap_or(today);
                        let (mut cy, mut cm) = (cur_date.year(), cur_date.month());

                        ui.horizontal(|ui| {
                            if compact_button(ui, "<").on_hover_text("上个月").clicked() {
                                if cm == 1 {
                                    cy -= 1;
                                    cm = 12;
                                } else {
                                    cm -= 1;
                                }
                                let nd = cur_date.day().min(days_in_month(cy, cm));
                                self.chat_date_jump_str = format!("{cy:04}-{cm:02}-{nd:02}");
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if compact_button(ui, ">").on_hover_text("下个月").clicked() {
                                        if cm == 12 {
                                            cy += 1;
                                            cm = 1;
                                        } else {
                                            cm += 1;
                                        }
                                        let nd = cur_date.day().min(days_in_month(cy, cm));
                                        self.chat_date_jump_str =
                                            format!("{cy:04}-{cm:02}-{nd:02}");
                                    }
                                    ui.centered_and_justified(|ui| {
                                        ui.label(
                                            RichText::new(format!("{cy} 年 {cm:02} 月"))
                                                .size(13.0)
                                                .strong()
                                                .color(p.text_primary),
                                        );
                                    });
                                },
                            );
                        });
                        ui.add_space(6.0);

                        // 7-column calendar grid
                        let wd_hdr = ["一", "二", "三", "四", "五", "六", "日"];
                        let cell_gap = 4.0_f32;
                        let cell_w = ((inner_w - cell_gap * 6.0) / 7.0).floor().max(28.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = cell_gap;
                            for w in wd_hdr {
                                let (hr, _) =
                                    ui.allocate_exact_size(Vec2::new(cell_w, 18.0), Sense::hover());
                                ui.painter().text(
                                    hr.center(),
                                    Align2::CENTER_CENTER,
                                    w,
                                    FontId::proportional(11.0),
                                    p.text_muted,
                                );
                            }
                        });
                        ui.add_space(2.0);

                        if let Some(first_day) = NaiveDate::from_ymd_opt(cy, cm, 1) {
                            let lead_blanks = first_day.weekday().num_days_from_monday() as usize;
                            let total_days = days_in_month(cy, cm) as usize;
                            let total_cells = lead_blanks + total_days;
                            let num_rows = (total_cells + 6) / 7;
                            for r in 0..num_rows {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = cell_gap;
                                    for c in 0..7usize {
                                        let slot = r * 7 + c;
                                        if slot < lead_blanks || slot >= total_cells {
                                            ui.allocate_exact_size(
                                                Vec2::new(cell_w, 32.0),
                                                Sense::hover(),
                                            );
                                            continue;
                                        }
                                        let day_num = (slot - lead_blanks + 1) as u32;
                                        let Some(d) = NaiveDate::from_ymd_opt(cy, cm, day_num)
                                        else {
                                            continue;
                                        };
                                        let cnt =
                                            self.chat_active_dates.get(&d).copied().unwrap_or(0);
                                        let has_msg = cnt > 0;
                                        let is_cur = d == cur_date;
                                        let (cr, resp) = ui.allocate_exact_size(
                                            Vec2::new(cell_w, 32.0),
                                            Sense::click(),
                                        );
                                        let bg = if is_cur {
                                            p.accent
                                        } else if resp.hovered() {
                                            p.bg_subtle
                                        } else if has_msg {
                                            p.accent_soft
                                        } else {
                                            Color32::TRANSPARENT
                                        };
                                        if bg != Color32::TRANSPARENT {
                                            ui.painter().rect_filled(
                                                cr,
                                                CornerRadius::same(RADIUS_SM),
                                                bg,
                                            );
                                        }
                                        let fg = if is_cur {
                                            Color32::WHITE
                                        } else if has_msg {
                                            p.accent
                                        } else {
                                            p.text_muted
                                        };
                                        ui.painter().text(
                                            pos2(
                                                cr.center().x,
                                                cr.center().y - if has_msg { 3.0 } else { 0.0 },
                                            ),
                                            Align2::CENTER_CENTER,
                                            format!("{day_num}"),
                                            FontId::monospace(12.0),
                                            fg,
                                        );
                                        if has_msg {
                                            ui.painter().circle_filled(
                                                pos2(cr.center().x, cr.bottom() - 5.5),
                                                2.0,
                                                if is_cur { Color32::WHITE } else { p.accent },
                                            );
                                        }
                                        let tip = if has_msg {
                                            format!(
                                                "{} · {} 条消息 · 点击跳转",
                                                d.format("%Y-%m-%d"),
                                                cnt
                                            )
                                        } else {
                                            format!(
                                                "{} · 当日无消息（将定位至最近日期）",
                                                d.format("%Y-%m-%d")
                                            )
                                        };
                                        if resp.on_hover_text(tip).clicked() {
                                            jump_target_date = Some(d);
                                        }
                                    }
                                });
                                ui.add_space(2.0);
                            }
                        }

                        if !self.chat_active_dates.is_empty() {
                            ui.add_space(6.0);
                            let first_s = self
                                .chat_active_dates
                                .keys()
                                .next()
                                .map(|d| d.format("%Y-%m-%d").to_string())
                                .unwrap_or_default();
                            let last_s = self
                                .chat_active_dates
                                .keys()
                                .next_back()
                                .map(|d| d.format("%Y-%m-%d").to_string())
                                .unwrap_or_default();
                            ui.label(
                                RichText::new(format!(
                                    "本会话共 {} 天有消息（{first_s} ~ {last_s}）",
                                    self.chat_active_dates.len()
                                ))
                                .size(11.0)
                                .color(p.text_muted),
                            );
                        }
                    });
            })
            .response;

        if !opened_this_frame
            && !ctx.memory(|m| m.any_popup_open())
            && ctx.input(|i| i.pointer.any_click())
            && let Some(ptr) = ctx.pointer_interact_pos()
            && !area_resp.rect.contains(ptr)
        {
            close_now = true;
        }

        if let Some(d) = jump_target_date {
            self.jump_to_chat_date(d);
        } else if close_now {
            self.chat_date_jump_open = false;
        }
    }

    pub(crate) fn build_group_member_options(&self) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for c in &self.current_chatroom_members {
            if seen.insert(c.wxid.clone()) {
                let search_hay = format!("{} {} {} {}", c.remark, c.nickname, c.alias, c.wxid)
                    .to_lowercase();
                out.push((c.wxid.clone(), c.display_name().to_string(), search_hay));
            }
        }
        for m in &self.messages {
            if !m.is_sender && !m.sender_id.is_empty() && seen.insert(m.sender_id.clone()) {
                let hay = format!("{} {}", m.display_name, m.sender_id).to_lowercase();
                out.push((m.sender_id.clone(), m.display_name.clone(), hay));
            }
        }
        out.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        out
    }

    fn ui_chat_export_dropdown(
        &mut self,
        ctx: &egui::Context,
        chat_rect: Option<Rect>,
        opened_this_frame: bool,
    ) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.chat_export_open = false;
            return;
        }

        let p = theme::palette();
        let screen = ctx.screen_rect();
        let host = chat_rect.unwrap_or(screen);
        let drop_w = (host.width() - 28.0).clamp(310.0, 420.0);
        let pos = pos2(
            (host.right() - drop_w - 16.0).max(host.left() + 12.0),
            host.top() + 62.0,
        );
        let max_h = (screen.bottom() - pos.y - 16.0).max(300.0);

        let mut close_now = false;
        let mut export_fmt_clicked: Option<ExportFormatChoice> = None;
        let mut go_batch_tab = false;
        let mut reset_filters = false;
        let is_group = self.is_selected_chatroom();
        let my_wxid = self.config.my_wxid.clone();
        let member_options = if is_group {
            self.build_group_member_options()
        } else {
            Vec::new()
        };

        let area_resp = egui::Area::new(egui::Id::new("folio_chat_export_dropdown"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.bg_surface)
                    .corner_radius(CornerRadius::same(RADIUS_LG))
                    .stroke(Stroke::new(1.0_f32, p.border_hairline))
                    .shadow(egui::Shadow {
                        offset: [0, 10],
                        blur: 28,
                        spread: 0,
                        color: Color32::from_black_alpha(p.shadow_alpha),
                    })
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        let inner_w = drop_w - 28.0;
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);

                        // Header
                        ui.horizontal(|ui| {
                            let title = if self.selected_name.is_empty() {
                                "导出当前会话".to_string()
                            } else {
                                format!("导出「{}」", self.selected_name)
                            };
                            let right_reserve = if self.has_active_export_filters() { 118.0 } else { 64.0 };
                            let title_clip_w = (inner_w - right_reserve).max(90.0);
                            let (tr, _) = ui.allocate_exact_size(
                                Vec2::new(title_clip_w, 20.0),
                                Sense::hover(),
                            );
                            ui.painter().with_clip_rect(tr).text(
                                pos2(tr.left(), tr.center().y),
                                Align2::LEFT_CENTER,
                                title,
                                FontId::proportional(13.5),
                                p.text_primary,
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Label::new(
                                                RichText::new("关闭 (Esc)")
                                                    .size(11.0)
                                                    .color(p.text_muted),
                                            )
                                            .selectable(false).sense(Sense::click()),
                                        ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        close_now = true;
                                    }
                                    if self.has_active_export_filters()
                                        && ui
                                            .add(
                                                egui::Label::new(
                                                    RichText::new("重置筛选")
                                                        .size(11.0)
                                                        .color(p.accent),
                                                )
                                                .selectable(false).sense(Sense::click()),
                                            ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                    {
                                        reset_filters = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(8.0);

                        if self.selected_wxid.is_none() || self.db.is_none() {
                            ui.label(
                                RichText::new("请先在左侧选择一位联系人或群聊")
                                    .size(12.5)
                                    .color(p.text_muted),
                            );
                            return;
                        }

                        // Scrollable body so the dropdown never overflows or clips on smaller windows
                        let body_max_h = (max_h - 108.0).max(220.0);
                        ScrollArea::vertical()
                            .id_salt("chat_export_dropdown_body_scroll")
                            .max_height(body_max_h)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                let content_w = (inner_w - 4.0).max(200.0);
                                ui.set_min_width(content_w);
                                ui.set_max_width(content_w);

                                // ── Collapsible Accordion 1: Export Scope Filters ──
                                let mut filter_parts: Vec<String> = Vec::new();
                                if self.chat_export_date_preset != ChatDatePreset::All {
                                    let lbl = ChatDatePreset::ALL
                                        .iter()
                                        .find(|(pr, _)| *pr == self.chat_export_date_preset)
                                        .map(|(_, l)| *l)
                                        .unwrap_or("自定义日期");
                                    filter_parts.push(lbl.to_string());
                                }
                                if self.chat_export_type != ChatTypeFilter::All {
                                    let lbl = ChatTypeFilter::ALL
                                        .iter()
                                        .find(|(t, _)| *t == self.chat_export_type)
                                        .map(|(_, l)| *l)
                                        .unwrap_or("指定类型");
                                    filter_parts.push(lbl.to_string());
                                }
                                if self.chat_export_member.is_some() {
                                    filter_parts.push("指定成员".to_string());
                                }
                                if !self.chat_export_keyword.trim().is_empty() {
                                    filter_parts.push("关键词".to_string());
                                }
                                let filter_summary = if filter_parts.is_empty() {
                                    "全部消息".to_string()
                                } else {
                                    filter_parts.join(" · ")
                                };
                                let filter_active = !filter_parts.is_empty();

                                if export_accordion_header(
                                    ui,
                                    content_w,
                                    "筛选范围",
                                    &filter_summary,
                                    filter_active,
                                    self.chat_export_filters_open,
                                ) {
                                    self.chat_export_filters_open = !self.chat_export_filters_open;
                                    if self.chat_export_filters_open {
                                        self.chat_export_media_open = false;
                                    }
                                }

                                if self.chat_export_filters_open {
                                    ui.add_space(4.0);
                                    Frame::new()
                                        .fill(p.bg_app)
                                        .corner_radius(CornerRadius::same(RADIUS_MD))
                                        .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                        .inner_margin(Margin::same(10))
                                        .show(ui, |ui| {
                                            let box_w = (content_w - 20.0).max(160.0);
                                            ui.set_min_width(box_w);
                                            ui.set_max_width(box_w);

                                            // Date filter
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                                ui.label(RichText::new("日期").size(11.5).color(p.text_muted));
                                                for (preset, lbl) in ChatDatePreset::ALL {
                                                    if filter_pill(ui, lbl, self.chat_export_date_preset == preset)
                                                    {
                                                        self.chat_export_date_preset = preset;
                                                    }
                                                }
                                            });
                                            if self.chat_export_date_preset == ChatDatePreset::Custom {
                                                let today = Local::now().date_naive();
                                                let default_start = today - chrono::Duration::days(30);
                                                ui.add_space(5.0);
                                                ui.horizontal(|ui| {
                                                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                                    ui.spacing_mut().interact_size.y = 26.0;
                                                    ui.label(RichText::new("从").size(11.0).color(p.text_muted));
                                                    numeric_date_picker(
                                                        ui,
                                                        "export_start_ymd",
                                                        &mut self.chat_export_start_date,
                                                        default_start,
                                                    );
                                                });
                                                ui.add_space(3.0);
                                                ui.horizontal(|ui| {
                                                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                                    ui.spacing_mut().interact_size.y = 26.0;
                                                    ui.label(RichText::new("至").size(11.0).color(p.text_muted));
                                                    numeric_date_picker(
                                                        ui,
                                                        "export_end_ymd",
                                                        &mut self.chat_export_end_date,
                                                        today,
                                                    );
                                                });
                                            }

                                            ui.add_space(5.0);
                                            // Type filter
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                                ui.label(RichText::new("类型").size(11.5).color(p.text_muted));
                                                for (tf, lbl) in ChatTypeFilter::ALL {
                                                    if filter_pill(ui, lbl, self.chat_export_type == tf) {
                                                        self.chat_export_type = tf;
                                                    }
                                                }
                                            });

                                            // Group member searchable picker with avatars
                                            if is_group {
                                                ui.add_space(5.0);
                                                render_member_picker(
                                                    ui,
                                                    "export_member_picker",
                                                    box_w,
                                                    &member_options,
                                                    &my_wxid,
                                                    self.db.as_ref(),
                                                    &mut self.image_cache,
                                                    &mut self.chat_export_member,
                                                    &mut self.chat_export_member_picker_open,
                                                    &mut self.chat_export_member_picker_query,
                                                );
                                            }

                                            ui.add_space(5.0);
                                            styled_input(
                                                ui,
                                                &mut self.chat_export_keyword,
                                                "可选：仅导出包含关键词的消息…",
                                                box_w,
                                                false,
                                            );
                                        });
                                }

                                ui.add_space(5.0);

                                // ── Collapsible Accordion 2: Media Export Options ──
                                let media_summary = if self.export_media.is_all_enabled() {
                                    "保留全部媒体".to_string()
                                } else if self.export_media.is_none_enabled() {
                                    "仅占位符".to_string()
                                } else {
                                    let mut items = Vec::new();
                                    if self.export_media.images { items.push("图"); }
                                    if self.export_media.videos { items.push("视"); }
                                    if self.export_media.audio { items.push("语"); }
                                    if self.export_media.files { items.push("文"); }
                                    if self.export_media.emojis { items.push("表"); }
                                    format!("自定义（{}）", items.join("/"))
                                };
                                let media_customized = !self.export_media.is_all_enabled();

                                if export_accordion_header(
                                    ui,
                                    content_w,
                                    "媒体文件",
                                    &media_summary,
                                    media_customized,
                                    self.chat_export_media_open,
                                ) {
                                    self.chat_export_media_open = !self.chat_export_media_open;
                                    if self.chat_export_media_open {
                                        self.chat_export_filters_open = false;
                                    }
                                }

                                if self.chat_export_media_open {
                                    ui.add_space(4.0);
                                    Frame::new()
                                        .fill(p.bg_app)
                                        .corner_radius(CornerRadius::same(RADIUS_MD))
                                        .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                        .inner_margin(Margin::same(10))
                                        .show(ui, |ui| {
                                            let box_w = (content_w - 20.0).max(160.0);
                                            ui.set_min_width(box_w);
                                            ui.set_max_width(box_w);

                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                                if filter_pill(ui, "全部媒体", self.export_media.is_all_enabled()) {
                                                    self.export_media.set_all(true);
                                                }
                                                if filter_pill(ui, "仅占位符", self.export_media.is_none_enabled()) {
                                                    self.export_media.set_all(false);
                                                }
                                            });
                                            ui.add_space(6.0);
                                            ui.horizontal_wrapped(|ui| {
                                                ui.spacing_mut().item_spacing = Vec2::new(10.0, 4.0);
                                                ui.checkbox(&mut self.export_media.images, "图片");
                                                ui.checkbox(&mut self.export_media.videos, "视频");
                                                ui.checkbox(&mut self.export_media.audio, "语音");
                                                ui.checkbox(&mut self.export_media.files, "文件");
                                                ui.checkbox(&mut self.export_media.emojis, "表情");
                                            });
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new(
                                                    "HTML/PDF/MD/DOCX/JSON 生效，未勾选以占位符替代；TXT/CSV/XLSX 恒为占位符",
                                                )
                                                .size(10.5)
                                                .color(p.text_muted),
                                            );
                                        });
                                }

                                ui.add_space(10.0);

                                // ── 2-Column × 4-Row Compact Format Grid (all 8 visible at once) ──
                                ui.label(
                                    RichText::new("点击格式立即导出")
                                        .size(11.0)
                                        .color(p.text_muted),
                                );
                                ui.add_space(5.0);
                                let gap = 6.0_f32;
                                let tile_w = ((content_w - gap) / 2.0).floor().max(120.0);
                                let tile_h = 44.0_f32;
                                for chunk in ExportFormatChoice::ALL.chunks(2) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        for &fmt in chunk {
                                            if export_format_tile(ui, tile_w, tile_h, fmt, !self.busy) {
                                                export_fmt_clicked = Some(fmt);
                                            }
                                        }
                                    });
                                    ui.add_space(gap);
                                }
                            });

                        ui.add_space(8.0);
                        let (sep_r, _) =
                            ui.allocate_exact_size(Vec2::new(inner_w, 1.0), Sense::hover());
                        ui.painter().line_segment(
                            [sep_r.left_center(), sep_r.right_center()],
                            Stroke::new(1.0_f32, p.border_hairline),
                        );
                        ui.add_space(8.0);

                        // Output directory + quick actions footer
                        let dir_label = format!("目录: {}", self.config.output_dir);
                        let (dir_r, _) =
                            ui.allocate_exact_size(Vec2::new(inner_w, 16.0), Sense::hover());
                        ui.painter().with_clip_rect(dir_r).text(
                            pos2(dir_r.left(), dir_r.center().y),
                            Align2::LEFT_CENTER,
                            dir_label,
                            FontId::proportional(11.0),
                            p.text_muted,
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Label::new(
                                        RichText::new("更改目录").size(11.5).color(p.accent),
                                    )
                                    .selectable(false).sense(Sense::click()),
                                ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                                && let Some(dir) = rfd::FileDialog::new().pick_folder()
                            {
                                self.config.output_dir = dir.display().to_string();
                                let _ = self.config.save(&self.config_path);
                            }
                            ui.label(RichText::new("·").size(11.5).color(p.text_muted));
                            if ui
                                .add(
                                    egui::Label::new(
                                        RichText::new("打开目录")
                                            .size(11.5)
                                            .color(p.text_secondary),
                                    )
                                    .selectable(false).sense(Sense::click()),
                                ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                let _ = std::fs::create_dir_all(&self.config.output_dir);
                                #[cfg(windows)]
                                let _ = std::process::Command::new("explorer")
                                    .arg(&self.config.output_dir)
                                    .spawn();
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Label::new(
                                                RichText::new("批量导出…")
                                                    .size(11.5)
                                                    .color(p.text_secondary),
                                            )
                                            .selectable(false).sense(Sense::click()),
                                        ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        go_batch_tab = true;
                                    }
                                },
                            );
                        });

                        // Inline export progress bar / result banner
                        if let Some(ref prog) = self.export_progress.clone() {
                            ui.add_space(8.0);
                            if crate::ui::pages::export_progress_bar(
                                ui,
                                prog,
                                inner_w,
                                self.export_cancel.is_some(),
                            ) && let Some(ref flag) = self.export_cancel
                            {
                                flag.store(true, std::sync::atomic::Ordering::Relaxed);
                                self.status_text = "正在取消导出…".to_string();
                            }
                        } else if self.busy || !self.export_log.is_empty() {
                            ui.add_space(8.0);
                            let (msg, col) = if self.busy {
                                (self.status_text.as_str(), p.text_secondary)
                            } else if self.last_error {
                                (self.export_log.as_str(), p.status_err)
                            } else {
                                (self.export_log.as_str(), p.accent)
                            };
                            Frame::new()
                                .fill(p.bg_app)
                                .corner_radius(CornerRadius::same(RADIUS_SM))
                                .inner_margin(Margin::symmetric(8, 6))
                                .show(ui, |ui| {
                                    ui.set_min_width((inner_w - 16.0).max(120.0));
                                    ui.add(
                                        egui::Label::new(RichText::new(msg).size(11.5).color(col))
                                            .wrap(),
                                    );
                                });
                        }
                    });
            })
            .response;

        if !opened_this_frame
            && !ctx.memory(|m| m.any_popup_open())
            && ctx.input(|i| i.pointer.any_click())
            && let Some(ptr) = ctx.pointer_interact_pos()
            && !area_resp.rect.contains(ptr)
        {
            close_now = true;
        }

        if reset_filters {
            self.chat_export_date_preset = ChatDatePreset::All;
            self.chat_export_start_date.clear();
            self.chat_export_end_date.clear();
            self.chat_export_type = ChatTypeFilter::All;
            self.chat_export_member = None;
            self.chat_export_keyword.clear();
            self.chat_export_member_picker_open = false;
            self.chat_export_member_picker_query.clear();
        }
        if let Some(fmt) = export_fmt_clicked {
            self.trigger_single_chat_export(fmt);
        } else if go_batch_tab {
            self.chat_export_open = false;
            self.tab = NavTab::Export;
        } else if close_now {
            self.chat_export_open = false;
        }
    }

    fn ui_global_search_dropdown(&mut self, ctx: &egui::Context, anchor: Option<Rect>) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.global_search_open = false;
            return;
        }

        let p = theme::palette();
        let screen = ctx.screen_rect();
        let left_x = anchor
            .map(|r| r.left())
            .unwrap_or(208.0)
            .max(12.0);
        let drop_w = 520.0_f32.min((screen.right() - left_x - 16.0).max(300.0));
        let pos = pos2(
            left_x.min(screen.right() - drop_w - 12.0).max(12.0),
            anchor.map(|r| r.bottom() + 6.0).unwrap_or(92.0),
        );
        let max_h = (screen.bottom() - pos.y - 16.0).max(340.0);

        let mut pick_contact: Option<(String, String)> = None;
        let mut pick_msg_jump: Option<(String, String, JumpTarget)> = None;
        let mut close_now = false;
        let mut trigger_now = false;
        let mut clear_now = false;

        let area_resp = egui::Area::new(egui::Id::new("folio_global_search_dropdown"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.bg_surface)
                    .corner_radius(CornerRadius::same(RADIUS_LG))
                    .stroke(Stroke::new(1.0_f32, p.border_hairline))
                    .shadow(egui::Shadow {
                        offset: [0, 10],
                        blur: 28,
                        spread: 0,
                        color: Color32::from_black_alpha(p.shadow_alpha),
                    })
                    .inner_margin(Margin::same(16))
                    .show(ui, |ui| {
                        let inner_w = drop_w - 32.0;
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);

                        // Header bar
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("全局搜索")
                                    .size(13.5)
                                    .strong()
                                    .color(p.text_primary),
                            );
                            ui.label(
                                RichText::new("联系人 · 群聊 · 全部聊天记录 (Ctrl+K)")
                                    .size(11.5)
                                    .color(p.text_muted),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Label::new(
                                                RichText::new("关闭 (Esc)")
                                                    .size(11.5)
                                                    .color(p.text_muted),
                                            )
                                            .selectable(false).sense(Sense::click()),
                                        ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        close_now = true;
                                    }
                                    if !self.global_search_query.trim().is_empty() {
                                        if ui
                                            .add(
                                                egui::Label::new(
                                                    RichText::new("清空")
                                                        .size(11.5)
                                                        .color(p.text_muted),
                                                )
                                                .selectable(false).sense(Sense::click()),
                                            ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            clear_now = true;
                                        }
                                        if ui
                                            .add(
                                                egui::Label::new(
                                                    RichText::new("搜全部消息")
                                                        .size(11.5)
                                                        .color(p.accent),
                                                )
                                                .selectable(false).sense(Sense::click()),
                                            ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            trigger_now = true;
                                        }
                                    }
                                },
                            );
                        });
                        ui.add_space(8.0);

                        // Scope tabs: All / Direct Only / Groups Only
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for (sc, lbl) in GlobalSearchScope::ALL {
                                if filter_pill(ui, lbl, self.global_search_scope == sc) {
                                    self.global_search_scope = sc;
                                }
                            }
                        });
                        ui.add_space(8.0);

                        let q = self.global_search_query.trim().to_lowercase();
                        if q.is_empty() {
                            ui.label(
                                RichText::new(
                                    "输入关键词即可全局模糊匹配联系人、群聊与全部历史聊天记录（私聊与群聊分区展示）",
                                )
                                .size(12.5)
                                .color(p.text_muted),
                            );
                            return;
                        }

                        // Partition matching contacts cleanly into Personal Contacts vs Group Chats
                        let mut matched_direct_contacts: Vec<usize> = Vec::new();
                        let mut matched_group_contacts: Vec<usize> = Vec::new();
                        for (i, c) in self.contacts.iter().enumerate() {
                            let preview = self
                                .session_summaries
                                .get(&c.wxid)
                                .map(|s| s.as_str())
                                .unwrap_or("");
                            let hay = format!(
                                "{} {} {} {} {} {}",
                                c.remark,
                                c.nickname,
                                c.alias,
                                c.wxid,
                                c.label_name(),
                                preview
                            )
                            .to_lowercase();
                            if fuzzy_contains(&hay, &q) {
                                if c.is_chatroom() {
                                    if matched_group_contacts.len() < 20 {
                                        matched_group_contacts.push(i);
                                    }
                                } else if matched_direct_contacts.len() < 20 {
                                    matched_direct_contacts.push(i);
                                }
                            }
                        }

                        // Partition global message hits cleanly into Personal (Direct) vs Group Chat records
                        let direct_msgs: Vec<usize> = self
                            .global_search_hits
                            .iter()
                            .enumerate()
                            .rev()
                            .filter(|(_, m)| !m.talker_id.ends_with("@chatroom"))
                            .take(80)
                            .map(|(i, _)| i)
                            .collect();
                        let group_msgs: Vec<usize> = self
                            .global_search_hits
                            .iter()
                            .enumerate()
                            .rev()
                            .filter(|(_, m)| m.talker_id.ends_with("@chatroom"))
                            .take(80)
                            .map(|(i, _)| i)
                            .collect();

                        let show_direct = self.global_search_scope != GlobalSearchScope::Groups;
                        let show_groups = self.global_search_scope != GlobalSearchScope::Direct;

                        let scroll_h = (max_h - 98.0).max(240.0);
                        ScrollArea::vertical()
                            .id_salt("global_dropdown_scroll")
                            .min_scrolled_height(scroll_h)
                            .max_height(scroll_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let row_w = (inner_w - 10.0).max(200.0);
                                ui.set_min_width(row_w);
                                let my_wxid = self.config.my_wxid.clone();

                                // 1. Personal Contacts
                                if show_direct && !matched_direct_contacts.is_empty() {
                                    global_section_header(
                                        ui,
                                        row_w,
                                        "联系人",
                                        matched_direct_contacts.len(),
                                    );
                                    for idx in &matched_direct_contacts {
                                        let c = &self.contacts[*idx];
                                        let ts = self
                                            .session_times
                                            .get(&c.wxid)
                                            .copied()
                                            .unwrap_or(0);
                                        let preview = self
                                            .session_summaries
                                            .get(&c.wxid)
                                            .map(|s| s.as_str())
                                            .unwrap_or("");
                                        let av = self
                                            .image_cache
                                            .get_avatar(&c.wxid, self.db.as_ref())
                                            .map(|t| t.id());
                                        if contact_row(
                                            ui, row_w, c, false, av, ts, preview, false, &q,
                                        ) {
                                            pick_contact = Some((
                                                c.wxid.clone(),
                                                c.display_name().to_string(),
                                            ));
                                        }
                                    }
                                    ui.add_space(10.0);
                                }

                                // 2. Group Chats
                                if show_groups && !matched_group_contacts.is_empty() {
                                    global_section_header(
                                        ui,
                                        row_w,
                                        "群聊",
                                        matched_group_contacts.len(),
                                    );
                                    for idx in &matched_group_contacts {
                                        let c = &self.contacts[*idx];
                                        let ts = self
                                            .session_times
                                            .get(&c.wxid)
                                            .copied()
                                            .unwrap_or(0);
                                        let preview = self
                                            .session_summaries
                                            .get(&c.wxid)
                                            .map(|s| s.as_str())
                                            .unwrap_or("");
                                        let av = self
                                            .image_cache
                                            .get_avatar(&c.wxid, self.db.as_ref())
                                            .map(|t| t.id());
                                        if contact_row(
                                            ui, row_w, c, false, av, ts, preview, false, &q,
                                        ) {
                                            pick_contact = Some((
                                                c.wxid.clone(),
                                                c.display_name().to_string(),
                                            ));
                                        }
                                    }
                                    ui.add_space(10.0);
                                }

                                // 3. Personal (1-on-1) Message Records
                                if show_direct {
                                    let title = if self.global_search_loading {
                                        "私聊消息记录 · 检索中…"
                                    } else {
                                        "私聊消息记录"
                                    };
                                    global_section_header(ui, row_w, title, direct_msgs.len());
                                    if direct_msgs.is_empty() && !self.global_search_loading {
                                        let hint = if self.global_search_last_dispatched
                                            != self.global_search_query.trim()
                                        {
                                            "按 Enter 或点右上角「搜全部消息」检索"
                                        } else {
                                            "无匹配的私聊记录"
                                        };
                                        ui.label(
                                            RichText::new(hint).size(11.5).color(p.text_muted),
                                        );
                                    } else {
                                        for idx in &direct_msgs {
                                            let m = &self.global_search_hits[*idx];
                                            let talker_name = self
                                                .contacts
                                                .iter()
                                                .find(|c| c.wxid == m.talker_id)
                                                .map(|c| c.display_name().to_string())
                                                .unwrap_or_else(|| m.display_name.clone());
                                            let snippet = format_search_snippet(m, &q);
                                            if dropdown_msg_row(
                                                ui,
                                                row_w,
                                                &talker_name,
                                                &m.str_time,
                                                &snippet,
                                                false,
                                                None,
                                                &m.display_name,
                                                m.is_sender,
                                                &q,
                                            ) {
                                                pick_msg_jump = Some((
                                                    m.talker_id.clone(),
                                                    talker_name,
                                                    JumpTarget::from_message(m),
                                                ));
                                            }
                                            ui.add_space(2.0);
                                        }
                                    }
                                    ui.add_space(12.0);
                                }

                                // 4. Group Chat Message Records: Group Avatar + Group Name on top, Sender + auto-centered highlighted match below
                                if show_groups {
                                    let title = if self.global_search_loading {
                                        "群聊消息记录 · 检索中…"
                                    } else {
                                        "群聊消息记录"
                                    };
                                    global_section_header(ui, row_w, title, group_msgs.len());
                                    if group_msgs.is_empty() && !self.global_search_loading {
                                        let hint = if self.global_search_last_dispatched
                                            != self.global_search_query.trim()
                                        {
                                            "按 Enter 或点右上角「搜全部消息」检索"
                                        } else {
                                            "无匹配的群聊记录"
                                        };
                                        ui.label(
                                            RichText::new(hint).size(11.5).color(p.text_muted),
                                        );
                                    } else {
                                        let _ = &my_wxid;
                                        for idx in &group_msgs {
                                            let m = &self.global_search_hits[*idx];
                                            let group_name = self
                                                .contacts
                                                .iter()
                                                .find(|c| c.wxid == m.talker_id)
                                                .map(|c| c.display_name().to_string())
                                                .unwrap_or_else(|| "群聊".to_string());
                                            let group_av = self
                                                .image_cache
                                                .get_avatar(&m.talker_id, self.db.as_ref())
                                                .map(|t| t.id());
                                            let body_snippet = format_search_snippet(m, &q);
                                            let detail_line = if m.display_name.is_empty() {
                                                body_snippet
                                            } else {
                                                format!("{}: {body_snippet}", m.display_name)
                                            };
                                            if dropdown_msg_row(
                                                ui,
                                                row_w,
                                                &group_name,
                                                &m.str_time,
                                                &detail_line,
                                                true,
                                                group_av,
                                                &group_name,
                                                false,
                                                &q,
                                            ) {
                                                pick_msg_jump = Some((
                                                    m.talker_id.clone(),
                                                    group_name,
                                                    JumpTarget::from_message(m),
                                                ));
                                            }
                                            ui.add_space(2.0);
                                        }
                                    }
                                }
                            });
                    });
            })
            .response;

        if ctx.input(|i| i.pointer.any_click())
            && !ctx.memory(|m| m.any_popup_open())
            && let Some(ptr) = ctx.pointer_interact_pos()
        {
            let in_anchor = anchor.is_some_and(|r| r.expand(4.0).contains(ptr));
            let in_drop = area_resp.rect.contains(ptr);
            if !in_anchor && !in_drop {
                close_now = true;
            }
        }

        if clear_now {
            self.global_search_query.clear();
            self.global_search_hits.clear();
            self.global_search_last_dispatched.clear();
            self.global_search_loading = false;
        } else if trigger_now {
            self.trigger_global_search();
        }
        if let Some((wxid, name, target)) = pick_msg_jump {
            self.global_search_open = false;
            self.load_messages_around(wxid, name, target);
        } else if let Some((wxid, name)) = pick_contact {
            self.global_search_open = false;
            self.load_messages_for(wxid, name);
        } else if close_now {
            self.global_search_open = false;
        }
    }

    fn ui_chat_search_dropdown(
        &mut self,
        ctx: &egui::Context,
        chat_rect: Option<Rect>,
        opened_this_frame: bool,
    ) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.chat_search_open = false;
            return;
        }

        let p = theme::palette();
        let screen = ctx.screen_rect();
        let host = chat_rect.unwrap_or(screen);
        let drop_w = (host.width() - 32.0).clamp(320.0, 580.0);
        let pos = pos2(
            (host.right() - drop_w - 16.0).max(host.left() + 12.0),
            host.top() + 62.0,
        );
        let max_h = (screen.bottom() - pos.y - 16.0).max(340.0);

        let mut close_now = false;
        let mut trigger_now = false;
        let mut clear_now = false;
        let is_group = self.is_selected_chatroom();
        let my_wxid = self.config.my_wxid.clone();
        let res_dir = self.config.resources_dir.clone();

        // Build searchable member list for chatrooms
        let member_options = if is_group {
            self.build_group_member_options()
        } else {
            Vec::new()
        };
        let wx_dir = self.config.wx_dir.clone();
        let xor_hint = (self.config.xor_key != 0).then_some(self.config.xor_key);
        let mut open_lb_from_search: Option<PathBuf> = None;
        let mut toggle_voice_from_search: Option<(i64, bool)> = None;
        let mut jump_to_hit: Option<JumpTarget> = None;

        let area_resp = egui::Area::new(egui::Id::new("folio_chat_search_dropdown"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.bg_surface)
                    .corner_radius(CornerRadius::same(RADIUS_LG))
                    .stroke(Stroke::new(1.0_f32, p.border_hairline))
                    .shadow(egui::Shadow {
                        offset: [0, 10],
                        blur: 28,
                        spread: 0,
                        color: Color32::from_black_alpha(p.shadow_alpha),
                    })
                    .inner_margin(Margin::same(16))
                    .show(ui, |ui| {
                        let inner_w = drop_w - 32.0;
                        ui.set_min_width(inner_w);
                        ui.set_max_width(inner_w);

                        // Header bar
                        ui.horizontal(|ui| {
                            let scope_label = if self.selected_name.is_empty() {
                                "当前会话搜索".to_string()
                            } else {
                                format!("在「{}」中搜索", self.selected_name)
                            };
                            ui.label(
                                RichText::new(scope_label)
                                    .size(13.5)
                                    .strong()
                                    .color(p.text_primary),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Label::new(
                                                RichText::new("关闭 (Esc)")
                                                    .size(11.5)
                                                    .color(p.text_muted),
                                            )
                                            .selectable(false).sense(Sense::click()),
                                        ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        close_now = true;
                                    }
                                    if (!self.chat_search_query.trim().is_empty()
                                        || self.has_active_chat_filters())
                                        && ui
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
                                        clear_now = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(10.0);

                        // Dedicated in-chat search input row
                        ui.horizontal(|ui| {
                            let input_w = (inner_w - 82.0).max(140.0);
                            let resp = styled_input(
                                ui,
                                &mut self.chat_search_query,
                                "输入关键词搜索，或直接按日期 / 成员 / 类型筛选…",
                                input_w,
                                false,
                            );
                            if self.chat_search_focus {
                                resp.request_focus();
                                self.chat_search_focus = false;
                            }
                            if resp.changed() {
                                let trimmed = self.chat_search_query.trim().to_string();
                                if trimmed.is_empty() && !self.has_active_chat_filters() {
                                    self.chat_search_hits.clear();
                                    self.chat_search_last_dispatched.clear();
                                } else if trimmed.chars().count() >= 2 || trimmed.is_empty() {
                                    trigger_now = true;
                                }
                            }
                            if resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                trigger_now = true;
                            }
                            if secondary_button(ui, "搜索").clicked() {
                                trigger_now = true;
                            }
                        });
                        ui.add_space(8.0);

                        // Filter Panel: Date presets + Custom Date + Group Member + Message Type
                        // Works BOTH before search (browse filtered messages) AND after search!
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                            ui.label(RichText::new("日期").size(11.5).color(p.text_muted));
                            for (preset, lbl) in ChatDatePreset::ALL {
                                let active = self.chat_search_date_preset == preset;
                                if filter_pill(ui, lbl, active) {
                                    self.chat_search_date_preset = preset;
                                    if preset != ChatDatePreset::Custom {
                                        trigger_now = true;
                                    }
                                }
                            }
                        });

                        if self.chat_search_date_preset == ChatDatePreset::Custom {
                            let today = Local::now().date_naive();
                            let default_start = today - chrono::Duration::days(30);
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                                ui.spacing_mut().interact_size.y = 28.0;
                                ui.label(RichText::new("从").size(11.5).color(p.text_muted));
                                if numeric_date_picker(
                                    ui,
                                    "chat_search_start_ymd",
                                    &mut self.chat_search_start_date,
                                    default_start,
                                ) {
                                    trigger_now = true;
                                }
                                ui.label(RichText::new("至").size(11.5).color(p.text_muted));
                                if numeric_date_picker(
                                    ui,
                                    "chat_search_end_ymd",
                                    &mut self.chat_search_end_date,
                                    today,
                                ) {
                                    trigger_now = true;
                                }
                                if compact_button(ui, "应用").clicked() {
                                    trigger_now = true;
                                }
                            });
                        }

                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                            ui.label(RichText::new("类型").size(11.5).color(p.text_muted));
                            for (tf, lbl) in ChatTypeFilter::ALL {
                                let active = self.chat_search_type == tf;
                                if filter_pill(ui, lbl, active) {
                                    self.chat_search_type = tf;
                                    trigger_now = true;
                                }
                            }
                        });

                        if is_group {
                            ui.add_space(6.0);
                            if render_member_picker(
                                ui,
                                "chat_search_member_picker",
                                inner_w,
                                &member_options,
                                &my_wxid,
                                self.db.as_ref(),
                                &mut self.image_cache,
                                &mut self.chat_search_member,
                                &mut self.chat_member_picker_open,
                                &mut self.chat_member_picker_query,
                            ) {
                                trigger_now = true;
                            }
                        } else if let Some(sel_wxid) = self.selected_wxid.clone() {
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                ui.label(RichText::new("发言").size(11.5).color(p.text_muted));
                                let cur = self.chat_search_member.clone();
                                if filter_pill(ui, "全部", cur.is_none()) {
                                    self.chat_search_member = None;
                                    trigger_now = true;
                                }
                                if filter_pill(ui, "仅我发出", cur.as_deref() == Some("me")) {
                                    self.chat_search_member = Some("me".to_string());
                                    trigger_now = true;
                                }
                                let peer_lbl = format!(
                                    "仅「{}」",
                                    cards::truncate_chars(&self.selected_name, 8)
                                );
                                let is_peer = cur.as_deref().is_some_and(|m| m != "me");
                                if filter_pill(ui, &peer_lbl, is_peer) {
                                    self.chat_search_member = Some(sel_wxid);
                                    trigger_now = true;
                                }
                            });
                        }

                        ui.add_space(10.0);

                        if self.selected_wxid.is_none() {
                            ui.label(
                                RichText::new("请先在左侧选择一位联系人或群聊")
                                    .size(12.5)
                                    .color(p.text_muted),
                            );
                            return;
                        }

                        if self.chat_search_query.trim().is_empty()
                            && !self.has_active_chat_filters()
                        {
                            ui.label(
                                RichText::new("输入关键词，或选择上方的日期 / 类型 / 群成员条件即可开始检索")
                                    .size(12.0)
                                    .color(p.text_muted),
                            );
                            return;
                        }

                        let header_txt = if self.chat_search_loading {
                            "正在当前会话中检索…".to_string()
                        } else {
                            format!("命中 {} 条聊天记录", self.chat_search_hits.len())
                        };
                        ui.label(RichText::new(header_txt).size(11.5).color(p.text_muted));
                        ui.add_space(6.0);

                        let filter_overhead = if is_group { 222.0 } else { 184.0 }
                            + if self.chat_search_date_preset == ChatDatePreset::Custom {
                                40.0
                            } else {
                                0.0
                            }
                            + if self.chat_member_picker_open {
                                210.0
                            } else {
                                0.0
                            };
                        let scroll_h = (max_h - filter_overhead).max(160.0);
                        ScrollArea::vertical()
                            .id_salt("chat_dropdown_scroll")
                            .min_scrolled_height(scroll_h)
                            .max_height(scroll_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let card_w = (inner_w - 10.0).max(200.0);
                                ui.set_min_width(card_w);

                                if self.chat_search_hits.is_empty() && !self.chat_search_loading {
                                    let hint = if self.chat_search_last_dispatched
                                        != self.chat_search_query.trim()
                                    {
                                        "按 Enter 或点击「搜索」检索本会话消息"
                                    } else {
                                        "当前条件下未找到匹配消息"
                                    };
                                    ui.label(RichText::new(hint).size(12.5).color(p.text_muted));
                                } else {
                                    for m in self.chat_search_hits.iter().rev().take(200) {
                                        let av_tex = if is_group {
                                            let av_wxid = if m.is_sender {
                                                my_wxid.as_str()
                                            } else {
                                                m.sender_id.as_str()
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
                                        let chat_hl = self.chat_search_query.trim().to_string();
                                        let v_state = self.voice_player.state_for(m.server_id);
                                        let (act, want_jump) = chat_search_hit_card(
                                            ui,
                                            card_w,
                                            m,
                                            is_group,
                                            av_tex,
                                            &wx_dir,
                                            &res_dir,
                                            xor_hint,
                                            &mut self.image_cache,
                                            &mut self.expanded_merged_ids,
                                            self.db.as_ref(),
                                            &v_state,
                                            &chat_hl,
                                        );
                                        if act.open_lightbox.is_some() {
                                            open_lb_from_search = act.open_lightbox;
                                        }
                                        if act.toggle_voice.is_some() {
                                            toggle_voice_from_search = act.toggle_voice;
                                        }
                                        if want_jump {
                                            jump_to_hit = Some(JumpTarget::from_message(m));
                                        }
                                        ui.add_space(6.0);
                                    }
                                }
                            });
                    });
            })
            .response;

        if let Some(lb) = open_lb_from_search {
            self.open_lightbox(lb);
        }
        if let Some((sid, is_open_im)) = toggle_voice_from_search {
            self.voice_player
                .toggle(sid, is_open_im, self.db.as_ref(), &res_dir);
        }
        if let Some(target) = jump_to_hit
            && let Some(wxid) = self.selected_wxid.clone()
        {
            let name = self.selected_name.clone();
            self.chat_search_open = false;
            self.load_messages_around(wxid, name, target);
            return;
        }

        if !opened_this_frame
            && !ctx.memory(|m| m.any_popup_open())
            && ctx.input(|i| i.pointer.any_click())
            && let Some(ptr) = ctx.pointer_interact_pos()
            && !area_resp.rect.contains(ptr)
        {
            close_now = true;
        }

        if clear_now {
            self.chat_search_query.clear();
            self.chat_search_date_preset = ChatDatePreset::All;
            self.chat_search_start_date.clear();
            self.chat_search_end_date.clear();
            self.chat_search_member = None;
            self.chat_search_type = ChatTypeFilter::All;
            self.chat_search_hits.clear();
            self.chat_search_last_dispatched.clear();
            self.chat_search_loading = false;
        } else if trigger_now {
            self.trigger_chat_search();
        }
        if close_now {
            self.chat_search_open = false;
        }
    }
}

/// Compact clickable accordion row for the single-chat export dropdown.
fn export_accordion_header(
    ui: &mut egui::Ui,
    width: f32,
    title: &str,
    summary: &str,
    highlighted: bool,
    expanded: bool,
) -> bool {
    let p = theme::palette();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let bg = if expanded {
        p.accent_soft
    } else if resp.hovered() {
        p.bg_subtle
    } else {
        p.bg_app
    };
    let border = if expanded {
        Stroke::new(1.0_f32, p.accent)
    } else {
        Stroke::new(1.0_f32, p.border_hairline)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
    ui.painter()
        .rect_stroke(rect, CornerRadius::same(RADIUS_MD), border, StrokeKind::Inside);

    ui.painter().text(
        pos2(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(12.0),
        if expanded { p.accent } else { p.text_primary },
    );

    let sum_clip = Rect::from_min_max(
        pos2(rect.left() + 72.0, rect.top() + 2.0),
        pos2(rect.right() - 24.0, rect.bottom() - 2.0),
    );
    ui.painter().with_clip_rect(sum_clip).text(
        pos2(sum_clip.right(), rect.center().y),
        Align2::RIGHT_CENTER,
        summary,
        FontId::proportional(11.5),
        if highlighted || expanded {
            p.accent
        } else {
            p.text_muted
        },
    );

    paint_chevron(
        ui.painter(),
        pos2(rect.right() - 12.0, rect.center().y),
        expanded,
        if expanded { p.accent } else { p.text_muted },
    );
    resp.clicked()
}

/// Compact 2-column format tile for one-click export inside the single-chat dropdown.
fn export_format_tile(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    fmt: ExportFormatChoice,
    enabled: bool,
) -> bool {
    let p = theme::palette();
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let bg = if enabled && resp.hovered() {
        p.accent_soft
    } else {
        p.bg_app
    };
    let border = if enabled && resp.hovered() {
        Stroke::new(1.0_f32, p.accent)
    } else {
        Stroke::new(1.0_f32, p.border_hairline)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
    ui.painter()
        .rect_stroke(rect, CornerRadius::same(RADIUS_MD), border, StrokeKind::Inside);

    let badge_r = Rect::from_min_size(
        pos2(rect.left() + 8.0, rect.center().y - 9.0),
        Vec2::new(38.0, 18.0),
    );
    ui.painter().rect_filled(
        badge_r,
        CornerRadius::same(4),
        if enabled && resp.hovered() {
            p.accent
        } else {
            p.bg_surface
        },
    );
    ui.painter().text(
        badge_r.center(),
        Align2::CENTER_CENTER,
        fmt.badge(),
        FontId::monospace(9.5),
        if !enabled {
            p.text_muted
        } else if resp.hovered() {
            Color32::WHITE
        } else {
            p.accent
        },
    );

    let (title, desc) = match fmt {
        ExportFormatChoice::Html => ("HTML 网页", "气泡与图文"),
        ExportFormatChoice::Pdf => ("PDF 文档", "打印存档"),
        ExportFormatChoice::Docx => ("Word 文档", "可编辑整理"),
        ExportFormatChoice::Xlsx => ("Excel 表格", "多列分析"),
        ExportFormatChoice::Csv => ("CSV 表格", "支持重导入"),
        ExportFormatChoice::Markdown => ("Markdown", "按日笔记"),
        ExportFormatChoice::Json => ("JSON 数据", "完整重导入"),
        ExportFormatChoice::Txt => ("TXT 文本", "轻量纯文本"),
    };
    let text_x = badge_r.right() + 7.0;
    let text_clip = Rect::from_min_max(
        pos2(text_x, rect.top() + 3.0),
        pos2(rect.right() - 6.0, rect.bottom() - 3.0),
    );
    let painter = ui.painter().with_clip_rect(text_clip);
    painter.text(
        pos2(text_x, rect.top() + 14.5),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(12.0),
        if enabled { p.text_primary } else { p.text_muted },
    );
    painter.text(
        pos2(text_x, rect.bottom() - 12.0),
        Align2::LEFT_CENTER,
        desc,
        FontId::proportional(10.0),
        p.text_muted,
    );

    enabled && resp.clicked()
}
