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
use crate::{audio, cards, images};
use chrono::{Datelike, Local, NaiveDate, TimeZone};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, Vec2, pos2,
};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use wx_core::{Contact, Message, MessagePayload};
use wx_exporter::{ExportOptions, export_messages};

/// Multi-word & subsequence fuzzy matcher (case-insensitive, expects lowercase args).
pub(crate) fn fuzzy_contains(haystack: &str, query: &str) -> bool {
    let tokens: Vec<&str> = query.split_whitespace().filter(|t| !t.is_empty()).collect();
    if tokens.is_empty() {
        return true;
    }
    if tokens.len() > 1 {
        tokens.iter().all(|t| haystack.contains(t))
    } else {
        let q = tokens[0];
        if haystack.contains(q) {
            return true;
        }
        let mut chars = haystack.chars();
        q.chars().all(|qc| chars.any(|hc| hc == qc))
    }
}

/// Compact rounded-square avatar (real WeChat avatar or clean monogram fallback).
pub(crate) fn paint_small_avatar(
    ui: &mut egui::Ui,
    size: f32,
    avatar_id: Option<egui::TextureId>,
    display_name: &str,
    is_me: bool,
) {
    let p = theme::palette();
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let radius = (size * 0.24).clamp(4.0, 8.0) as u8;
    if let Some(tex_id) = avatar_id {
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter().add(egui::Shape::Rect(
            egui::epaint::RectShape::filled(rect, CornerRadius::same(radius), Color32::WHITE)
                .with_texture(tex_id, uv),
        ));
    } else {
        let fill = if is_me { p.accent_soft } else { p.bg_subtle };
        let fg = if is_me { p.accent } else { p.text_secondary };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius), fill);
        let ch: String = display_name
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "?".into());
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            ch,
            FontId::proportional((size * 0.44).clamp(10.0, 14.0)),
            fg,
        );
    }
}

/// Clean section divider header inside the global search dropdown.
pub(crate) fn global_section_header(ui: &mut egui::Ui, width: f32, title: &str, count: usize) {
    let p = theme::palette();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
    ui.painter().text(
        pos2(rect.left() + 2.0, rect.center().y),
        Align2::LEFT_CENTER,
        format!("{title}（{count}）"),
        FontId::proportional(11.5),
        p.text_secondary,
    );
    ui.painter().line_segment(
        [
            pos2(rect.left(), rect.bottom()),
            pos2(rect.right(), rect.bottom()),
        ],
        Stroke::new(1.0_f32, p.border_hairline),
    );
    ui.add_space(4.0);
}

/// Crisp vector chevron painted directly (avoids missing Unicode arrow glyphs in CJK fonts).
pub(crate) fn paint_chevron(painter: &egui::Painter, center: Pos2, up: bool, color: Color32) {
    let s = Stroke::new(1.4_f32, color);
    let dy = if up { 2.0 } else { -2.0 };
    painter.line_segment(
        [pos2(center.x - 3.5, center.y + dy), pos2(center.x, center.y - dy)],
        s,
    );
    painter.line_segment(
        [pos2(center.x, center.y - dy), pos2(center.x + 3.5, center.y + dy)],
        s,
    );
}

/// Secondary 32px button with a crisp painted vector dropdown chevron (zero font-glyph fallback risk).
/// Auto-sizing secondary button with crisp vector chevron (never overflows or clips text!).
pub(crate) fn dropdown_secondary_button(ui: &mut egui::Ui, label: &str, open: bool) -> egui::Response {
    let p = theme::palette();
    let fg = if open { p.accent } else { p.text_primary };
    let font = FontId::proportional(13.0);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, fg);
    let btn_w = (galley.size().x + 36.0).clamp(76.0, 260.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(btn_w, 32.0), Sense::click());
    let bg = if open {
        p.accent_soft
    } else if resp.hovered() {
        p.bg_subtle
    } else {
        p.bg_surface
    };
    let border = if open {
        p.accent
    } else if resp.hovered() {
        p.border_strong
    } else {
        p.border_hairline
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(RADIUS_MD),
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    let text_clip = Rect::from_min_max(
        pos2(rect.left() + 12.0, rect.top() + 2.0),
        pos2((rect.right() - 24.0).max(rect.left() + 20.0), rect.bottom() - 2.0),
    );
    let bounds = galley.mesh_bounds;
    let text_y = if bounds.is_finite() && bounds.height() > 0.0 {
        (rect.center().y - bounds.center().y).round()
    } else {
        (rect.center().y - galley.size().y * 0.5).round()
    };
    let text_pos = pos2(rect.left() + 12.0, text_y);
    ui.painter().with_clip_rect(text_clip).galley(text_pos, galley, fg);
    paint_chevron(
        ui.painter(),
        pos2(rect.right() - 13.0, rect.center().y),
        open,
        if open { p.accent } else { p.text_secondary },
    );
    resp
}

/// Compact one-click format row inside the single-conversation export dropdown menu.
pub(crate) fn export_menu_row(
    ui: &mut egui::Ui,
    width: f32,
    fmt: ExportFormatChoice,
    enabled: bool,
) -> bool {
    let p = theme::palette();
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 38.0), sense);
    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_MD), p.bg_app);
    }

    let badge_rect = Rect::from_center_size(
        pos2(rect.left() + 26.0, rect.center().y),
        Vec2::new(40.0, 22.0),
    );
    ui.painter().rect_filled(
        badge_rect,
        CornerRadius::same(RADIUS_SM),
        if enabled && resp.hovered() {
            p.accent
        } else {
            p.accent_soft
        },
    );
    ui.painter().text(
        badge_rect.center(),
        Align2::CENTER_CENTER,
        fmt.badge(),
        FontId::monospace(10.0),
        if enabled && resp.hovered() {
            Color32::WHITE
        } else {
            p.accent
        },
    );

    let (title, desc) = fmt.short_title();
    let text_x = badge_rect.right() + 10.0;
    let text_clip = Rect::from_min_max(
        pos2(text_x, rect.top() + 2.0),
        pos2((rect.right() - 8.0).max(text_x + 40.0), rect.bottom() - 2.0),
    );
    ui.painter().with_clip_rect(text_clip).text(
        pos2(text_x, rect.top() + 13.0),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(12.5),
        if enabled { p.text_primary } else { p.text_muted },
    );
    ui.painter().with_clip_rect(text_clip).text(
        pos2(text_x, rect.top() + 27.0),
        Align2::LEFT_CENTER,
        desc,
        FontId::proportional(10.5),
        p.text_muted,
    );

    enabled && resp.clicked()
}

/// Auto-measured filter pill using real font galley width so text NEVER overflows the pill.
pub(crate) fn filter_pill(ui: &mut egui::Ui, label: &str, active: bool) -> bool {
    let p = theme::palette();
    let fg = if active { p.accent } else { p.text_secondary };
    let font = FontId::proportional(11.5);
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, fg);
    let w = (galley.size().x + 18.0).max(38.0);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click());
    let fill = if active {
        p.accent_soft
    } else if resp.hovered() {
        p.bg_app
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(r, CornerRadius::same(RADIUS_SM), fill);
    }
    if active {
        ui.painter().rect_stroke(
            r,
            CornerRadius::same(RADIUS_SM),
            Stroke::new(1.0_f32, p.accent),
            StrokeKind::Inside,
        );
    }
    let bounds = galley.mesh_bounds;
    let pos = if bounds.is_finite() && bounds.width() > 0.0 && bounds.height() > 0.0 {
        pos2(
            (r.center().x - bounds.center().x).round(),
            (r.center().y - bounds.center().y).round(),
        )
    } else {
        pos2(
            (r.center().x - galley.size().x * 0.5).round(),
            (r.center().y - galley.size().y * 0.5).round(),
        )
    };
    ui.painter().galley(pos, galley, fg);
    resp.clicked()
}

/// Searchable group member picker with real WeChat avatar previews (shared by search & export dropdowns).
/// Returns `true` when the selected member changes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_member_picker(
    ui: &mut egui::Ui,
    id_salt: &str,
    width: f32,
    members: &[(String, String, String)],
    my_wxid: &str,
    db: Option<&std::sync::Arc<dyn wx_core::DataBaseBackend>>,
    cache: &mut images::ImageCache,
    selected: &mut Option<String>,
    open: &mut bool,
    query: &mut String,
) -> bool {
    let p = theme::palette();
    let mut changed = false;

    ui.horizontal(|ui| {
        ui.label(RichText::new("群成员").size(11.5).color(p.text_muted));

        let (sel_name, sel_av_wxid, sel_is_me) = match selected.as_deref() {
            None => ("全部成员".to_string(), None, false),
            Some("me") => (
                "我（自己发出的）".to_string(),
                (!my_wxid.is_empty()).then_some(my_wxid),
                true,
            ),
            Some(wxid) => {
                let name = members
                    .iter()
                    .find(|(id, _, _)| id == wxid)
                    .map(|(_, n, _)| n.clone())
                    .unwrap_or_else(|| wxid.to_string());
                (name, Some(wxid), false)
            }
        };

        let clear_reserve = if selected.is_some() { 26.0 } else { 0.0 };
        let btn_w = (width - 54.0 - clear_reserve).clamp(120.0, 260.0);
        let (btn_r, btn_resp) = ui.allocate_exact_size(Vec2::new(btn_w, 28.0), Sense::click());
        let bg = if *open {
            p.accent_soft
        } else if btn_resp.hovered() {
            p.bg_subtle
        } else {
            p.bg_surface
        };
        ui.painter()
            .rect_filled(btn_r, CornerRadius::same(RADIUS_SM), bg);
        ui.painter().rect_stroke(
            btn_r,
            CornerRadius::same(RADIUS_SM),
            Stroke::new(
                1.0_f32,
                if *open { p.accent } else { p.border_hairline },
            ),
            StrokeKind::Inside,
        );

        let mut text_x = btn_r.left() + 8.0;
        if let Some(av_id_str) = sel_av_wxid {
            let av_tex = cache.get_avatar(av_id_str, db).map(|t| t.id());
            let av_rect = Rect::from_center_size(
                pos2(btn_r.left() + 16.0, btn_r.center().y),
                Vec2::splat(18.0),
            );
            if let Some(tex) = av_tex {
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                ui.painter().add(egui::Shape::Rect(
                    egui::epaint::RectShape::filled(av_rect, CornerRadius::same(4), Color32::WHITE)
                        .with_texture(tex, uv),
                ));
            } else {
                ui.painter().rect_filled(
                    av_rect,
                    CornerRadius::same(4),
                    if sel_is_me { p.accent_soft } else { p.bg_subtle },
                );
                let ch: String = sel_name
                    .chars()
                    .next()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "?".into());
                ui.painter().text(
                    av_rect.center(),
                    Align2::CENTER_CENTER,
                    ch,
                    FontId::proportional(10.0),
                    if sel_is_me { p.accent } else { p.text_secondary },
                );
            }
            text_x = av_rect.right() + 6.0;
        }

        let clip = Rect::from_min_max(
            pos2(text_x, btn_r.top() + 2.0),
            pos2((btn_r.right() - 20.0).max(text_x + 20.0), btn_r.bottom() - 2.0),
        );
        ui.painter().with_clip_rect(clip).text(
            pos2(text_x, btn_r.center().y),
            Align2::LEFT_CENTER,
            &sel_name,
            FontId::proportional(12.0),
            if selected.is_some() {
                p.text_primary
            } else {
                p.text_secondary
            },
        );
        paint_chevron(
            ui.painter(),
            pos2(btn_r.right() - 10.0, btn_r.center().y),
            *open,
            p.text_muted,
        );
        if btn_resp.clicked() {
            *open = !*open;
        }

        if selected.is_some()
            && ui
                .add(
                    egui::Label::new(RichText::new("×").size(13.0).color(p.text_muted))
                        .selectable(false).sense(Sense::click()),
                ).on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("清除成员筛选")
                .clicked()
        {
            *selected = None;
            *open = false;
            changed = true;
        }
    });

    if *open {
        ui.add_space(4.0);
        Frame::new()
            .fill(p.bg_surface)
            .corner_radius(CornerRadius::same(RADIUS_MD))
            .stroke(Stroke::new(1.0_f32, p.border_strong))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                let inner_w = (width - 18.0).max(160.0);
                ui.set_min_width(inner_w);
                ui.set_max_width(inner_w);

                styled_input(
                    ui,
                    query,
                    "搜索群成员昵称 / 备注 / 微信号…",
                    inner_w,
                    false,
                );
                ui.add_space(6.0);

                let q = query.trim().to_lowercase();
                let filtered: Vec<&(String, String, String)> = members
                    .iter()
                    .filter(|(_, _, hay)| q.is_empty() || fuzzy_contains(hay, &q))
                    .collect();

                ScrollArea::vertical()
                    .id_salt(id_salt)
                    .max_height(168.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let row_w = (inner_w - 6.0).max(140.0);
                        ui.spacing_mut().item_spacing.y = 2.0;

                        if q.is_empty() {
                            if member_picker_row(
                                ui,
                                row_w,
                                "全部成员",
                                None,
                                false,
                                selected.is_none(),
                                false,
                            ) {
                                *selected = None;
                                *open = false;
                                changed = true;
                            }
                            let my_av = if !my_wxid.is_empty() {
                                cache.get_avatar(my_wxid, db).map(|t| t.id())
                            } else {
                                None
                            };
                            if member_picker_row(
                                ui,
                                row_w,
                                "我（自己发出的）",
                                my_av,
                                true,
                                selected.as_deref() == Some("me"),
                                true,
                            ) {
                                *selected = Some("me".to_string());
                                *open = false;
                                changed = true;
                            }
                        }

                        if filtered.is_empty() && !q.is_empty() {
                            ui.label(
                                RichText::new("未找到匹配的群成员")
                                    .size(11.5)
                                    .color(p.text_muted),
                            );
                        } else {
                            for (wxid, name, _) in filtered.iter().take(120) {
                                let av = cache.get_avatar(wxid, db).map(|t| t.id());
                                let is_sel = selected.as_deref() == Some(wxid.as_str());
                                if member_picker_row(ui, row_w, name, av, false, is_sel, true) {
                                    *selected = Some(wxid.clone());
                                    *open = false;
                                    changed = true;
                                }
                            }
                        }
                    });
            });
    }

    changed
}

pub(crate) fn member_picker_row(
    ui: &mut egui::Ui,
    width: f32,
    name: &str,
    avatar_id: Option<egui::TextureId>,
    is_me: bool,
    active: bool,
    show_avatar: bool,
) -> bool {
    let p = theme::palette();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::click());
    let bg = if active {
        p.accent_soft
    } else if resp.hovered() {
        p.bg_app
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_SM), bg);
    }

    let text_x = if show_avatar {
        let av_rect = Rect::from_center_size(
            pos2(rect.left() + 18.0, rect.center().y),
            Vec2::splat(22.0),
        );
        if let Some(tex) = avatar_id {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().add(egui::Shape::Rect(
                egui::epaint::RectShape::filled(av_rect, CornerRadius::same(5), Color32::WHITE)
                    .with_texture(tex, uv),
            ));
        } else {
            ui.painter().rect_filled(
                av_rect,
                CornerRadius::same(5),
                if is_me || active {
                    p.accent_soft
                } else {
                    p.bg_subtle
                },
            );
            let ch: String = name
                .chars()
                .next()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "?".into());
            ui.painter().text(
                av_rect.center(),
                Align2::CENTER_CENTER,
                ch,
                FontId::proportional(10.5),
                if is_me || active {
                    p.accent
                } else {
                    p.text_secondary
                },
            );
        }
        rect.left() + 36.0
    } else {
        rect.left() + 10.0
    };

    let clip = Rect::from_min_max(
        pos2(text_x, rect.top() + 2.0),
        pos2((rect.right() - 8.0).max(text_x + 20.0), rect.bottom() - 2.0),
    );
    ui.painter().with_clip_rect(clip).text(
        pos2(text_x, rect.center().y),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(12.0),
        if active { p.accent } else { p.text_primary },
    );
    resp.clicked()
}

/// Single-line clean preview snippet auto-centered around the matched keyword (zero raw XML).
pub(crate) fn format_search_snippet(m: &Message, query: &str) -> String {
    let raw = match &m.payload {
        MessagePayload::Merged {
            title,
            description,
            messages,
            ..
        } => {
            let head = if title.is_empty() {
                "[聊天记录]".to_string()
            } else {
                format!("[聊天记录] {title}")
            };
            // Prefer the first sub-message that matches the keyword so the highlight is always visible!
            let picked = messages
                .iter()
                .find(|sub| {
                    let hay = format!("{} {}", sub.display_name, sub.to_text());
                    cards::text_matches_query(&hay, query)
                })
                .or_else(|| messages.first());
            if let Some(sub) = picked {
                let sub_flat = sub
                    .to_text()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let sub_excerpt = cards::excerpt_around_keyword(&sub_flat, query, 36);
                if cards::text_matches_query(&head, query) {
                    format!("{head} · {}: {sub_excerpt}", sub.display_name)
                } else {
                    format!("[聊天记录] {}: {sub_excerpt}", sub.display_name)
                }
            } else if !description.is_empty() {
                let d = description.split_whitespace().collect::<Vec<_>>().join(" ");
                let d_excerpt = cards::excerpt_around_keyword(&d, query, 36);
                format!("{head} · {d_excerpt}")
            } else {
                head
            }
        }
        MessagePayload::Link {
            title,
            app_name,
            description,
            ..
        } => {
            let tag = if app_name.is_empty() {
                "分享卡片"
            } else {
                app_name.as_str()
            };
            if description.is_empty() {
                format!("[{tag}] {title}")
            } else {
                let d = description.split_whitespace().collect::<Vec<_>>().join(" ");
                if !cards::text_matches_query(title, query) && cards::text_matches_query(&d, query) {
                    format!("[{tag}] {}", cards::excerpt_around_keyword(&d, query, 38))
                } else {
                    format!("[{tag}] {title} · {d}")
                }
            }
        }
        MessagePayload::Quote {
            content,
            quoted_sender,
            quoted_text,
            ..
        } => {
            let c = content.split_whitespace().collect::<Vec<_>>().join(" ");
            let q = quoted_text.split_whitespace().collect::<Vec<_>>().join(" ");
            if q.is_empty() {
                c
            } else if !cards::text_matches_query(&c, query) && cards::text_matches_query(&q, query) {
                let qe = cards::excerpt_around_keyword(&q, query, 34);
                if quoted_sender.is_empty() {
                    format!("引用: {qe}")
                } else {
                    format!("引用 {quoted_sender}: {qe}")
                }
            } else if quoted_sender.is_empty() {
                format!("{c}  (引用: {q})")
            } else {
                format!("{c}  (引用 {quoted_sender}: {q})")
            }
        }
        MessagePayload::WeChatVideo {
            publisher_nickname,
            description,
            ..
        } => {
            let d = description.split_whitespace().collect::<Vec<_>>().join(" ");
            if publisher_nickname.is_empty() {
                format!("[视频号] {d}")
            } else {
                format!("[视频号 · {publisher_nickname}] {d}")
            }
        }
        MessagePayload::File { file_name, .. } => format!("[文件] {file_name}"),
        MessagePayload::Position { poiname, label, .. } => {
            if label.is_empty() {
                format!("[位置] {poiname}")
            } else {
                format!("[位置] {poiname} · {label}")
            }
        }
        MessagePayload::FavNote {
            title, description, ..
        } => {
            let d = description.split_whitespace().collect::<Vec<_>>().join(" ");
            if title.is_empty() {
                format!("[收藏笔记] {d}")
            } else {
                format!("[收藏笔记] {title} · {d}")
            }
        }
        _ => m
            .to_text()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    };
    cards::excerpt_around_keyword(&raw, query, 46)
}

/// Paint single-line clipped text with optional search keyword highlighting via `LayoutJob`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_clipped_highlighted_text(
    ui: &egui::Ui,
    clip_rect: Rect,
    left_x: f32,
    center_y: f32,
    text: &str,
    query: &str,
    font_size: f32,
    base_color: Color32,
) {
    if query.trim().is_empty() {
        ui.painter().with_clip_rect(clip_rect).text(
            pos2(left_x, center_y),
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(font_size),
            base_color,
        );
    } else {
        let job = cards::build_highlighted_job(text, query, font_size, base_color, f32::INFINITY);
        let galley = ui.fonts(|f| f.layout_job(job));
        let top_y = center_y - galley.size().y * 0.5;
        ui.painter()
            .with_clip_rect(clip_rect)
            .galley(pos2(left_x, top_y), galley, base_color);
    }
}

/// Key-value row inside the detected WeChat environment card, with optional clickable Explorer open.
pub(crate) fn env_detail_row(ui: &mut egui::Ui, label: &str, value: &str, openable_path: bool) {
    let p = theme::palette();
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(88.0, 22.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(RichText::new(label).size(12.0).color(p.text_muted));
            },
        );
        let right_reserve = if openable_path { 44.0 } else { 0.0 };
        let val_w = (ui.available_width() - right_reserve).max(80.0);
        ui.allocate_ui_with_layout(
            Vec2::new(val_w, 22.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(RichText::new(value).size(12.0).color(p.text_primary))
                        .truncate()
                        .selectable(true),
                )
                .on_hover_text(value);
            },
        );
        if openable_path {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Label::new(RichText::new("打开").size(11.5).color(p.accent))
                            .selectable(false).sense(Sense::click()),
                    ).on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    let path = std::path::Path::new(value);
                    let dir = if path.is_file() {
                        path.parent().unwrap_or(path)
                    } else {
                        path
                    };
                    #[cfg(windows)]
                    let _ = std::process::Command::new("explorer").arg(dir).spawn();
                }
            });
        }
    });
    ui.add_space(4.0);
    let line_w = ui.available_width().max(80.0);
    let (lr, _) = ui.allocate_exact_size(Vec2::new(line_w, 1.0), Sense::hover());
    ui.painter().line_segment(
        [lr.left_center(), lr.right_center()],
        Stroke::new(1.0_f32, p.border_hairline),
    );
}

/// Rich message hit card inside the dedicated in-conversation search dropdown.
/// Displays sender avatar ONLY in group chats; highlights search keywords and provides one-click jump to original message.
#[allow(clippy::too_many_arguments)]
pub(crate) fn chat_search_hit_card(
    ui: &mut egui::Ui,
    width: f32,
    m: &Message,
    show_avatar: bool,
    avatar_id: Option<egui::TextureId>,
    wx_dir: &str,
    resources_dir: &str,
    xor_hint: Option<u8>,
    cache: &mut images::ImageCache,
    expanded_merged: &mut HashSet<i64>,
    db: Option<&std::sync::Arc<dyn wx_core::DataBaseBackend>>,
    voice_state: &audio::VoicePlayState,
    highlight_query: &str,
) -> (cards::CardAction, bool) {
    let p = theme::palette();
    let mut action = cards::CardAction {
        open_lightbox: None,
        toggle_voice: None,
    };
    let mut want_jump = false;
    Frame::new()
        .fill(p.bg_app)
        .corner_radius(CornerRadius::same(RADIUS_MD))
        .stroke(Stroke::new(1.0_f32, p.border_hairline))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            let inner_w = (width - 24.0).max(140.0);
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            ui.horizontal(|ui| {
                if show_avatar {
                    paint_small_avatar(ui, 22.0, avatar_id, &m.display_name, m.is_sender);
                }
                let name_color = if m.is_sender { p.accent } else { p.text_primary };
                if highlight_query.trim().is_empty() {
                    ui.label(
                        RichText::new(&m.display_name)
                            .size(12.0)
                            .strong()
                            .color(name_color),
                    );
                } else {
                    let job = cards::build_highlighted_job(
                        &m.display_name,
                        highlight_query,
                        12.0,
                        name_color,
                        f32::INFINITY,
                    );
                    ui.label(job);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Label::new(
                                RichText::new("定位原文").size(11.0).color(p.accent),
                            )
                            .selectable(false).sense(Sense::click()),
                        ).on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("在聊天记录中定位并高亮该消息")
                        .clicked()
                    {
                        want_jump = true;
                    }
                    ui.label(RichText::new("·").size(11.0).color(p.text_muted));
                    ui.label(RichText::new(&m.str_time).size(11.0).color(p.text_muted));
                });
            });
            ui.add_space(6.0);
            match &m.payload {
                MessagePayload::Text { content } => {
                    cards::render_wechat_text_highlighted(
                        ui,
                        content,
                        highlight_query,
                        12.5,
                        p.text_primary,
                        resources_dir,
                        cache,
                    );
                }
                MessagePayload::Quote {
                    content,
                    quoted_sender,
                    quoted_text,
                    ..
                } => {
                    cards::render_wechat_text_highlighted(
                        ui,
                        content,
                        highlight_query,
                        12.5,
                        p.text_primary,
                        resources_dir,
                        cache,
                    );
                    if !quoted_text.is_empty() || !quoted_sender.is_empty() {
                        ui.add_space(5.0);
                        Frame::new()
                            .fill(p.bg_surface)
                            .corner_radius(CornerRadius::same(RADIUS_SM))
                            .stroke(Stroke::new(1.0_f32, p.border_hairline))
                            .inner_margin(Margin::symmetric(9, 5))
                            .show(ui, |ui| {
                                let label = if quoted_sender.is_empty() {
                                    quoted_text.clone()
                                } else {
                                    format!("{quoted_sender}：{quoted_text}")
                                };
                                cards::render_wechat_text_highlighted(
                                    ui,
                                    &label,
                                    highlight_query,
                                    11.5,
                                    p.text_secondary,
                                    resources_dir,
                                    cache,
                                );
                            });
                    }
                }
                MessagePayload::Merged {
                    title,
                    description,
                    messages,
                    ..
                } => {
                    let key = m.server_id.max(m.local_id) ^ 0x55AA_55AA;
                    cards::render_merged_card_box(
                        ui,
                        inner_w,
                        key,
                        title,
                        description,
                        messages,
                        resources_dir,
                        cache,
                        expanded_merged,
                        highlight_query,
                    );
                }
                _ => {
                    action = cards::render_message_card_highlighted(
                        ui,
                        m,
                        inner_w,
                        wx_dir,
                        resources_dir,
                        xor_hint,
                        cache,
                        expanded_merged,
                        db,
                        voice_state,
                        highlight_query,
                    );
                }
            }
        });
    (action, want_jump)
}

/// Compact message hit row inside the global search dropdown overlay.
#[allow(clippy::too_many_arguments)]
pub(crate) fn dropdown_msg_row(
    ui: &mut egui::Ui,
    width: f32,
    talker: &str,
    str_time: &str,
    snippet: &str,
    show_avatar: bool,
    avatar_id: Option<egui::TextureId>,
    sender_name: &str,
    is_me: bool,
    highlight_query: &str,
) -> bool {
    let p = theme::palette();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 52.0), Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_MD), p.bg_app);
    }

    let text_left = if show_avatar {
        let av_center = pos2(rect.left() + 22.0, rect.center().y);
        let av_rect = Rect::from_center_size(av_center, Vec2::splat(28.0));
        if let Some(tex_id) = avatar_id {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().add(egui::Shape::Rect(
                egui::epaint::RectShape::filled(av_rect, CornerRadius::same(6), Color32::WHITE)
                    .with_texture(tex_id, uv),
            ));
        } else {
            let fill = if is_me { p.accent_soft } else { p.bg_subtle };
            let fg = if is_me { p.accent } else { p.text_secondary };
            ui.painter()
                .rect_filled(av_rect, CornerRadius::same(6), fill);
            let ch: String = sender_name
                .chars()
                .next()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "?".into());
            ui.painter().text(
                av_center,
                Align2::CENTER_CENTER,
                ch,
                FontId::proportional(11.5),
                fg,
            );
        }
        rect.left() + 44.0
    } else {
        rect.left() + 8.0
    };

    let clip_top = Rect::from_min_max(
        pos2(text_left, rect.top() + 4.0),
        pos2((rect.right() - 118.0).max(text_left + 40.0), rect.top() + 24.0),
    );
    paint_clipped_highlighted_text(
        ui,
        clip_top,
        text_left,
        rect.top() + 15.0,
        talker,
        highlight_query,
        12.5,
        p.text_primary,
    );
    let time_short: String = str_time.chars().take(16).collect();
    ui.painter().text(
        pos2(rect.right() - 8.0, rect.top() + 15.0),
        Align2::RIGHT_CENTER,
        time_short,
        FontId::proportional(10.5),
        p.text_muted,
    );

    let single_line: String = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
    let clip_bot = Rect::from_min_max(
        pos2(text_left, rect.top() + 24.0),
        pos2(rect.right() - 8.0, rect.bottom() - 4.0),
    );
    paint_clipped_highlighted_text(
        ui,
        clip_bot,
        text_left,
        rect.top() + 36.0,
        &single_line,
        highlight_query,
        11.5,
        p.text_secondary,
    );
    resp.clicked()
}

pub(crate) fn format_short_time(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    let now = Local::now();
    if dt.date_naive() == now.date_naive() {
        dt.format("%H:%M").to_string()
    } else if dt.format("%Y").to_string() == now.format("%Y").to_string() {
        dt.format("%m-%d").to_string()
    } else {
        dt.format("%y/%m/%d").to_string()
    }
}

/// Compact sort toggle button used in the contact header (inline or reflowed to row 2 when narrow).
pub(crate) fn compact_sort_btn(ui: &mut egui::Ui, sort: ContactSort, height: f32) -> bool {
    let p = theme::palette();
    let sort_lbl = match sort {
        ContactSort::RecentTime => "时间",
        ContactSort::NameAsc => "名称",
    };
    let galley = ui
        .painter()
        .layout_no_wrap(sort_lbl.to_string(), FontId::proportional(11.0), p.text_secondary);
    let btn_w = 42.0_f32;
    let (s_rect, s_resp) = ui.allocate_exact_size(Vec2::new(btn_w, height), Sense::click());
    let s_fill = if s_resp.hovered() { p.bg_subtle } else { p.bg_app };
    ui.painter()
        .rect_filled(s_rect, CornerRadius::same(RADIUS_SM), s_fill);
    ui.painter().rect_stroke(
        s_rect,
        CornerRadius::same(RADIUS_SM),
        Stroke::new(1.0_f32, p.border_hairline),
        StrokeKind::Inside,
    );
    let pos = pos2(
        s_rect.center().x - galley.size().x * 0.5,
        s_rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(pos, galley, p.text_secondary);
    s_resp.on_hover_text("切换按最近时间 / 名称排序").clicked()
}

/// Compact refresh icon button used in the contact header (inline or reflowed to row 2 when narrow).
pub(crate) fn compact_refresh_btn(ui: &mut egui::Ui, height: f32) -> bool {
    let p = theme::palette();
    let (btn_r, resp) = ui.allocate_exact_size(Vec2::new(30.0, height), Sense::click());
    let fill = if resp.hovered() { p.bg_subtle } else { p.bg_app };
    ui.painter()
        .rect_filled(btn_r, CornerRadius::same(RADIUS_SM), fill);
    ui.painter().rect_stroke(
        btn_r,
        CornerRadius::same(RADIUS_SM),
        Stroke::new(1.0_f32, p.border_hairline),
        StrokeKind::Inside,
    );
    paint_icon(
        ui.painter(),
        Rect::from_center_size(btn_r.center(), Vec2::splat(13.0)),
        Icon::Refresh,
        p.text_secondary,
    );
    resp.on_hover_text("刷新联系人").clicked()
}

/// Expandable folder row collapsing all Service / Official / System accounts.
pub(crate) fn service_folder_row(
    ui: &mut egui::Ui,
    width: f32,
    count: usize,
    latest_ts: i64,
    expanded: bool,
) -> bool {
    let p = theme::palette();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 54.0), Sense::click());
    let bg = if expanded || resp.hovered() {
        p.bg_app
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
    }
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(RADIUS_MD),
        Stroke::new(1.0_f32, p.border_hairline),
        StrokeKind::Inside,
    );

    let av_center = pos2(rect.left() + 26.0, rect.center().y);
    let av_rect = Rect::from_center_size(av_center, Vec2::splat(34.0));
    ui.painter()
        .rect_filled(av_rect, CornerRadius::same(8), p.service_bg);
    ui.painter().text(
        av_center,
        Align2::CENTER_CENTER,
        "服",
        FontId::proportional(13.5),
        p.service_fg,
    );

    let t_str = format_short_time(latest_ts);
    let time_reserve = if t_str.is_empty() { 14.0 } else { 52.0 };
    let text_left = rect.left() + 52.0;
    let title_clip = Rect::from_min_max(
        pos2(text_left, rect.top() + 4.0),
        pos2((rect.right() - time_reserve).max(text_left + 20.0), rect.top() + 28.0),
    );
    let sub_clip = Rect::from_min_max(
        pos2(text_left, rect.top() + 26.0),
        pos2((rect.right() - 12.0).max(text_left + 20.0), rect.bottom() - 4.0),
    );

    ui.painter().with_clip_rect(title_clip).text(
        pos2(text_left, rect.top() + 18.0),
        Align2::LEFT_CENTER,
        "服务号与通知",
        FontId::proportional(13.5),
        p.text_primary,
    );
    let sub = if expanded {
        format!("已展开 {count} 个 · 点击收起")
    } else {
        format!("已折叠 {count} 个服务号与系统通知")
    };
    ui.painter().with_clip_rect(sub_clip).text(
        pos2(text_left, rect.top() + 37.0),
        Align2::LEFT_CENTER,
        sub,
        FontId::proportional(11.0),
        p.text_muted,
    );

    if !t_str.is_empty() {
        ui.painter().text(
            pos2(rect.right() - 10.0, rect.top() + 18.0),
            Align2::RIGHT_CENTER,
            t_str,
            FontId::proportional(10.5),
            p.text_muted,
        );
    }

    resp.clicked()
}

/// Fixed-height 54px painted contact row with real WeChat avatar, latest message preview, and short timestamp.
#[allow(clippy::too_many_arguments)]
pub(crate) fn contact_row(
    ui: &mut egui::Ui,
    width: f32,
    c: &Contact,
    selected: bool,
    avatar_id: Option<egui::TextureId>,
    last_ts: i64,
    preview: &str,
    indented: bool,
    highlight_query: &str,
) -> bool {
    let p = theme::palette();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 54.0), Sense::click());
    let bg = if selected {
        p.accent_soft
    } else if resp.hovered() {
        p.bg_app
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
    }

    let indent = if indented { 12.0 } else { 0.0 };
    let av_center = pos2(rect.left() + 26.0 + indent, rect.center().y);
    if let Some(tex_id) = avatar_id {
        let av_rect = Rect::from_center_size(av_center, Vec2::splat(34.0));
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter().add(egui::Shape::Rect(
            egui::epaint::RectShape::filled(av_rect, CornerRadius::same(8), Color32::WHITE)
                .with_texture(tex_id, uv),
        ));
    } else {
        let av_fill = if selected { p.accent } else { p.bg_subtle };
        let av_text = if selected { Color32::WHITE } else { p.text_secondary };
        ui.painter().circle_filled(av_center, 17.0, av_fill);

        let name = c.display_name();
        let initial: String = name
            .chars()
            .next()
            .map(|ch| ch.to_string())
            .unwrap_or_else(|| "?".into());
        ui.painter().text(
            av_center,
            Align2::CENTER_CENTER,
            initial,
            FontId::proportional(13.5),
            av_text,
        );
    }

    let t_str = format_short_time(last_ts);
    let time_reserve = if t_str.is_empty() { 16.0 } else { 54.0 };
    let text_left = rect.left() + 52.0 + indent;
    let name_clip = Rect::from_min_max(
        pos2(text_left, rect.top() + 4.0),
        pos2((rect.right() - time_reserve).max(text_left + 20.0), rect.top() + 28.0),
    );
    let preview_clip = Rect::from_min_max(
        pos2(text_left, rect.top() + 26.0),
        pos2((rect.right() - 22.0).max(text_left + 20.0), rect.bottom() - 4.0),
    );

    let name = c.display_name();
    paint_clipped_highlighted_text(
        ui,
        name_clip,
        text_left,
        rect.top() + 18.0,
        name,
        highlight_query,
        13.5,
        p.text_primary,
    );

    let sub_text = if !preview.is_empty() {
        preview
    } else if !c.alias.is_empty() {
        &c.alias
    } else {
        "暂无消息预览"
    };
    paint_clipped_highlighted_text(
        ui,
        preview_clip,
        text_left,
        rect.top() + 37.0,
        sub_text,
        highlight_query,
        11.5,
        p.text_muted,
    );

    if !t_str.is_empty() {
        ui.painter().text(
            pos2(rect.right() - 10.0, rect.top() + 18.0),
            Align2::RIGHT_CENTER,
            t_str,
            FontId::proportional(10.5),
            p.text_muted,
        );
    }

    resp.clicked()
}

pub(crate) fn form_input_width(page_w: f32, with_browse_btn: bool) -> f32 {
    let card_inner = (page_w - 40.0).max(120.0);
    let stacked = card_inner < 400.0;
    let label_reserve = if stacked { 0.0 } else { 112.0 };
    let btn_reserve = if with_browse_btn { 84.0 } else { 0.0 };
    (card_inner - label_reserve - btn_reserve).max(96.0)
}

pub(crate) fn form_row(ui: &mut egui::Ui, label: &str, add_field: impl FnOnce(&mut egui::Ui)) {
    let p = theme::palette();
    if ui.available_width() < 400.0 {
        ui.vertical(|ui| {
            ui.label(RichText::new(label).size(12.5).color(p.text_secondary));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                add_field(ui);
            });
        });
    } else {
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(104.0, 32.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.label(RichText::new(label).size(13.0).color(p.text_secondary));
                },
            );
            add_field(ui);
        });
    }
}

pub(crate) fn folder_row(ui: &mut egui::Ui, label: &str, value: &mut String, input_w: f32) {
    form_row(ui, label, |ui| {
        styled_input(ui, value, "选择目录", input_w, false);
        if secondary_button(ui, "选择").clicked()
            && let Some(dir) = rfd::FileDialog::new().pick_folder()
        {
            *value = dir.display().to_string();
        }
    });
}

pub(crate) fn format_compact_num(n: usize) -> String {
    if n >= 100_000_000 {
        format!("{:.2}亿", n as f64 / 100_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}万", n as f64 / 10_000.0)
    } else {
        n.to_string()
    }
}

pub(crate) fn kpi_card_sub(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    value: &str,
    sub: &str,
    accent: bool,
) {
    let p = theme::palette();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 96.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS_LG), p.bg_surface);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(RADIUS_LG),
        Stroke::new(1.0_f32, p.border_hairline),
        StrokeKind::Inside,
    );
    let clip = rect.shrink2(Vec2::new(14.0, 4.0));
    let painter = ui.painter().with_clip_rect(clip);
    painter.text(
        pos2(rect.left() + 16.0, rect.top() + 21.0),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(11.5),
        p.text_muted,
    );
    painter.text(
        pos2(rect.left() + 16.0, rect.top() + 49.0),
        Align2::LEFT_CENTER,
        value,
        FontId::proportional(20.0),
        if accent { p.accent } else { p.text_primary },
    );
    painter.text(
        pos2(rect.left() + 16.0, rect.bottom() - 18.0),
        Align2::LEFT_CENTER,
        sub,
        FontId::proportional(11.0),
        p.text_secondary,
    );
}

pub(crate) fn paint_avatar_in_rect(
    painter: &egui::Painter,
    rect: Rect,
    avatar_id: Option<egui::TextureId>,
    display_name: &str,
    is_me: bool,
) {
    let p = theme::palette();
    let radius = (rect.width() * 0.24).clamp(4.0, 8.0) as u8;
    if let Some(tex_id) = avatar_id {
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.add(egui::Shape::Rect(
            egui::epaint::RectShape::filled(rect, CornerRadius::same(radius), Color32::WHITE)
                .with_texture(tex_id, uv),
        ));
    } else {
        let fill = if is_me { p.accent_soft } else { p.bg_subtle };
        let fg = if is_me { p.accent } else { p.text_secondary };
        painter.rect_filled(rect, CornerRadius::same(radius), fill);
        let ch: String = display_name
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "?".into());
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            ch,
            FontId::proportional((rect.width() * 0.44).clamp(10.0, 14.0)),
            fg,
        );
    }
}
