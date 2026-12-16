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
    pub(crate) fn ui_export_tab(&mut self, ctx: &egui::Context) {
        let p = theme::palette();
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg_app).inner_margin(Margin::same(0)))
            .show(ctx, |ui| {
                let page_w = (ui.available_width() - 56.0).clamp(320.0, 920.0);
                let input_w = form_input_width(page_w, true);
                let plain_input_w = form_input_width(page_w, false);

                let mut open_imported_chat: Option<(String, String)> = None;
                let mut remove_imported_wxid: Option<String> = None;
                let mut go_chat_tab = false;

                ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                    Frame::new().inner_margin(Margin::same(28)).show(ui, |ui| {
                        ui.label(
                            RichText::new("备份与导入")
                                .size(20.0)
                                .strong()
                                .color(p.text_primary),
                        );
                        ui.label(
                            RichText::new(
                                "全部联系人批量导出备份，以及单个或批量本地会话归档的导入与管理",
                            )
                            .size(13.0)
                            .color(p.text_muted),
                        );
                        ui.add_space(20.0);

                        // ── Card 1: Full-Contacts Backup (Export) ──
                        fixed_card(ui, page_w, |ui| {
                            let db_contact_count = self
                                .contacts
                                .iter()
                                .filter(|c| !c.wxid.starts_with("imported::"))
                                .count();
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("全部联系人备份")
                                        .size(15.5)
                                        .strong()
                                        .color(p.text_primary),
                                );
                                ui.add_space(4.0);
                                let badge_r = Frame::new()
                                    .fill(p.accent_soft)
                                    .corner_radius(CornerRadius::same(RADIUS_SM))
                                    .inner_margin(Margin::symmetric(8, 2))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new("全量导出")
                                                .size(11.0)
                                                .strong()
                                                .color(p.accent),
                                        );
                                    });
                                let _ = badge_r;
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let (dot_col, status_txt) = if self.db.is_some() {
                                            (
                                                p.accent,
                                                format!("已连接数据库 · {db_contact_count} 个会话"),
                                            )
                                        } else {
                                            (p.text_muted, "未连接微信数据库".to_string())
                                        };
                                        ui.label(
                                            RichText::new(status_txt).size(11.5).color(dot_col),
                                        );
                                    },
                                );
                            });
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.label(
                                    RichText::new(
                                        "此处仅执行全部联系人批量备份；单个会话的按日期/类型筛选导出请在「会话记录」顶部使用「导出」管理。",
                                    )
                                    .size(12.0)
                                    .color(p.text_muted),
                                );
                                if ui
                                    .add(
                                        egui::Label::new(
                                            RichText::new("前往会话记录 →")
                                                .size(12.0)
                                                .color(p.accent),
                                        )
                                        .selectable(false).sense(Sense::click()),
                                    ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    go_chat_tab = true;
                                }
                            });
                            ui.add_space(14.0);

                            // Format selector card grid (4 columns x 2 rows)
                            ui.label(
                                RichText::new("选择归档格式")
                                    .size(12.5)
                                    .strong()
                                    .color(p.text_secondary),
                            );
                            ui.add_space(8.0);
                            let inner_w = (page_w - 40.0).max(240.0);
                            let cols = if inner_w >= 620.0 { 4 } else { 2 };
                            let gap = 8.0_f32;
                            let tile_w =
                                ((inner_w - gap * (cols as f32 - 1.0)) / cols as f32).floor();
                            let tile_h = 56.0_f32;

                            for chunk in ExportFormatChoice::ALL.chunks(cols) {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;
                                    for &fmt in chunk {
                                        let active = self.export_format == fmt;
                                        let (rect, resp) = ui.allocate_exact_size(
                                            Vec2::new(tile_w, tile_h),
                                            Sense::click(),
                                        );
                                        if resp.hovered() {
                                            ui.ctx()
                                                .set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        let bg = if active {
                                            p.accent_soft
                                        } else if resp.hovered() {
                                            p.bg_subtle
                                        } else {
                                            p.bg_app
                                        };
                                        let stroke = if active {
                                            Stroke::new(1.2_f32, p.accent)
                                        } else if resp.hovered() {
                                            Stroke::new(1.0_f32, p.border_strong)
                                        } else {
                                            Stroke::new(1.0_f32, p.border_hairline)
                                        };
                                        ui.painter().rect_filled(
                                            rect,
                                            CornerRadius::same(RADIUS_MD),
                                            bg,
                                        );
                                        ui.painter().rect_stroke(
                                            rect,
                                            CornerRadius::same(RADIUS_MD),
                                            stroke,
                                            StrokeKind::Inside,
                                        );

                                        let badge_r = Rect::from_min_size(
                                            pos2(rect.left() + 10.0, rect.top() + 9.0),
                                            Vec2::new(40.0, 18.0),
                                        );
                                        ui.painter().rect_filled(
                                            badge_r,
                                            CornerRadius::same(4),
                                            if active { p.accent } else { p.bg_surface },
                                        );
                                        ui.painter().text(
                                            badge_r.center(),
                                            Align2::CENTER_CENTER,
                                            fmt.badge(),
                                            FontId::monospace(10.0),
                                            if active { Color32::WHITE } else { p.accent },
                                        );

                                        let (title, desc) = match fmt {
                                            ExportFormatChoice::Html => ("HTML 网页", "还原聊天气泡"),
                                            ExportFormatChoice::Pdf => ("PDF 文档", "适合打印存档"),
                                            ExportFormatChoice::Docx => ("Word 文档", "便于编辑整理"),
                                            ExportFormatChoice::Xlsx => ("Excel 表格", "多列数据分析"),
                                            ExportFormatChoice::Csv => ("CSV 表格", "通用 · 支持重导入"),
                                            ExportFormatChoice::Markdown => ("Markdown", "按日分节笔记"),
                                            ExportFormatChoice::Json => ("JSON 数据", "完整 · 支持重导入"),
                                            ExportFormatChoice::Txt => ("TXT 文本", "轻量纯文本"),
                                        };
                                        ui.painter().text(
                                            pos2(badge_r.right() + 8.0, badge_r.center().y),
                                            Align2::LEFT_CENTER,
                                            title,
                                            FontId::proportional(12.5),
                                            if active { p.accent } else { p.text_primary },
                                        );
                                        ui.painter().text(
                                            pos2(rect.left() + 10.0, rect.bottom() - 13.0),
                                            Align2::LEFT_CENTER,
                                            desc,
                                            FontId::proportional(11.0),
                                            p.text_muted,
                                        );

                                        if resp.clicked() {
                                            self.export_format = fmt;
                                        }
                                    }
                                });
                                ui.add_space(gap);
                            }

                            ui.add_space(6.0);

                            // Media export options (active for multimedia formats; info note for plain text/table formats)
                            ui.label(
                                RichText::new("媒体文件选项")
                                    .size(12.5)
                                    .strong()
                                    .color(p.text_secondary),
                            );
                            ui.add_space(6.0);
                            if self.export_format.supports_media() {
                                Frame::new()
                                    .fill(p.bg_app)
                                    .corner_radius(CornerRadius::same(RADIUS_MD))
                                    .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                    .inner_margin(Margin::same(12))
                                    .show(ui, |ui| {
                                        ui.set_min_width((inner_w - 24.0).max(200.0));
                                        let all_on = self.export_media.is_all_enabled();
                                        let none_on = self.export_media.is_none_enabled();
                                        let custom_on = !all_on && !none_on;

                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                            if filter_pill(ui, "保留全部媒体", all_on) {
                                                self.export_media.set_all(true);
                                            }
                                            if filter_pill(ui, "仅保留占位符", none_on) {
                                                self.export_media.set_all(false);
                                            }
                                            if custom_on {
                                                let _ = filter_pill(ui, "自定义选择", true);
                                            }
                                        });
                                        ui.add_space(8.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing = Vec2::new(12.0, 6.0);
                                            ui.checkbox(&mut self.export_media.images, "图片");
                                            ui.checkbox(&mut self.export_media.videos, "视频");
                                            ui.checkbox(&mut self.export_media.audio, "语音");
                                            ui.checkbox(&mut self.export_media.files, "文件");
                                            ui.checkbox(&mut self.export_media.emojis, "表情");
                                        });
                                        ui.add_space(6.0);
                                        ui.label(
                                            RichText::new(
                                                "勾选的媒体将自动解码并输出至同级 _media 目录；未勾选的类型以文本占位符（如 [图片]、[视频]）替代。",
                                            )
                                            .size(11.5)
                                            .color(p.text_muted),
                                        );
                                    });
                            } else {
                                Frame::new()
                                    .fill(p.bg_app)
                                    .corner_radius(CornerRadius::same(RADIUS_MD))
                                    .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                    .inner_margin(Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        ui.set_min_width((inner_w - 24.0).max(200.0));
                                        ui.label(
                                            RichText::new(format!(
                                                "{} 格式仅导出文本占位符（如 [图片]、[视频]），不附带媒体文件。",
                                                self.export_format.badge()
                                            ))
                                            .size(11.5)
                                            .color(p.text_muted),
                                        );
                                    });
                            }

                            ui.add_space(12.0);
                            folder_row(ui, "输出目录", &mut self.config.output_dir, input_w);
                            ui.add_space(14.0);

                            ui.horizontal_wrapped(|ui| {
                                let can_export = self.db.is_some() && !self.busy;
                                if primary_button(ui, "开始全部联系人备份", can_export).clicked()
                                {
                                    self.trigger_export();
                                }
                                if secondary_button(ui, "打开输出目录").clicked() {
                                    let _ = std::fs::create_dir_all(&self.config.output_dir);
                                    #[cfg(windows)]
                                    let _ = std::process::Command::new("explorer")
                                        .arg(&self.config.output_dir)
                                        .spawn();
                                }
                            });

                            if let Some(ref prog) = self.export_progress.clone() {
                                ui.add_space(12.0);
                                if export_progress_bar(ui, prog, inner_w, self.export_cancel.is_some())
                                    && let Some(ref flag) = self.export_cancel
                                {
                                    flag.store(true, std::sync::atomic::Ordering::Relaxed);
                                    self.status_text = "正在取消导出…".to_string();
                                }
                            }
                        });

                        ui.add_space(16.0);

                        // ── Card 2: Import Local Archive (Single Session / Folder) ──
                        fixed_card(ui, page_w, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("导入会话归档")
                                        .size(15.5)
                                        .strong()
                                        .color(p.text_primary),
                                );
                                ui.add_space(4.0);
                                Frame::new()
                                    .fill(p.bg_subtle)
                                    .corner_radius(CornerRadius::same(RADIUS_SM))
                                    .inner_margin(Margin::symmetric(8, 2))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new("支持 JSON / CSV / XLSX / MD / TXT")
                                                .size(11.0)
                                                .color(p.text_secondary),
                                        );
                                    });
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "支持混合格式多选或递归扫描整个导出目录（同名多格式自动按 JSON > CSV > XLSX > MD > TXT 优先级去重）；导入后会自动保存到本地并显示在「会话记录」左侧列表。",
                                )
                                .size(12.0)
                                .color(p.text_muted),
                            );
                            ui.add_space(12.0);

                            form_row(ui, "会话名称", |ui| {
                                styled_input(
                                    ui,
                                    &mut self.import_custom_name,
                                    "可选：导入单个文件时自定义名称，留空则按文件名自动识别",
                                    plain_input_w,
                                    false,
                                );
                            });
                            ui.add_space(14.0);

                            ui.horizontal_wrapped(|ui| {
                                if primary_button(ui, "导入会话文件…", !self.busy).clicked()
                                    && let Some(files) = rfd::FileDialog::new()
                                        .set_title("选择要导入的会话归档（支持混合格式多选）")
                                        .add_filter(
                                            "Folio / MemoTrace 归档",
                                            &["json", "csv", "xlsx", "md", "txt"],
                                        )
                                        .pick_files()
                                {
                                    self.trigger_import_files(files);
                                }
                                if secondary_button(ui, "导入整个目录…").clicked()
                                    && !self.busy
                                    && let Some(dir) = rfd::FileDialog::new()
                                        .set_title("选择会话归档目录（递归扫描混合格式）")
                                        .pick_folder()
                                {
                                    self.trigger_import_folder(dir);
                                }
                                if secondary_button(ui, "打开归档目录").clicked() {
                                    let dir = FolioApp::imported_archives_dir();
                                    let _ = std::fs::create_dir_all(&dir);
                                    #[cfg(windows)]
                                    let _ = std::process::Command::new("explorer")
                                        .arg(&dir)
                                        .spawn();
                                }
                            });
                        });

                        ui.add_space(16.0);

                        // ── Card 3: Imported Sessions Management ──
                        fixed_card(ui, page_w, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "已导入会话 ({})",
                                        self.imported_archives.len()
                                    ))
                                    .size(14.5)
                                    .strong()
                                    .color(p.text_primary),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new("本地持久化保存，重启自动加载")
                                                .size(11.5)
                                                .color(p.text_muted),
                                        );
                                    },
                                );
                            });
                            ui.add_space(10.0);

                            if self.imported_archives.is_empty() {
                                ui.label(
                                    RichText::new(
                                        "尚未导入外部会话归档。点击上方「导入会话文件…」即可导入单个或多个 JSON / CSV 聊天记录。",
                                    )
                                    .size(12.5)
                                    .color(p.text_muted),
                                );
                            } else {
                                let items: Vec<(String, String, String, usize, String, String)> =
                                    self.imported_archives
                                        .iter()
                                        .map(|a| {
                                            (
                                                a.wxid.clone(),
                                                a.name.clone(),
                                                a.source_format.clone(),
                                                a.messages.len(),
                                                a.date_span(),
                                                a.imported_at.clone(),
                                            )
                                        })
                                        .collect();

                                for (idx, (wxid, name, fmt_tag, cnt, span, imp_at)) in
                                    items.into_iter().enumerate()
                                {
                                    if idx > 0 {
                                        ui.add_space(6.0);
                                    }
                                    Frame::new()
                                        .fill(p.bg_app)
                                        .corner_radius(CornerRadius::same(RADIUS_MD))
                                        .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                        .inner_margin(Margin::symmetric(12, 9))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                let (br, _) = ui.allocate_exact_size(
                                                    Vec2::new(40.0, 20.0),
                                                    Sense::hover(),
                                                );
                                                ui.painter().rect_filled(
                                                    br,
                                                    CornerRadius::same(4),
                                                    p.accent_soft,
                                                );
                                                ui.painter().text(
                                                    br.center(),
                                                    Align2::CENTER_CENTER,
                                                    &fmt_tag,
                                                    FontId::monospace(10.0),
                                                    p.accent,
                                                );
                                                ui.add_space(4.0);
                                                ui.vertical(|ui| {
                                                    ui.spacing_mut().item_spacing.y = 2.0;
                                                    ui.label(
                                                        RichText::new(&name)
                                                            .size(13.0)
                                                            .strong()
                                                            .color(p.text_primary),
                                                    );
                                                    let meta = if imp_at.is_empty() {
                                                        format!("{cnt} 条消息 · {span}")
                                                    } else {
                                                        format!(
                                                            "{cnt} 条消息 · {span} · 导入于 {imp_at}"
                                                        )
                                                    };
                                                    ui.label(
                                                        RichText::new(meta)
                                                            .size(11.0)
                                                            .color(p.text_muted),
                                                    );
                                                });
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        if compact_button(ui, "移除").clicked() {
                                                            remove_imported_wxid =
                                                                Some(wxid.clone());
                                                        }
                                                        if compact_button(ui, "查看会话").clicked()
                                                        {
                                                            open_imported_chat =
                                                                Some((wxid, name));
                                                        }
                                                    },
                                                );
                                            });
                                        });
                                }
                            }
                        });

                        if !self.export_log.is_empty() || !self.import_log.is_empty() {
                            ui.add_space(16.0);
                            fixed_card(ui, page_w, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("操作记录")
                                            .size(13.5)
                                            .strong()
                                            .color(p.text_primary),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if compact_button(ui, "清空").clicked() {
                                                self.export_log.clear();
                                                self.import_log.clear();
                                            }
                                        },
                                    );
                                });
                                ui.add_space(6.0);
                                if !self.export_log.is_empty() {
                                    ui.label(
                                        RichText::new(format!("备份：{}", self.export_log))
                                            .size(12.5)
                                            .color(p.text_secondary),
                                    );
                                }
                                if !self.import_log.is_empty() {
                                    ui.label(
                                        RichText::new(format!("导入：{}", self.import_log))
                                            .size(12.5)
                                            .color(p.text_secondary),
                                    );
                                }
                            });
                        }
                    });
                });

                if go_chat_tab {
                    self.tab = NavTab::Chat;
                }
                if let Some((wxid, name)) = open_imported_chat {
                    self.tab = NavTab::Chat;
                    self.load_messages_for(wxid, name);
                }
                if let Some(wxid) = remove_imported_wxid {
                    self.remove_imported_archive(&wxid);
                }
            });
    }

    pub(crate) fn trigger_single_chat_export(&mut self, fmt_choice: ExportFormatChoice) {
        let Some(db) = self.db.clone() else { return };
        let Some(wxid) = self.selected_wxid.clone() else { return };
        let fmt = fmt_choice.to_exporter_fmt();
        let time_range = FolioApp::time_range_for_preset(
            self.chat_export_date_preset,
            &self.chat_export_start_date,
            &self.chat_export_end_date,
        );
        let type_filter = self.chat_export_type;
        let member_filter = self.chat_export_member.clone();
        let kw_filter = self.chat_export_keyword.trim().to_lowercase();
        let out_dir = PathBuf::from(&self.config.output_dir);
        let res_dir = PathBuf::from(&self.config.resources_dir);
        let tpl = res_dir.join("template.html");
        let pdf_tpl = res_dir.join("pdf_template.html");
        let mut media_opts = self.export_media.clone();
        media_opts.wx_dir = (!self.config.wx_dir.is_empty()).then(|| PathBuf::from(&self.config.wx_dir));
        media_opts.xor_hint = (self.config.xor_key != 0).then_some(self.config.xor_key);
        media_opts.resources_dir = res_dir.exists().then_some(res_dir);

        self.export_format = fmt_choice;
        self.busy = true;
        self.last_error = false;
        let cancel_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.export_cancel = Some(cancel_flag.clone());
        self.export_progress = Some(wx_exporter::ExportProgress {
            current: 0,
            total: 0,
            fraction: 0.02,
            stage: format!("正在读取消息（{}）…", fmt_choice.badge()),
        });
        self.status_text = format!("正在导出 {}…", fmt_choice.badge());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let tx_prog = tx.clone();
            let progress_cb: std::sync::Arc<dyn Fn(wx_exporter::ExportProgress) + Send + Sync> =
                std::sync::Arc::new(move |p| {
                    let _ = tx_prog.send(BgResult::ExportProgress(p));
                });
            let opts = ExportOptions {
                output_dir: out_dir,
                template_html_path: tpl.exists().then_some(tpl),
                pdf_template_html_path: pdf_tpl.exists().then_some(pdf_tpl),
                media: media_opts,
                db: Some(db.clone()),
                cancel_flag: Some(cancel_flag.clone()),
                progress: Some(progress_cb),
                ..ExportOptions::default()
            };
            let contact = db
                .get_contact_by_username(&wxid)
                .ok()
                .flatten()
                .unwrap_or_else(|| Contact {
                    wxid: wxid.clone(),
                    nickname: wxid.clone(),
                    ..Contact::default()
                });
            let res = db
                .get_messages(&wxid, time_range)
                .and_then(|mut msgs| {
                    msgs.retain(|m| {
                        if !type_filter.matches(m) {
                            return false;
                        }
                        if let Some(ref mem) = member_filter {
                            if mem == "me" {
                                if !m.is_sender {
                                    return false;
                                }
                            } else if m.sender_id != *mem {
                                return false;
                            }
                        }
                        if !kw_filter.is_empty() {
                            let hay = format!("{} {}", m.display_name, m.to_text()).to_lowercase();
                            if !fuzzy_contains(&hay, &kw_filter) {
                                return false;
                            }
                        }
                        true
                    });
                    if msgs.is_empty() {
                        return Err(wx_core::WxError::Parse(
                            "当前筛选条件下没有可导出的消息".into(),
                        ));
                    }
                    let mut o = opts;
                    if contact.is_chatroom() {
                        o.group_members = db.get_chatroom_members(&wxid).unwrap_or_default();
                    }
                    let p = export_messages(fmt, &contact, &msgs, &o)?;
                    Ok(format!(
                        "已导出 {} 条消息（{}）至 {}",
                        msgs.len(),
                        fmt_choice.badge(),
                        p.display()
                    ))
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::ExportFinished(res));
        });
    }

    pub(crate) fn trigger_export(&mut self) {
        let Some(db) = self.db.clone() else { return };
        let fmt = self.export_format.to_exporter_fmt();
        let fmt_badge = self.export_format.badge();
        let out_dir = PathBuf::from(&self.config.output_dir);
        let res_dir = PathBuf::from(&self.config.resources_dir);
        let tpl = res_dir.join("template.html");
        let pdf_tpl = res_dir.join("pdf_template.html");
        let mut media_opts = self.export_media.clone();
        media_opts.wx_dir = (!self.config.wx_dir.is_empty()).then(|| PathBuf::from(&self.config.wx_dir));
        media_opts.xor_hint = (self.config.xor_key != 0).then_some(self.config.xor_key);
        media_opts.resources_dir = res_dir.exists().then_some(res_dir);

        self.busy = true;
        self.last_error = false;
        let cancel_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.export_cancel = Some(cancel_flag.clone());
        self.export_progress = Some(wx_exporter::ExportProgress {
            current: 0,
            total: 0,
            fraction: 0.01,
            stage: format!("正在准备全部联系人备份（{fmt_badge}）…"),
        });
        self.status_text = format!("正在备份全部联系人（{fmt_badge}）…");
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let tx_prog = tx.clone();
            let progress_cb: std::sync::Arc<dyn Fn(wx_exporter::ExportProgress) + Send + Sync> =
                std::sync::Arc::new(move |p| {
                    let _ = tx_prog.send(BgResult::ExportProgress(p));
                });
            let opts = ExportOptions {
                output_dir: out_dir,
                template_html_path: tpl.exists().then_some(tpl),
                pdf_template_html_path: pdf_tpl.exists().then_some(pdf_tpl),
                media: media_opts,
                db: Some(db.clone()),
                cancel_flag: Some(cancel_flag.clone()),
                progress: Some(progress_cb),
                ..ExportOptions::default()
            };
            let res = wx_exporter::batch::export_all_contacts(db.as_ref(), fmt, &opts)
                .map(|paths| {
                    if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                        format!("已取消备份，已完成 {} 个联系人文件", paths.len())
                    } else {
                        format!(
                            "全部联系人备份完成（{fmt_badge}），共生成 {} 个文件",
                            paths.len()
                        )
                    }
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::ExportFinished(res));
        });
    }

    pub(crate) fn ui_tools_tab(&mut self, ctx: &egui::Context) {
        let p = theme::palette();
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg_app).inner_margin(Margin::same(0)))
            .show(ctx, |ui| {
                let avail_w = ui.available_width();
                let avail_h = ui.available_height();
                let page_w = (avail_w - 56.0).clamp(300.0, 740.0);
                let input_w = form_input_width(page_w, true);
                let plain_input_w = form_input_width(page_w, false);

                let my_wxid = self.config.my_wxid.clone();
                let my_nick = self
                    .my_profile
                    .as_ref()
                    .map(|c| c.display_name().to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        (!self.config.my_nickname.is_empty() && self.config.my_nickname != "我")
                            .then(|| self.config.my_nickname.clone())
                    })
                    .or_else(|| {
                        self.contacts
                            .iter()
                            .find(|c| c.wxid == my_wxid)
                            .map(|c| c.display_name().to_string())
                    })
                    .unwrap_or_else(|| "本机微信账号".to_string());
                let my_alias = self
                    .my_profile
                    .as_ref()
                    .map(|c| c.alias.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| my_wxid.clone());
                let my_sig = self
                    .my_profile
                    .as_ref()
                    .map(|c| c.signature.clone())
                    .unwrap_or_default();
                let my_region = self
                    .my_profile
                    .as_ref()
                    .map(|c| {
                        [c.region.0.as_str(), c.region.1.as_str(), c.region.2.as_str()]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                let my_av = if !my_wxid.is_empty() {
                    self.image_cache
                        .get_avatar(&my_wxid, self.db.as_ref())
                        .map(|t| t.id())
                } else {
                    None
                };

                // Accurate categorized contact counts (excluding group strangers!)
                let mut friends_cnt = 0usize;
                let mut groups_cnt = 0usize;
                let mut openim_cnt = 0usize;
                let mut services_cnt = 0usize;
                for c in &self.contacts {
                    if is_service_or_system(c) {
                        services_cnt += 1;
                    } else if c.is_chatroom() {
                        groups_cnt += 1;
                    } else if c.is_open_im() {
                        openim_cnt += 1;
                    } else {
                        friends_cnt += 1;
                    }
                }

                ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                    let left_pad = ((avail_w - page_w) * 0.5).max(20.0);
                    ui.add_space(28.0);
                    ui.horizontal(|ui| {
                        ui.add_space(left_pad);
                        ui.vertical(|ui| {
                            ui.set_min_width(page_w);
                            ui.set_max_width(page_w);

                            // Card 1: Personal Profile (Avatar + Nickname + Signature + Accurate Stats) + Primary Import Actions
                            fixed_card(ui, page_w, |ui| {
                                ui.horizontal_top(|ui| {
                                    // 68px Personal WeChat Avatar with clean archival frame
                                    let (av_outer, _) = ui.allocate_exact_size(
                                        Vec2::splat(72.0),
                                        Sense::hover(),
                                    );
                                    ui.painter().rect_filled(
                                        av_outer,
                                        CornerRadius::same(16),
                                        p.bg_app,
                                    );
                                    ui.painter().rect_stroke(
                                        av_outer,
                                        CornerRadius::same(16),
                                        Stroke::new(1.0_f32, p.border_strong),
                                        StrokeKind::Inside,
                                    );
                                    let av_rect = av_outer.shrink(3.0);
                                    if let Some(tex_id) = my_av {
                                        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                                        ui.painter().add(egui::Shape::Rect(
                                            egui::epaint::RectShape::filled(
                                                av_rect,
                                                CornerRadius::same(13),
                                                Color32::WHITE,
                                            )
                                            .with_texture(tex_id, uv),
                                        ));
                                    } else {
                                        ui.painter().rect_filled(
                                            av_rect,
                                            CornerRadius::same(13),
                                            p.accent_soft,
                                        );
                                        let ch: String = my_nick
                                            .chars()
                                            .next()
                                            .map(|c| c.to_string())
                                            .unwrap_or_else(|| "F".into());
                                        ui.painter().text(
                                            av_rect.center(),
                                            Align2::CENTER_CENTER,
                                            ch,
                                            FontId::proportional(24.0),
                                            p.accent,
                                        );
                                    }

                                    ui.add_space(12.0);
                                    ui.vertical(|ui| {
                                        // Line 1: Nickname + subtle account ID & region (no boxy pill!)
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                RichText::new(&my_nick)
                                                    .size(18.0)
                                                    .strong()
                                                    .color(p.text_primary),
                                            );
                                            if !my_alias.is_empty() && my_alias != my_nick {
                                                ui.label(
                                                    RichText::new(format!("微信号: {my_alias}"))
                                                        .size(12.0)
                                                        .color(p.text_muted),
                                                );
                                            }
                                            if !my_region.is_empty() {
                                                ui.label(
                                                    RichText::new(format!("· {my_region}"))
                                                        .size(12.0)
                                                        .color(p.text_muted),
                                                );
                                            }
                                        });

                                        // Line 2: Personal Signature (decoded from ExtraBuf!)
                                        ui.add_space(4.0);
                                        let sig_display = if my_sig.is_empty() {
                                            "暂无个性签名"
                                        } else {
                                            my_sig.as_str()
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(sig_display)
                                                    .size(12.5)
                                                    .color(if my_sig.is_empty() {
                                                        p.text_muted
                                                    } else {
                                                        p.text_secondary
                                                    }),
                                            )
                                            .wrap(),
                                        );

                                        // Line 3: Accurate categorized contact counts
                                        ui.add_space(6.0);
                                        if self.db.is_some() {
                                            let stats_text = if openim_cnt > 0 {
                                                format!(
                                                    "好友 {friends_cnt}  ·  群聊 {groups_cnt}  ·  企微 {openim_cnt}  ·  服务号与通知 {services_cnt}"
                                                )
                                            } else {
                                                format!(
                                                    "好友 {friends_cnt}  ·  群聊 {groups_cnt}  ·  服务号与通知 {services_cnt}"
                                                )
                                            };
                                            ui.label(
                                                RichText::new(stats_text)
                                                    .size(12.0)
                                                    .color(p.accent),
                                            );
                                        } else {
                                            ui.label(
                                                RichText::new("尚未载入本地数据库，点击下方「一键解析本机微信」自动导入")
                                                    .size(12.0)
                                                    .color(p.text_muted),
                                            );
                                        }
                                    });
                                });

                                ui.add_space(16.0);
                                let card_inner = (page_w - 40.0).max(120.0);
                                let (s_r, _) = ui.allocate_exact_size(
                                    Vec2::new(card_inner, 1.0),
                                    Sense::hover(),
                                );
                                ui.painter().line_segment(
                                    [s_r.left_center(), s_r.right_center()],
                                    Stroke::new(1.0_f32, p.border_hairline),
                                );
                                ui.add_space(14.0);

                                // Centered primary action bar
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                                    if primary_button(ui, "一键解析本机微信", !self.busy).clicked()
                                    {
                                        self.trigger_one_click();
                                    }
                                    if secondary_button(ui, "重新检测").clicked() {
                                        self.refresh_detected_env();
                                    }
                                    if secondary_button(ui, "重新载入库").clicked() && !self.busy {
                                        self.reload_database();
                                    }
                                    if secondary_button(ui, "打开归档目录").clicked() {
                                        let target = if !self.config.db_dir.is_empty()
                                            && std::path::Path::new(&self.config.db_dir).exists()
                                        {
                                            self.config.db_dir.clone()
                                        } else {
                                            self.config.output_dir.clone()
                                        };
                                        let _ = std::fs::create_dir_all(&target);
                                        #[cfg(windows)]
                                        let _ = std::process::Command::new("explorer")
                                            .arg(&target)
                                            .spawn();
                                    }
                                });

                                if !self.one_click_status.is_empty() {
                                    ui.add_space(12.0);
                                    let col = if self.last_error {
                                        p.status_err
                                    } else if self.busy {
                                        p.text_secondary
                                    } else {
                                        p.accent
                                    };
                                    Frame::new()
                                        .fill(p.bg_app)
                                        .corner_radius(CornerRadius::same(RADIUS_MD))
                                        .inner_margin(Margin::symmetric(12, 8))
                                        .show(ui, |ui| {
                                            ui.set_min_width((card_inner - 24.0).max(120.0));
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&self.one_click_status)
                                                        .size(12.5)
                                                        .color(col),
                                                )
                                                .wrap(),
                                            );
                                        });
                                }
                            });

                            ui.add_space(14.0);

                            // Card 2: Detailed Detected WeChat Environment Info (Process, Exact Version, Paths)
                            fixed_card(ui, page_w, |ui| {
                                let env = &self.detected_env;
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("本机微信环境识别")
                                            .size(14.0)
                                            .strong()
                                            .color(p.text_primary),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let (dot_col, state_txt) = if env.running {
                                                (
                                                    p.status_ok,
                                                    format!(
                                                        "运行中 · {} (PID {})",
                                                        env.process_name,
                                                        env.pid.unwrap_or(0)
                                                    ),
                                                )
                                            } else {
                                                (p.status_idle, "未检测到运行中的微信".to_string())
                                            };
                                            ui.label(
                                                RichText::new(state_txt)
                                                    .size(11.5)
                                                    .color(if env.running {
                                                        p.accent
                                                    } else {
                                                        p.text_muted
                                                    }),
                                            );
                                            let (dr, _) = ui.allocate_exact_size(
                                                Vec2::new(8.0, 14.0),
                                                Sense::hover(),
                                            );
                                            ui.painter().circle_filled(dr.center(), 3.5, dot_col);
                                        },
                                    );
                                });
                                ui.add_space(10.0);

                                let version_display = match (
                                    env.version_family.or(self.db_version),
                                    env.version_str.as_str(),
                                ) {
                                    (Some(wx_core::WeChatVersion::V3), v) if !v.is_empty() => {
                                        format!("WeChat {v} (PC 3.x 架构)")
                                    }
                                    (Some(wx_core::WeChatVersion::V4), v) if !v.is_empty() => {
                                        format!("Weixin {v} (PC 4.x 架构)")
                                    }
                                    (Some(wx_core::WeChatVersion::V3), _) => {
                                        "WeChat PC 3.x".to_string()
                                    }
                                    (Some(wx_core::WeChatVersion::V4), _) => {
                                        "Weixin PC 4.x".to_string()
                                    }
                                    (None, _) => "未识别（请先启动微信）".to_string(),
                                };
                                let exe_display = if env.exe_path.is_empty() {
                                    "未检测到安装路径".to_string()
                                } else {
                                    env.exe_path.clone()
                                };
                                let dll_display = if env.dll_path.is_empty() {
                                    "未加载".to_string()
                                } else {
                                    env.dll_path.clone()
                                };
                                let data_dir_display = if !self.config.wx_dir.is_empty() {
                                    self.config.wx_dir.clone()
                                } else if !env.data_root.is_empty() {
                                    env.data_root.clone()
                                } else {
                                    "未定位".to_string()
                                };
                                let db_dir_display = if self.config.db_dir.is_empty() {
                                    "尚未解密生成本地归档库".to_string()
                                } else {
                                    self.config.db_dir.clone()
                                };

                                env_detail_row(ui, "软件版本", &version_display, false);
                                env_detail_row(ui, "程序位置", &exe_display, !env.exe_path.is_empty());
                                if !env.dll_path.is_empty() && env.dll_path != env.exe_path {
                                    env_detail_row(ui, "核心模块", &dll_display, false);
                                }
                                env_detail_row(
                                    ui,
                                    "微信数据目录",
                                    &data_dir_display,
                                    std::path::Path::new(&data_dir_display).exists(),
                                );
                                env_detail_row(
                                    ui,
                                    "本地归档库",
                                    &db_dir_display,
                                    std::path::Path::new(&db_dir_display).exists(),
                                );
                            });

                            // Push advanced tools drawer gracefully toward the bottom when collapsed
                            let bottom_spacer = if !self.show_advanced_tools {
                                (avail_h - 560.0).clamp(20.0, 96.0)
                            } else {
                                18.0
                            };
                            ui.add_space(bottom_spacer);

                            // Subtle divider + centered collapsible trigger at the very bottom
                            let (div_r, _) =
                                ui.allocate_exact_size(Vec2::new(page_w, 1.0), Sense::hover());
                            ui.painter().line_segment(
                                [div_r.left_center(), div_r.right_center()],
                                Stroke::new(1.0_f32, p.border_hairline),
                            );
                            ui.add_space(12.0);

                            ui.vertical_centered(|ui| {
                                let lbl = if self.show_advanced_tools {
                                    "收起高级工具（手动解密 / 图片 .dat 解码 / 历史库合并）"
                                } else {
                                    "高级工具（手动解密 / 图片 .dat 解码 / 历史库合并）"
                                };
                                let btn_w = (page_w).min(360.0);
                                let (tr, tresp) = ui.allocate_exact_size(
                                    Vec2::new(btn_w, 32.0),
                                    Sense::click(),
                                );
                                let bg = if tresp.hovered() {
                                    p.bg_subtle
                                } else {
                                    Color32::TRANSPARENT
                                };
                                if bg != Color32::TRANSPARENT {
                                    ui.painter().rect_filled(
                                        tr,
                                        CornerRadius::same(RADIUS_MD),
                                        bg,
                                    );
                                }
                                ui.painter().text(
                                    pos2(tr.center().x - 8.0, tr.center().y),
                                    Align2::CENTER_CENTER,
                                    lbl,
                                    FontId::proportional(12.0),
                                    p.text_muted,
                                );
                                paint_chevron(
                                    ui.painter(),
                                    pos2(tr.right() - 14.0, tr.center().y),
                                    self.show_advanced_tools,
                                    p.text_muted,
                                );
                                if tresp.clicked() {
                                    self.show_advanced_tools = !self.show_advanced_tools;
                                }
                            });

                            if !self.show_advanced_tools {
                                ui.add_space(20.0);
                                return;
                            }
                            ui.add_space(14.0);

                            // Card 2: DB Decrypt (Advanced manual)
                            fixed_card(ui, page_w, |ui| {
                                ui.label(
                                    RichText::new("数据库批量解密")
                                        .size(14.5)
                                        .strong()
                                        .color(p.text_primary),
                                );
                                ui.add_space(12.0);
                            form_row(ui, "协议版本", |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.radio_value(&mut self.dec_is_v4, false, "WeChat v3 (SQLCipher 3)");
                                    ui.add_space(8.0);
                                    ui.radio_value(&mut self.dec_is_v4, true, "WeChat v4 (SQLCipher 4)");
                                });
                            });
                            ui.add_space(8.0);
                            form_row(ui, "Hex 密钥", |ui| {
                                styled_input(ui, &mut self.dec_key, "64 位十六进制密钥", plain_input_w, true);
                            });
                            ui.add_space(8.0);
                            folder_row(ui, "加密库目录", &mut self.dec_src_dir, input_w);
                            ui.add_space(8.0);
                            folder_row(ui, "解密输出", &mut self.dec_dst_dir, input_w);
                            ui.add_space(12.0);
                            if primary_button(ui, "并行解密", !self.busy).clicked() {
                                let key = self.dec_key.clone();
                                let src = self.dec_src_dir.clone();
                                let dst = self.dec_dst_dir.clone();
                                let is_v4 = self.dec_is_v4;
                                self.busy = true;
                                self.status_text = "正在并行解密数据库".to_string();
                                let tx = self.tx.clone();
                                std::thread::spawn(move || {
                                    let res = if is_v4 {
                                        wx_decrypt::decrypt_db_dir_v4(&key, &src, &dst)
                                    } else {
                                        wx_decrypt::decrypt_db_dir_v3(&key, &src, &dst)
                                    };
                                    let msg = match res {
                                        Ok(r) => serde_json::to_string_pretty(&r).unwrap_or_default(),
                                        Err(e) => format!("解密失败: {e}"),
                                    };
                                    let _ = tx.send(BgResult::ToolLog(msg));
                                });
                            }
                        });
                        ui.add_space(14.0);

                        // Card 3: .dat Image Decode
                        fixed_card(ui, page_w, |ui| {
                            ui.label(
                                RichText::new("图片 .dat 批量解码")
                                    .size(14.5)
                                    .strong()
                                    .color(p.text_primary),
                            );
                            ui.add_space(12.0);
                            folder_row(ui, "源目录", &mut self.dat_src_dir, input_w);
                            ui.add_space(8.0);
                            folder_row(ui, "输出目录", &mut self.dat_dst_dir, input_w);
                            ui.add_space(8.0);
                            form_row(ui, "XOR 密钥", |ui| {
                                styled_input(
                                    ui,
                                    &mut self.dat_xor_hex,
                                    "可选（v3 自动识别，v4 填两字符如 5a）",
                                    plain_input_w.min(260.0),
                                    false,
                                );
                            });
                            ui.add_space(12.0);
                            if secondary_button(ui, "开始解码").clicked() && !self.busy {
                                let src = self.dat_src_dir.clone();
                                let dst = self.dat_dst_dir.clone();
                                let hint = u8::from_str_radix(
                                    self.dat_xor_hex.trim().trim_start_matches("0x"),
                                    16,
                                )
                                .ok();
                                self.busy = true;
                                self.status_text = "正在解码图片".to_string();
                                let tx = self.tx.clone();
                                std::thread::spawn(move || {
                                    let msg =
                                        match wx_decrypt::batch_decode_dat_dir(&src, &dst, hint) {
                                            Ok(r) => {
                                                serde_json::to_string_pretty(&r).unwrap_or_default()
                                            }
                                            Err(e) => format!("解码失败: {e}"),
                                        };
                                    let _ = tx.send(BgResult::ToolLog(msg));
                                });
                            }
                        });
                        ui.add_space(14.0);

                        // Card 4: Merge
                        fixed_card(ui, page_w, |ui| {
                            ui.label(
                                RichText::new("历史库增量合并")
                                    .size(14.5)
                                    .strong()
                                    .color(p.text_primary),
                            );
                            ui.add_space(12.0);
                            folder_row(ui, "待合入目录", &mut self.merge_src_dir, input_w);
                            ui.add_space(12.0);
                            if secondary_button(ui, "合并到当前库").clicked() && !self.busy {
                                let dst = self.config.db_dir.clone();
                                let src = self.merge_src_dir.clone();
                                self.busy = true;
                                self.status_text = "正在增量合并".to_string();
                                let tx = self.tx.clone();
                                std::thread::spawn(move || {
                                    let msg = match wx_db::merge_db_dir(&dst, &src) {
                                        Ok(n) => format!("合并完成，新增 {n} 行记录"),
                                        Err(e) => format!("合并失败: {e}"),
                                    };
                                    let _ = tx.send(BgResult::ToolLog(msg));
                                });
                            }
                        });

                        if !self.tool_log.is_empty() {
                            ui.add_space(14.0);
                            fixed_card(ui, page_w, |ui| {
                                ui.label(
                                    RichText::new("执行输出")
                                        .size(13.5)
                                        .strong()
                                        .color(p.text_primary),
                                );
                                ui.add_space(8.0);
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.tool_log)
                                        .font(egui::TextStyle::Monospace)
                                        .desired_width(page_w - 40.0)
                                        .desired_rows(6),
                                );
                            });
                        }
                        ui.add_space(28.0);
                        });
                    });
                });
            });
    }

    pub(crate) fn ui_about_tab(&mut self, ctx: &egui::Context) {
        let p = theme::palette();
        const REPO_URL: &str = "https://github.com/COMICFLY/Folio";

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(p.bg_app)
                    .inner_margin(Margin::symmetric(32, 24)),
            )
            .show(ctx, |ui| {
                let avail_h = ui.available_height();
                let est_h = 370.0;
                let top_pad = ((avail_h - est_h) * 0.42).max(20.0);

                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(top_pad);
                    ui.vertical_centered(|ui| {
                        // Large crisp Folio (拾笺) icon (108x108)
                        let about_tex_id = egui::Id::new("folio_about_icon_tex");
                        let about_tex: Option<egui::TextureHandle> = ctx
                            .data(|d| d.get_temp::<egui::TextureHandle>(about_tex_id))
                            .or_else(|| {
                                let bytes = include_bytes!("../../../../assets/folio-icon.png");
                                let img = image::load_from_memory(bytes)
                                    .ok()?
                                    .resize_exact(256, 256, image::imageops::FilterType::Lanczos3)
                                    .to_rgba8();
                                let color_img = egui::ColorImage::from_rgba_unmultiplied(
                                    [img.width() as usize, img.height() as usize],
                                    img.as_raw(),
                                );
                                let tex = ctx.load_texture(
                                    "folio_about_icon",
                                    color_img,
                                    egui::TextureOptions::LINEAR,
                                );
                                ctx.data_mut(|d| d.insert_temp(about_tex_id, tex.clone()));
                                Some(tex)
                            });

                        let (logo_rect, _) = ui.allocate_exact_size(Vec2::splat(108.0), Sense::hover());
                        if let Some(tex) = about_tex {
                            ui.painter().image(
                                tex.id(),
                                logo_rect,
                                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }

                        ui.add_space(16.0);
                        ui.label(
                            RichText::new("Folio · 拾笺")
                                .size(22.0)
                                .strong()
                                .color(p.text_primary),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("拾起旧日信笺，本地归档私藏")
                                .size(13.5)
                                .color(p.text_secondary),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("版本 v{}  ·  纯 Rust 本地离线归档工具", env!("CARGO_PKG_VERSION")))
                                .size(11.5)
                                .color(p.text_muted),
                        );

                        ui.add_space(24.0);

                        // Centered repository & info card
                        let card_w = ui.available_width().min(480.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(card_w, 0.0),
                            egui::Layout::top_down(egui::Align::LEFT),
                            |ui| {
                                fixed_card(ui, card_w, |ui| {
                                    ui.label(
                                        RichText::new("开源仓库")
                                            .size(12.5)
                                            .strong()
                                            .color(p.text_secondary),
                                    );
                                    ui.add_space(6.0);
                                    ui.horizontal_wrapped(|ui| {
                                        if ui
                                            .add(
                                                egui::Label::new(
                                                    RichText::new(REPO_URL)
                                                        .size(13.0)
                                                        .color(p.accent)
                                                        .underline(),
                                                )
                                                .selectable(false).sense(Sense::click()),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            ctx.open_url(egui::OpenUrl::new_tab(REPO_URL));
                                        }
                                    });
                                    ui.add_space(12.0);
                                    ui.horizontal(|ui| {
                                        if primary_button(ui, "访问 GitHub 仓库", true).clicked() {
                                            ctx.open_url(egui::OpenUrl::new_tab(REPO_URL));
                                        }
                                        ui.add_space(8.0);
                                        if secondary_button(ui, "复制地址").clicked() {
                                            ctx.copy_text(REPO_URL.to_string());
                                            self.last_error = false;
                                            self.status_text = "已复制仓库地址".to_string();
                                        }
                                    });
                                    ui.add_space(14.0);
                                    ui.label(
                                        RichText::new("纯本地离线运行 · 不连接任何第三方服务器 · 个人数据仅留存于本地磁盘")
                                            .size(11.5)
                                            .color(p.text_muted),
                                    );
                                });
                            },
                        );
                    });
                });
            });
    }

    pub(crate) fn ui_settings_tab(&mut self, ctx: &egui::Context) {
        let p = theme::palette();
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg_app).inner_margin(Margin::same(0)))
            .show(ctx, |ui| {
                let page_w = (ui.available_width() - 56.0).clamp(260.0, 760.0);
                let input_w = form_input_width(page_w, true);
                ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                    Frame::new().inner_margin(Margin::same(28)).show(ui, |ui| {
                        ui.label(
                            RichText::new("偏好设置")
                                .size(20.0)
                                .strong()
                                .color(p.text_primary),
                        );
                        ui.label(
                            RichText::new("配置外观主题与本地归档目录路径")
                                .size(13.0)
                                .color(p.text_muted),
                        );
                        ui.add_space(20.0);

                        fixed_card(ui, page_w, |ui| {
                            ui.label(
                                RichText::new("外观主题")
                                    .size(14.5)
                                    .strong()
                                    .color(p.text_primary),
                            );
                            ui.add_space(10.0);
                            form_row(ui, "配色方案", |ui| {
                                let mut dark_choice = self.config.dark_mode;
                                ui.horizontal_wrapped(|ui| {
                                    ui.radio_value(&mut dark_choice, false, "浅色 · 纸墨暖石");
                                    ui.add_space(10.0);
                                    ui.radio_value(&mut dark_choice, true, "暗黑 · 松烟炭墨");
                                });
                                if dark_choice != self.config.dark_mode {
                                    self.config.dark_mode = dark_choice;
                                    let _ = self.config.save(&self.config_path);
                                    theme::apply_theme(ctx, dark_choice);
                                }
                            });
                        });
                        ui.add_space(14.0);

                        fixed_card(ui, page_w, |ui| {
                            ui.label(
                                RichText::new("本地目录")
                                    .size(14.5)
                                    .strong()
                                    .color(p.text_primary),
                            );
                            ui.add_space(12.0);
                            folder_row(ui, "已解密库目录", &mut self.config.db_dir, input_w);
                            ui.add_space(8.0);
                            folder_row(ui, "微信原始目录", &mut self.config.wx_dir, input_w);
                            ui.add_space(8.0);
                            folder_row(ui, "默认导出目录", &mut self.config.output_dir, input_w);
                            ui.add_space(8.0);
                            folder_row(ui, "模板资源目录", &mut self.config.resources_dir, input_w);
                        });
                        ui.add_space(16.0);

                        if primary_button(ui, "保存并重新载入", true).clicked() {
                            let _ = self.config.save(&self.config_path);
                            self.reload_database();
                        }
                    });
                });
            });
    }
}

/// Sleek inline export progress bar with percentage, stage label, and optional Cancel button.
/// Returns `true` if the user clicked Cancel.
pub(crate) fn export_progress_bar(
    ui: &mut egui::Ui,
    prog: &wx_exporter::ExportProgress,
    width: f32,
    can_cancel: bool,
) -> bool {
    let p = theme::palette();
    let mut cancelled = false;
    let frac = prog.fraction.clamp(0.0, 1.0);
    let pct = (frac * 100.0).round() as u32;

    Frame::new()
        .fill(p.bg_app)
        .corner_radius(CornerRadius::same(RADIUS_MD))
        .stroke(Stroke::new(1.0_f32, p.border_hairline))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            let box_w = (width - 20.0).max(160.0);
            ui.set_min_width(box_w);
            ui.set_max_width(box_w);

            ui.horizontal(|ui| {
                let pct_txt = format!("{pct}%");
                let right_reserve = if can_cancel { 78.0 } else { 38.0 };
                let lbl_w = (box_w - right_reserve).max(80.0);
                let (lr, _) = ui.allocate_exact_size(Vec2::new(lbl_w, 18.0), Sense::hover());
                ui.painter().with_clip_rect(lr).text(
                    pos2(lr.left(), lr.center().y),
                    Align2::LEFT_CENTER,
                    &prog.stage,
                    FontId::proportional(11.5),
                    p.text_secondary,
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if can_cancel && compact_button(ui, "取消").clicked() {
                        cancelled = true;
                    }
                    ui.label(
                        RichText::new(pct_txt)
                            .size(11.5)
                            .strong()
                            .color(p.accent),
                    );
                });
            });

            ui.add_space(6.0);
            let (track, _) = ui.allocate_exact_size(Vec2::new(box_w, 6.0), Sense::hover());
            ui.painter()
                .rect_filled(track, CornerRadius::same(3), p.bg_subtle);
            let fill_w = (track.width() * frac).max(if frac > 0.0 { 6.0 } else { 0.0 });
            if fill_w > 0.0 {
                let fill_r = Rect::from_min_size(track.min, Vec2::new(fill_w, track.height()));
                ui.painter()
                    .rect_filled(fill_r, CornerRadius::same(3), p.accent);
            }
        });

    cancelled
}
