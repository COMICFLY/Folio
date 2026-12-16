//! Native rendered message bubbles and rich cards for all 18 WeChat message types.
//! Every card uses fixed widths and zero-expansion styling so borders never shift.

use crate::audio::VoicePlayState;
use crate::images::{ImageCache, ImageStatus, resolve_media_path};
use crate::theme::{self, RADIUS_MD, RADIUS_SM};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Frame, Margin, RichText, Sense, Stroke,
    StrokeKind, Vec2, pos2,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use wx_core::{DataBaseBackend, Message, MessagePayload};

pub struct CardAction {
    pub open_lightbox: Option<PathBuf>,
    pub toggle_voice: Option<(i64, bool)>,
}

const TRANSFER_BG: Color32 = Color32::from_rgb(232, 146, 62);
const TRANSFER_DONE_BG: Color32 = Color32::from_rgb(241, 191, 138);
const REDPACKET_BG: Color32 = Color32::from_rgb(214, 78, 66);

pub fn is_centered_notice(payload: &MessagePayload) -> bool {
    matches!(payload, MessagePayload::System { .. } | MessagePayload::Pat { .. })
}

/// Render centered quiet system / pat notice (no bubble).
pub fn render_notice(ui: &mut egui::Ui, m: &Message) {
    let p = theme::palette();
    let text = match &m.payload {
        MessagePayload::System { content } => content.as_str(),
        MessagePayload::Pat { title, .. } => title.as_str(),
        _ => "",
    };
    if text.trim().is_empty() {
        return;
    }
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(text).size(11.5).color(p.text_muted));
    });
}

/// Render a message bubble or structured rich card inside the chat stream.
#[allow(clippy::too_many_arguments)]
pub fn render_message_card(
    ui: &mut egui::Ui,
    m: &Message,
    max_bubble_w: f32,
    wx_dir: &str,
    resources_dir: &str,
    xor_hint: Option<u8>,
    cache: &mut ImageCache,
    expanded_merged: &mut HashSet<i64>,
    db: Option<&Arc<dyn DataBaseBackend>>,
    voice_state: &VoicePlayState,
) -> CardAction {
    render_message_card_highlighted(
        ui,
        m,
        max_bubble_w,
        wx_dir,
        resources_dir,
        xor_hint,
        cache,
        expanded_merged,
        db,
        voice_state,
        "",
    )
}

/// Render a message bubble or structured rich card with optional search keyword highlighting.
#[allow(clippy::too_many_arguments)]
pub fn render_message_card_highlighted(
    ui: &mut egui::Ui,
    m: &Message,
    max_bubble_w: f32,
    wx_dir: &str,
    resources_dir: &str,
    xor_hint: Option<u8>,
    cache: &mut ImageCache,
    expanded_merged: &mut HashSet<i64>,
    db: Option<&Arc<dyn DataBaseBackend>>,
    voice_state: &VoicePlayState,
    highlight_query: &str,
) -> CardAction {
    let p = theme::palette();
    let mut action = CardAction {
        open_lightbox: None,
        toggle_voice: None,
    };
    let card_w = max_bubble_w.clamp(160.0, 320.0);
    let card_inner = (card_w - 28.0).max(120.0);
    let hl = highlight_query.trim();

    match &m.payload {
        MessagePayload::Text { content } => {
            text_bubble(ui, m.is_sender, max_bubble_w, content, resources_dir, cache);
        }

        MessagePayload::Quote {
            content,
            quoted_sender,
            quoted_text,
            ..
        } => {
            let bg = if m.is_sender { p.bubble_me } else { p.bg_surface };
            let stroke = bubble_stroke(m.is_sender);
            Frame::new()
                .fill(bg)
                .corner_radius(CornerRadius::same(10))
                .stroke(stroke)
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_max_width(max_bubble_w);
                    render_wechat_text_highlighted(
                        ui,
                        content,
                        hl,
                        13.5,
                        p.text_primary,
                        resources_dir,
                        cache,
                    );
                    if !quoted_text.is_empty() || !quoted_sender.is_empty() {
                        ui.add_space(6.0);
                        Frame::new()
                            .fill(if m.is_sender {
                                p.quote_me_bg
                            } else {
                                p.bg_app
                            })
                            .corner_radius(CornerRadius::same(RADIUS_SM))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                let label = if quoted_sender.is_empty() {
                                    quoted_text.clone()
                                } else {
                                    format!("{quoted_sender}：{quoted_text}")
                                };
                                let shown = if hl.is_empty() {
                                    truncate_chars(&label, 120)
                                } else {
                                    excerpt_around_keyword(&label, hl, 120)
                                };
                                render_wechat_text_highlighted(
                                    ui,
                                    &shown,
                                    hl,
                                    12.0,
                                    p.text_secondary,
                                    resources_dir,
                                    cache,
                                );
                            });
                    }
                });
        }

        MessagePayload::Link {
            title,
            description,
            href,
            app_name,
            ..
        } => {
            let resp = Frame::new()
                .fill(p.bg_surface)
                .corner_radius(CornerRadius::same(10))
                .stroke(Stroke::new(1.0_f32, p.border_hairline))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner);
                    ui.set_max_width(card_inner);
                    let t_str = if title.is_empty() { "分享链接" } else { title };
                    if hl.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(t_str).size(13.5).strong().color(p.text_primary),
                            )
                            .wrap(),
                        );
                    } else {
                        let job =
                            build_highlighted_job(t_str, hl, 13.5, p.text_primary, card_inner);
                        ui.add(egui::Label::new(job).wrap());
                    }
                    if !description.is_empty() {
                        ui.add_space(4.0);
                        let desc_shown = if hl.is_empty() {
                            truncate_chars(description, 90)
                        } else {
                            excerpt_around_keyword(description, hl, 90)
                        };
                        if hl.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(desc_shown).size(12.0).color(p.text_muted),
                                )
                                .wrap(),
                            );
                        } else {
                            let job = build_highlighted_job(
                                &desc_shown,
                                hl,
                                12.0,
                                p.text_muted,
                                card_inner,
                            );
                            ui.add(egui::Label::new(job).wrap());
                        }
                    }
                    ui.add_space(8.0);
                    let sep_w = card_inner.max(80.0);
                    let (sep_r, _) = ui.allocate_exact_size(Vec2::new(sep_w, 1.0), Sense::hover());
                    ui.painter().line_segment(
                        [sep_r.left_center(), sep_r.right_center()],
                        Stroke::new(1.0_f32, p.border_hairline),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let footer = if !app_name.is_empty() {
                            app_name.as_str()
                        } else if !href.is_empty() {
                            "网页链接"
                        } else {
                            "应用卡片"
                        };
                        if hl.is_empty() {
                            ui.label(RichText::new(footer).size(11.5).color(p.accent));
                        } else {
                            let job = build_highlighted_job(
                                footer,
                                hl,
                                11.5,
                                p.accent,
                                f32::INFINITY,
                            );
                            ui.label(job);
                        }
                        if href.starts_with("http://") || href.starts_with("https://") {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new("点击打开").size(11.0).color(p.text_muted),
                                    );
                                },
                            );
                        }
                    });
                })
                .response;

            if (href.starts_with("http://") || href.starts_with("https://"))
                && resp.interact(Sense::click()).on_hover_text(href).clicked()
            {
                open_url(href);
            }
        }

        MessagePayload::WeChatVideo {
            publisher_nickname,
            description,
            duration,
            ..
        } => {
            Frame::new()
                .fill(p.bg_surface)
                .corner_radius(CornerRadius::same(10))
                .stroke(Stroke::new(1.0_f32, p.border_hairline))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner);
                    ui.set_max_width(card_inner);
                    // Quiet dark archival video preview header
                    let (v_rect, _) = ui.allocate_exact_size(
                        Vec2::new(card_inner, 64.0),
                        Sense::hover(),
                    );
                    ui.painter().rect_filled(
                        v_rect,
                        CornerRadius::same(RADIUS_MD),
                        Color32::from_rgb(38, 36, 34),
                    );
                    let c = v_rect.center();
                    ui.painter().circle_stroke(c, 15.0, Stroke::new(1.5_f32, Color32::WHITE));
                    let tri = vec![
                        pos2(c.x - 4.0, c.y - 6.0),
                        pos2(c.x - 4.0, c.y + 6.0),
                        pos2(c.x + 7.0, c.y),
                    ];
                    ui.painter()
                        .add(egui::Shape::convex_polygon(tri, Color32::WHITE, Stroke::NONE));
                    if *duration > 0 {
                        ui.painter().text(
                            pos2(v_rect.right() - 8.0, v_rect.bottom() - 8.0),
                            Align2::RIGHT_BOTTOM,
                            format!("{duration}s"),
                            FontId::monospace(10.5),
                            Color32::from_gray(220),
                        );
                    }
                    ui.add_space(8.0);
                    if !description.is_empty() {
                        let desc_shown = if hl.is_empty() {
                            truncate_chars(description, 80)
                        } else {
                            excerpt_around_keyword(description, hl, 80)
                        };
                        if hl.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(desc_shown).size(13.0).color(p.text_primary),
                                )
                                .wrap(),
                            );
                        } else {
                            let job = build_highlighted_job(
                                &desc_shown,
                                hl,
                                13.0,
                                p.text_primary,
                                card_inner,
                            );
                            ui.add(egui::Label::new(job).wrap());
                        }
                        ui.add_space(4.0);
                    }
                    let pub_label = if publisher_nickname.is_empty() {
                        "视频号".to_string()
                    } else {
                        format!("视频号 · {publisher_nickname}")
                    };
                    ui.label(RichText::new(pub_label).size(11.5).color(p.text_muted));
                });
        }

        MessagePayload::File {
            path,
            file_name,
            file_size,
            file_type,
            md5,
            ..
        } => {
            let local_file = resolve_media_path(wx_dir, path)
                .or_else(|| cache.resolve_hardlink_file(wx_dir, md5, db))
                .or_else(|| {
                    if wx_dir.is_empty() || file_name.is_empty() || m.str_time.len() < 7 {
                        return None;
                    }
                    let ym = &m.str_time[..7];
                    let base = PathBuf::from(wx_dir);
                    [
                        base.join("msg").join("file").join(ym).join(file_name),
                        base.join("FileStorage").join("File").join(ym).join(file_name),
                    ]
                    .into_iter()
                    .find(|p| p.exists())
                });
            let resp = Frame::new()
                .fill(p.bg_surface)
                .corner_radius(CornerRadius::same(10))
                .stroke(Stroke::new(1.0_f32, p.border_hairline))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner);
                    ui.set_max_width(card_inner);
                    ui.horizontal(|ui| {
                        let ext = if !file_type.is_empty() {
                            file_type.to_uppercase()
                        } else {
                            file_name
                                .rsplit('.')
                                .next()
                                .unwrap_or("FILE")
                                .to_uppercase()
                        };
                        let ext_short: String = ext.chars().take(4).collect();
                        let (badge_r, _) =
                            ui.allocate_exact_size(Vec2::new(40.0, 44.0), Sense::hover());
                        ui.painter().rect_filled(
                            badge_r,
                            CornerRadius::same(RADIUS_SM),
                            p.accent_soft,
                        );
                        ui.painter().text(
                            badge_r.center(),
                            Align2::CENTER_CENTER,
                            ext_short,
                            FontId::monospace(11.0),
                            p.accent,
                        );
                        ui.add_space(8.0);
                        ui.vertical(|ui| {
                            let fname_str = if file_name.is_empty() {
                                "未命名文件"
                            } else {
                                file_name
                            };
                            if hl.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(fname_str)
                                            .size(13.0)
                                            .strong()
                                            .color(p.text_primary),
                                    )
                                    .wrap(),
                                );
                            } else {
                                let job = build_highlighted_job(
                                    fname_str,
                                    hl,
                                    13.0,
                                    p.text_primary,
                                    (card_inner - 52.0).max(80.0),
                                );
                                ui.add(egui::Label::new(job).wrap());
                            }
                            let sub = if local_file.is_some() {
                                format!("{} · 点击打开", format_size(*file_size))
                            } else {
                                format_size(*file_size)
                            };
                            ui.label(RichText::new(sub).size(11.5).color(p.text_muted));
                        });
                    });
                })
                .response;
            if let Some(fp) = local_file
                && resp.interact(Sense::click()).clicked()
            {
                open_local_file(&fp);
            }
        }

        MessagePayload::Transfer {
            fee_desc,
            pay_memo,
            pay_subtype,
            ..
        } => {
            let (status_txt, is_done) = match pay_subtype {
                1 => ("发起转账", false),
                3 => ("已收款", true),
                4 => ("已退还", true),
                8 => ("发起非实时转账", false),
                9 => ("非实时转账已收款", true),
                _ => ("微信转账", false),
            };
            let bg = if is_done {
                TRANSFER_DONE_BG
            } else {
                TRANSFER_BG
            };
            Frame::new()
                .fill(bg)
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner.min(220.0));
                    ui.set_max_width(card_inner.min(250.0));
                    ui.label(
                        RichText::new(if fee_desc.is_empty() { "转账" } else { fee_desc })
                            .size(17.0)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    let sub = if pay_memo.is_empty() {
                        status_txt.to_string()
                    } else {
                        format!("{status_txt} · {pay_memo}")
                    };
                    ui.label(
                        RichText::new(sub)
                            .size(12.0)
                            .color(Color32::from_rgba_unmultiplied(255, 255, 255, 225)),
                    );
                });
        }

        MessagePayload::RedEnvelope { title, .. } => {
            Frame::new()
                .fill(REDPACKET_BG)
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner.min(220.0));
                    ui.set_max_width(card_inner.min(250.0));
                    ui.label(
                        RichText::new(if title.is_empty() {
                            "恭喜发财，大吉大利"
                        } else {
                            title
                        })
                        .size(14.0)
                        .strong()
                        .color(Color32::WHITE),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("微信红包")
                            .size(11.5)
                            .color(Color32::from_rgba_unmultiplied(255, 255, 255, 215)),
                    );
                });
        }

        MessagePayload::Merged {
            title,
            description,
            messages,
            ..
        } => {
            let key = m.server_id.max(m.local_id);
            render_merged_card_box(
                ui,
                card_w,
                key,
                title,
                description,
                messages,
                resources_dir,
                cache,
                expanded_merged,
                hl,
            );
        }

        MessagePayload::BusinessCard {
            is_open_im,
            nickname,
            alias,
            open_im_desc,
            ..
        } => {
            Frame::new()
                .fill(p.bg_surface)
                .corner_radius(CornerRadius::same(10))
                .stroke(Stroke::new(1.0_f32, p.border_hairline))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner.min(230.0));
                    ui.set_max_width(card_inner.min(260.0));
                    ui.horizontal(|ui| {
                        let (av_r, _) =
                            ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                        ui.painter().circle_filled(av_r.center(), 18.0, p.accent_soft);
                        let ch: String = nickname
                            .chars()
                            .next()
                            .map(|c| c.to_string())
                            .unwrap_or_else(|| "名".into());
                        ui.painter().text(
                            av_r.center(),
                            Align2::CENTER_CENTER,
                            ch,
                            FontId::proportional(14.0),
                            p.accent,
                        );
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(nickname).size(13.5).strong().color(p.text_primary));
                            let sub = if *is_open_im && !open_im_desc.is_empty() {
                                open_im_desc.as_str()
                            } else {
                                alias.as_str()
                            };
                            if !sub.is_empty() {
                                ui.label(RichText::new(sub).size(11.5).color(p.text_muted));
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(if *is_open_im { "企业微信名片" } else { "个人名片" })
                            .size(11.0)
                            .color(p.text_muted),
                    );
                });
        }

        MessagePayload::Position {
            poiname, label, x, y, ..
        } => {
            Frame::new()
                .fill(p.bg_surface)
                .corner_radius(CornerRadius::same(10))
                .stroke(Stroke::new(1.0_f32, p.border_hairline))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner.min(240.0));
                    ui.set_max_width(card_inner.min(280.0));
                    ui.label(
                        RichText::new(if poiname.is_empty() { "位置分享" } else { poiname })
                            .size(13.5)
                            .strong()
                            .color(p.text_primary),
                    );
                    if !label.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(label).size(12.0).color(p.text_muted),
                            )
                            .wrap(),
                        );
                    }
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("位置 · {:.4}, {:.4}", x, y))
                            .size(11.0)
                            .color(p.accent),
                    );
                });
        }

        MessagePayload::Image {
            path,
            thumb_path,
            md5,
            ..
        } => {
            let orig_resolved = resolve_media_path(wx_dir, path)
                .or_else(|| cache.resolve_hardlink_media(wx_dir, md5, false, db));
            let thumb_resolved = resolve_media_path(wx_dir, thumb_path);
            // Prefer full-resolution original when available locally so inline previews are crisp;
            // fall back to thumbnail only when original is missing.
            let display_file = orig_resolved.clone().or_else(|| thumb_resolved.clone());
            let orig_file = orig_resolved.or(thumb_resolved);

            if let Some(ref fpath) = display_file {
                let clip = ui.clip_rect();
                let cy = ui.cursor().top();
                let near_view = cy >= clip.top() - 600.0 && cy <= clip.bottom() + 600.0;
                let bubble_max_dim: u32 = if ui.ctx().pixels_per_point() > 1.25 {
                    1024
                } else {
                    768
                };
                let status = if near_view {
                    cache.get_file_texture(fpath, xor_hint, bubble_max_dim)
                } else {
                    cache.peek_file_texture(fpath, bubble_max_dim)
                };
                match status {
                    ImageStatus::Ready(tex) => {
                        let [tw, th] = tex.size();
                        let img_lim = max_bubble_w.min(260.0);
                        let (dw, dh) = fit_dimensions(tw as f32, th as f32, img_lim, 260.0);
                        let resp = Frame::new()
                            .fill(p.bg_surface)
                            .corner_radius(CornerRadius::same(10))
                            .stroke(Stroke::new(1.0_f32, p.border_hairline))
                            .inner_margin(Margin::same(3))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Image::new((tex.id(), Vec2::new(dw, dh)))
                                        .corner_radius(CornerRadius::same(8))
                                        .sense(Sense::click()),
                                )
                            })
                            .inner;
                        if resp.hovered() {
                            let badge = egui::Rect::from_min_size(
                                pos2(resp.rect.right() - 48.0, resp.rect.bottom() - 22.0),
                                Vec2::new(42.0, 17.0),
                            );
                            ui.painter().rect_filled(
                                badge,
                                CornerRadius::same(4),
                                Color32::from_black_alpha(150),
                            );
                            ui.painter().text(
                                badge.center(),
                                Align2::CENTER_CENTER,
                                "大图",
                                FontId::proportional(10.5),
                                Color32::WHITE,
                            );
                        }
                        if resp.on_hover_text("点击查看大图（支持滚轮缩放与左右切换）").clicked() {
                            action.open_lightbox = orig_file;
                        }
                    }
                    ImageStatus::Loading => {
                        let (r, _) =
                            ui.allocate_exact_size(Vec2::new(160.0, 110.0), Sense::hover());
                        ui.painter()
                            .rect_filled(r, CornerRadius::same(10), p.bg_subtle);
                        ui.painter().text(
                            r.center(),
                            Align2::CENTER_CENTER,
                            "加载图片…",
                            FontId::proportional(12.0),
                            p.text_muted,
                        );
                    }
                    ImageStatus::Missing => {
                        media_pill(ui, m.is_sender, "图片", "无法解码图片");
                    }
                }
            } else {
                media_pill(ui, m.is_sender, "图片", "原图未在本地缓存");
            }
        }
        MessagePayload::Video {
            path,
            thumb_path,
            duration,
            raw_md5,
            ..
        } => {
            let is_image_ext = |p: &std::path::Path| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| {
                        e.eq_ignore_ascii_case("jpg")
                            || e.eq_ignore_ascii_case("jpeg")
                            || e.eq_ignore_ascii_case("png")
                            || e.eq_ignore_ascii_case("webp")
                            || e.eq_ignore_ascii_case("bmp")
                    })
            };
            let to_mp4_if_exists = |p: &std::path::Path| -> Option<PathBuf> {
                if !is_image_ext(p) && p.exists() {
                    return Some(p.to_path_buf());
                }
                let mp4 = p.with_extension("mp4");
                mp4.exists().then_some(mp4)
            };

            let raw_path = resolve_media_path(wx_dir, path);
            let raw_thumb = resolve_media_path(wx_dir, thumb_path);
            let hl_video = cache.resolve_hardlink_media(wx_dir, raw_md5, true, db);
            let ym_dirs: Vec<PathBuf> =
                if !wx_dir.is_empty() && !raw_md5.is_empty() && m.str_time.len() >= 7 {
                    let ym = &m.str_time[..7];
                    let base = PathBuf::from(wx_dir);
                    vec![
                        base.join("msg").join("video").join(ym),
                        base.join("FileStorage").join("Video").join(ym),
                    ]
                } else {
                    Vec::new()
                };

            let video_file = raw_path
                .as_deref()
                .and_then(to_mp4_if_exists)
                .or_else(|| raw_thumb.as_deref().and_then(to_mp4_if_exists))
                .or_else(|| hl_video.as_deref().and_then(to_mp4_if_exists))
                .or_else(|| {
                    ym_dirs.iter().find_map(|dir| {
                        let p = dir.join(format!("{raw_md5}.mp4"));
                        p.exists().then_some(p)
                    })
                });
            let thumb_file = raw_thumb
                .or_else(|| raw_path.filter(|p| is_image_ext(p)))
                .or_else(|| {
                    video_file
                        .as_ref()
                        .map(|vf| vf.with_extension("jpg"))
                        .filter(|jpg| jpg.exists())
                })
                .or_else(|| {
                    ym_dirs.iter().find_map(|dir| {
                        let p = dir.join(format!("{raw_md5}.jpg"));
                        p.exists().then_some(p)
                    })
                });
            let dur_badge = format_duration_mmss(*duration as i64);

            let mut rendered_thumb = false;
            if let Some(ref tf) = thumb_file {
                let clip = ui.clip_rect();
                let cy = ui.cursor().top();
                let near_view = cy >= clip.top() - 600.0 && cy <= clip.bottom() + 600.0;
                let v_status = if near_view {
                    cache.get_file_texture(tf, xor_hint, 720)
                } else {
                    cache.peek_file_texture(tf, 720)
                };
                if let ImageStatus::Ready(tex) = v_status {
                    rendered_thumb = true;
                    let [tw, th] = tex.size();
                    let vid_lim = max_bubble_w.min(250.0);
                    let (dw, dh) = fit_dimensions(tw as f32, th as f32, vid_lim, 240.0);
                    let resp = Frame::new()
                        .fill(p.bg_surface)
                        .corner_radius(CornerRadius::same(10))
                        .stroke(Stroke::new(1.0_f32, p.border_hairline))
                        .inner_margin(Margin::same(3))
                        .show(ui, |ui| {
                            let r = ui.add(
                                egui::Image::new((tex.id(), Vec2::new(dw, dh)))
                                    .corner_radius(CornerRadius::same(8))
                                    .sense(Sense::click()),
                            );
                            paint_video_overlay(
                                ui.painter(),
                                r.rect,
                                &dur_badge,
                                video_file.is_some(),
                                r.hovered(),
                            );
                            r
                        })
                        .inner;
                    let hint = if video_file.is_some() {
                        "点击调用系统播放器播放视频"
                    } else {
                        "视频文件未缓存在本地，点击预览封面"
                    };
                    if resp.on_hover_text(hint).clicked() {
                        if let Some(ref vf) = video_file {
                            open_local_file(vf);
                        } else {
                            action.open_lightbox = Some(tf.clone());
                        }
                    }
                    if let Some(ref vf) = video_file {
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            let sz = std::fs::metadata(vf)
                                .map(|md| format_size(md.len()))
                                .unwrap_or_default();
                            if !sz.is_empty() {
                                ui.label(RichText::new(sz).size(10.5).color(p.text_muted));
                                ui.label(RichText::new("·").size(10.5).color(p.text_muted));
                            }
                            if ui
                                .add(
                                    egui::Label::new(
                                        RichText::new("定位文件").size(10.5).color(p.accent),
                                    )
                                    .selectable(false).sense(Sense::click()),
                                ).on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                reveal_in_explorer(vf);
                            }
                        });
                    }
                }
            }

            if !rendered_thumb {
                let card_size = Vec2::new(max_bubble_w.min(204.0), 118.0);
                let resp = Frame::new()
                    .fill(Color32::from_rgb(30, 29, 27))
                    .corner_radius(CornerRadius::same(10))
                    .stroke(Stroke::new(1.0_f32, p.border_hairline))
                    .inner_margin(Margin::same(0))
                    .show(ui, |ui| {
                        let (r, resp) = ui.allocate_exact_size(card_size, Sense::click());
                        paint_video_overlay(
                            ui.painter(),
                            r,
                            &dur_badge,
                            video_file.is_some(),
                            resp.hovered(),
                        );
                        let sub = if video_file.is_some() {
                            "本地视频 · 点击播放"
                        } else {
                            "视频未在本地缓存"
                        };
                        ui.painter().text(
                            pos2(r.left() + 10.0, r.bottom() - 12.0),
                            Align2::LEFT_CENTER,
                            sub,
                            FontId::proportional(11.0),
                            Color32::from_gray(205),
                        );
                        resp
                    })
                    .inner;
                if let Some(ref vf) = video_file
                    && resp.on_hover_text("点击播放视频").clicked()
                {
                    open_local_file(vf);
                }
            }
        }
        MessagePayload::Audio {
            duration,
            audio_text,
            ..
        } => {
            if render_voice_bubble(
                ui,
                m.is_sender,
                max_bubble_w,
                *duration as i64,
                audio_text,
                voice_state,
            ) {
                action.toggle_voice = Some((m.server_id, m.talker_id.ends_with("@openim")));
            }
        }
        MessagePayload::Emoji {
            url,
            thumb_url,
            md5,
            description,
        } => {
            let clip = ui.clip_rect();
            let cy = ui.cursor().top();
            let near_view = cy >= clip.top() - 600.0 && cy <= clip.bottom() + 600.0;
            let status = cache.get_sticker(
                ui.ctx(),
                wx_dir,
                md5,
                url,
                thumb_url,
                db,
                near_view,
            );
            match status {
                ImageStatus::Ready(tex) => {
                    let [tw, th] = tex.size();
                    let lim = max_bubble_w.min(128.0);
                    let (dw, dh) = fit_dimensions(tw as f32, th as f32, lim, 128.0);
                    let resp = ui.add(
                        egui::Image::new((tex.id(), Vec2::new(dw, dh)))
                            .corner_radius(CornerRadius::same(6)),
                    );
                    if !description.is_empty() {
                        resp.on_hover_text(description);
                    }
                }
                ImageStatus::Loading => {
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(88.0, 88.0), Sense::hover());
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(8), p.bg_subtle);
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "表情加载中…",
                        FontId::proportional(11.0),
                        p.text_muted,
                    );
                }
                ImageStatus::Missing => {
                    let text = if description.is_empty() {
                        "[表情]".to_string()
                    } else {
                        format!("[表情:{}]", truncate_chars(description, 24))
                    };
                    text_bubble(ui, m.is_sender, max_bubble_w, &text, resources_dir, cache);
                }
            }
        }
        MessagePayload::Voip {
            display_content,
            duration,
            ..
        } => {
            let text = if *duration > 0 {
                format!("{} ({duration}s)", display_content)
            } else {
                display_content.clone()
            };
            media_pill(ui, m.is_sender, "通话", &text);
        }
        MessagePayload::FavNote {
            title, description, ..
        } => {
            Frame::new()
                .fill(p.bg_surface)
                .corner_radius(CornerRadius::same(10))
                .stroke(Stroke::new(1.0_f32, p.border_hairline))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(card_inner.min(240.0));
                    ui.set_max_width(card_inner);
                    ui.label(
                        RichText::new(if title.is_empty() { "收藏笔记" } else { title })
                            .size(13.5)
                            .strong()
                            .color(p.text_primary),
                    );
                    if !description.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(truncate_chars(description, 120))
                                    .size(12.0)
                                    .color(p.text_muted),
                            )
                            .wrap(),
                        );
                    }
                });
        }
        MessagePayload::System { content } => {
            text_bubble(ui, m.is_sender, max_bubble_w, content, resources_dir, cache);
        }
        MessagePayload::Pat { title, .. } => {
            text_bubble(ui, m.is_sender, max_bubble_w, title, resources_dir, cache);
        }
        MessagePayload::Unknown { raw_content, .. } => {
            text_bubble(ui, m.is_sender, max_bubble_w, raw_content, resources_dir, cache);
        }
    }
    action
}

/// Structured expandable card for `MessagePayload::Merged` (shared by chat view and search hits).
#[allow(clippy::too_many_arguments)]
pub fn render_merged_card_box(
    ui: &mut egui::Ui,
    card_w: f32,
    toggle_key: i64,
    title: &str,
    description: &str,
    messages: &[Message],
    resources_dir: &str,
    cache: &mut ImageCache,
    expanded_merged: &mut HashSet<i64>,
    highlight_query: &str,
) {
    let p = theme::palette();
    let card_inner = (card_w - 28.0).max(120.0);
    let is_expanded = expanded_merged.contains(&toggle_key);
    Frame::new()
        .fill(p.bg_surface)
        .corner_radius(CornerRadius::same(10))
        .stroke(Stroke::new(1.0_f32, p.border_hairline))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_min_width(card_inner);
            ui.set_max_width(card_inner);
            let title_text = if title.is_empty() {
                "合并转发的聊天记录"
            } else {
                title
            };
            if highlight_query.trim().is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(title_text)
                            .size(13.0)
                            .strong()
                            .color(p.text_primary),
                    )
                    .wrap(),
                );
            } else {
                let job = build_highlighted_job(
                    title_text,
                    highlight_query,
                    13.0,
                    p.text_primary,
                    card_inner,
                );
                ui.add(egui::Label::new(job).wrap());
            }
            ui.add_space(6.0);
            if !messages.is_empty() {
                let hl = highlight_query.trim();
                let indices: Vec<usize> = if is_expanded {
                    (0..messages.len()).collect()
                } else if !hl.is_empty() {
                    // Prioritize sub-messages that match the search keyword so highlighted matches are ALWAYS visible!
                    let mut matched: Vec<usize> = Vec::new();
                    let mut rest: Vec<usize> = Vec::new();
                    for (i, sub) in messages.iter().enumerate() {
                        let hay = format!("{} {}", sub.display_name, sub.to_text());
                        if text_matches_query(&hay, hl) {
                            matched.push(i);
                        } else {
                            rest.push(i);
                        }
                    }
                    matched.extend(rest);
                    matched.truncate(4);
                    matched.sort_unstable();
                    matched
                } else {
                    (0..messages.len().min(4)).collect()
                };

                for i in indices {
                    let sub = &messages[i];
                    let sub_txt = sub.to_text();
                    let shown = if is_expanded {
                        sub_txt
                    } else if !hl.is_empty() {
                        excerpt_around_keyword(&sub_txt.replace('\n', " "), hl, 68)
                    } else {
                        truncate_chars(&sub_txt.replace('\n', " "), 64)
                    };
                    let prefix = if sub.display_name.is_empty() {
                        String::new()
                    } else if is_expanded && !sub.str_time.is_empty() {
                        format!("{} ({}): ", sub.display_name, sub.str_time)
                    } else {
                        format!("{}: ", sub.display_name)
                    };
                    render_wechat_text_highlighted(
                        ui,
                        &format!("{prefix}{shown}"),
                        highlight_query,
                        12.0,
                        p.text_secondary,
                        resources_dir,
                        cache,
                    );
                    ui.add_space(2.0);
                }
            } else if !description.is_empty() {
                let hl = highlight_query.trim();
                let shown = if is_expanded {
                    description.to_string()
                } else if !hl.is_empty() {
                    excerpt_around_keyword(description, hl, 160)
                } else {
                    truncate_chars(description, 160)
                };
                render_wechat_text_highlighted(
                    ui,
                    &shown,
                    highlight_query,
                    12.0,
                    p.text_secondary,
                    resources_dir,
                    cache,
                );
            }
            ui.add_space(6.0);
            let (sep_r, _) =
                ui.allocate_exact_size(Vec2::new(card_inner.max(80.0), 1.0), Sense::hover());
            ui.painter().line_segment(
                [sep_r.left_center(), sep_r.right_center()],
                Stroke::new(1.0_f32, p.border_hairline),
            );
            ui.add_space(5.0);
            ui.horizontal(|ui| {
                let footer = if messages.is_empty() {
                    "聊天记录".to_string()
                } else {
                    format!("聊天记录 · 共 {} 条", messages.len())
                };
                ui.label(RichText::new(footer).size(11.0).color(p.text_muted));
                if messages.len() > 4 || (messages.is_empty() && description.chars().count() > 160) {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let lbl = if is_expanded { "收起" } else { "展开全部" };
                        if ui
                            .add(
                                egui::Label::new(RichText::new(lbl).size(11.0).color(p.accent))
                                    .selectable(false).sense(Sense::click()),
                            ).on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            if is_expanded {
                                expanded_merged.remove(&toggle_key);
                            } else {
                                expanded_merged.insert(toggle_key);
                            }
                        }
                    });
                }
            });
        });
}

fn bubble_stroke(is_sender: bool) -> Stroke {
    let p = theme::palette();
    if is_sender {
        Stroke::new(1.0_f32, p.bubble_me_border)
    } else {
        Stroke::new(1.0_f32, p.border_hairline)
    }
}

fn text_bubble(
    ui: &mut egui::Ui,
    is_sender: bool,
    max_bubble_w: f32,
    content: &str,
    resources_dir: &str,
    cache: &mut ImageCache,
) {
    let p = theme::palette();
    let bg = if is_sender { p.bubble_me } else { p.bg_surface };
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(10))
        .stroke(bubble_stroke(is_sender))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_max_width(max_bubble_w);
            render_wechat_text(ui, content, 13.5, p.text_primary, resources_dir, cache);
        });
}

enum TextSeg<'a> {
    Plain(&'a str),
    Emoji(&'a str),
}

fn split_wechat_emojis<'a>(
    line: &'a str,
    resources_dir: &str,
    cache: &mut ImageCache,
) -> (Vec<TextSeg<'a>>, bool) {
    let mut segs = Vec::new();
    let mut has_emoji = false;
    let mut rest = line;

    while let Some(open) = rest.find('[') {
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find(']') {
            let candidate = &after_open[..close];
            if !candidate.is_empty()
                && candidate.len() <= 24
                && !candidate.contains('[')
                && cache.has_wechat_emoji(resources_dir, candidate)
            {
                if open > 0 {
                    segs.push(TextSeg::Plain(&rest[..open]));
                }
                segs.push(TextSeg::Emoji(candidate));
                has_emoji = true;
                rest = &after_open[close + 1..];
                continue;
            }
        }
        // Not a known official emoji — advance past '['
        let split_at = open + 1;
        segs.push(TextSeg::Plain(&rest[..split_at]));
        rest = &rest[split_at..];
    }
    if !rest.is_empty() {
        segs.push(TextSeg::Plain(rest));
    }
    (segs, has_emoji)
}

/// Returns true if `text` matches all whitespace-separated query tokens (or single-token fuzzy subsequence).
pub fn text_matches_query(text: &str, query: &str) -> bool {
    let lower = text.to_lowercase();
    let tokens: Vec<String> = query
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase())
        .collect();
    if tokens.is_empty() {
        return false;
    }
    if tokens.len() > 1 {
        tokens.iter().all(|t| lower.contains(t.as_str()))
    } else {
        let q = &tokens[0];
        if lower.contains(q.as_str()) {
            return true;
        }
        let mut chars = lower.chars();
        q.chars().all(|qc| chars.any(|hc| hc == qc))
    }
}

/// Automatically centers a text snippet around the first matched keyword position so highlighted
/// matches in long messages are immediately visible instead of clipped off the right edge.
pub fn excerpt_around_keyword(text: &str, query: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars || query.trim().is_empty() {
        return truncate_chars(text, max_chars);
    }

    let low_chars: Vec<char> = chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let tokens: Vec<Vec<char>> = query
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase().chars().collect())
        .collect();

    let mut match_pos: Option<usize> = None;
    for tok in &tokens {
        let tlen = tok.len();
        if tlen == 0 || tlen > low_chars.len() {
            continue;
        }
        if let Some(pos) = (0..=low_chars.len() - tlen).find(|&i| low_chars[i..i + tlen] == tok[..])
        {
            match_pos = Some(match_pos.map_or(pos, |prev| prev.min(pos)));
        }
    }
    if match_pos.is_none() && tokens.len() == 1 && !tokens[0].is_empty() {
        let first_ch = tokens[0][0];
        match_pos = low_chars.iter().position(|&c| c == first_ch);
    }

    let Some(pos) = match_pos else {
        return truncate_chars(text, max_chars);
    };
    let lead_context = (max_chars / 4).max(6);
    if pos <= lead_context {
        return truncate_chars(text, max_chars);
    }

    let start = pos.saturating_sub(lead_context);
    let end = (start + max_chars).min(chars.len());
    let slice: String = chars[start..end].iter().collect();
    let prefix = if start > 0 { "…" } else { "" };
    let suffix = if end < chars.len() { "…" } else { "" };
    format!("{prefix}{slice}{suffix}")
}

/// Build a `LayoutJob` highlighting all case-insensitive keyword tokens (or fuzzy subsequence chars).
pub fn build_highlighted_job(
    text: &str,
    query: &str,
    font_size: f32,
    base_color: Color32,
    wrap_width: f32,
) -> egui::text::LayoutJob {
    let p = theme::palette();
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = wrap_width;

    let normal_fmt = egui::TextFormat {
        font_id: FontId::proportional(font_size),
        color: base_color,
        ..Default::default()
    };
    let hl_fmt = egui::TextFormat {
        font_id: FontId::proportional(font_size),
        color: p.highlight_fg,
        background: p.highlight_bg,
        ..Default::default()
    };

    let tokens: Vec<Vec<char>> = query
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase().chars().collect())
        .collect();
    if tokens.is_empty() || text.is_empty() {
        job.append(text, 0.0, normal_fmt);
        return job;
    }

    let orig_chars: Vec<char> = text.chars().collect();
    let low_chars: Vec<char> = orig_chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let mut mask = vec![false; orig_chars.len()];
    let mut any_exact = false;

    for tok in &tokens {
        let tlen = tok.len();
        if tlen == 0 || tlen > low_chars.len() {
            continue;
        }
        let mut i = 0;
        while i + tlen <= low_chars.len() {
            if low_chars[i..i + tlen] == tok[..] {
                for m in &mut mask[i..i + tlen] {
                    *m = true;
                }
                any_exact = true;
                i += tlen;
            } else {
                i += 1;
            }
        }
    }

    // Fallback: highlight fuzzy subsequence characters for single-token fuzzy matches
    if !any_exact && tokens.len() == 1 {
        let tok = &tokens[0];
        let mut positions = Vec::with_capacity(tok.len());
        let mut cur = 0;
        for &tc in tok {
            if let Some(rel) = low_chars[cur..].iter().position(|&hc| hc == tc) {
                positions.push(cur + rel);
                cur = cur + rel + 1;
            } else {
                positions.clear();
                break;
            }
        }
        for pos in positions {
            mask[pos] = true;
        }
    }

    // Group consecutive runs with identical highlight state
    let mut run = String::new();
    let mut cur_hl = mask[0];
    for (idx, &ch) in orig_chars.iter().enumerate() {
        if mask[idx] != cur_hl {
            job.append(&run, 0.0, if cur_hl { hl_fmt.clone() } else { normal_fmt.clone() });
            run.clear();
            cur_hl = mask[idx];
        }
        run.push(ch);
    }
    if !run.is_empty() {
        job.append(&run, 0.0, if cur_hl { hl_fmt } else { normal_fmt });
    }
    job
}

/// Renders text with official WeChat `[表情]` PNG icons inline when present,
/// falling back to a single selectable wrapped label for plain text lines.
pub fn render_wechat_text(
    ui: &mut egui::Ui,
    content: &str,
    font_size: f32,
    color: Color32,
    resources_dir: &str,
    cache: &mut ImageCache,
) {
    render_wechat_text_highlighted(ui, content, "", font_size, color, resources_dir, cache);
}

/// Renders text with both official WeChat `[表情]` PNG icons inline AND search keyword highlights.
pub fn render_wechat_text_highlighted(
    ui: &mut egui::Ui,
    content: &str,
    query: &str,
    font_size: f32,
    color: Color32,
    resources_dir: &str,
    cache: &mut ImageCache,
) {
    let has_query = !query.trim().is_empty();
    let wrap_w = ui.available_width().max(80.0);

    if !content.contains('[') {
        if has_query {
            let job = build_highlighted_job(content, query, font_size, color, wrap_w);
            ui.add(egui::Label::new(job).wrap().selectable(true));
        } else {
            ui.add(
                egui::Label::new(RichText::new(content).size(font_size).color(color))
                    .wrap()
                    .selectable(true),
            );
        }
        return;
    }

    let ctx = ui.ctx().clone();
    let emoji_px = font_size + 5.5;
    for line in content.split('\n') {
        let (segs, has_emoji) = split_wechat_emojis(line, resources_dir, cache);
        if !has_emoji {
            if has_query {
                let job = build_highlighted_job(line, query, font_size, color, wrap_w);
                ui.add(egui::Label::new(job).wrap().selectable(true));
            } else {
                ui.add(
                    egui::Label::new(RichText::new(line).size(font_size).color(color))
                        .wrap()
                        .selectable(true),
                );
            }
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(2.0, 4.0);
                for seg in segs {
                    match seg {
                        TextSeg::Plain(txt) => {
                            if has_query {
                                let job = build_highlighted_job(
                                    txt,
                                    query,
                                    font_size,
                                    color,
                                    f32::INFINITY,
                                );
                                ui.add(egui::Label::new(job).selectable(true));
                            } else {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(txt).size(font_size).color(color),
                                    )
                                    .selectable(true),
                                );
                            }
                        }
                        TextSeg::Emoji(name) => {
                            if let Some(tex_id) = cache.get_wechat_emoji(&ctx, resources_dir, name) {
                                ui.add(egui::Image::new((tex_id, Vec2::splat(emoji_px))))
                                    .on_hover_text(format!("[{name}]"));
                            } else {
                                ui.label(
                                    RichText::new(format!("[{name}]"))
                                        .size(font_size)
                                        .color(color),
                                );
                            }
                        }
                    }
                }
            });
        }
    }
}

fn media_pill(ui: &mut egui::Ui, is_sender: bool, tag: &str, detail: &str) {
    let p = theme::palette();
    let bg = if is_sender { p.bubble_me } else { p.bg_surface };
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(10))
        .stroke(bubble_stroke(is_sender))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (dot_r, _) = ui.allocate_exact_size(Vec2::new(6.0, 16.0), Sense::hover());
                ui.painter().circle_filled(dot_r.center(), 3.0, p.accent);
                ui.label(RichText::new(tag).size(13.0).strong().color(p.text_primary));
                if !detail.is_empty() {
                    ui.label(
                        RichText::new(truncate_chars(detail, 36))
                            .size(12.0)
                            .color(p.text_secondary),
                    );
                }
            });
        });
}

pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else if bytes > 0 {
        format!("{bytes} B")
    } else {
        "文件".to_string()
    }
}

fn fit_dimensions(w: f32, h: f32, max_w: f32, max_h: f32) -> (f32, f32) {
    if w <= 0.0 || h <= 0.0 {
        return (120.0, 90.0);
    }
    let scale = (max_w / w).min(max_h / h).min(1.0);
    ((w * scale).max(48.0), (h * scale).max(48.0))
}

fn format_duration_mmss(secs: i64) -> String {
    if secs <= 0 {
        return String::new();
    }
    let m = secs / 60;
    let s = secs % 60;
    if m > 0 {
        format!("{m}:{s:02}")
    } else {
        format!("0:{s:02}")
    }
}

fn paint_video_overlay(
    painter: &egui::Painter,
    rect: egui::Rect,
    dur_badge: &str,
    playable: bool,
    hovered: bool,
) {
    let c = rect.center();
    let circle_alpha = if hovered && playable { 190 } else { 140 };
    painter.circle_filled(c, 20.0, Color32::from_black_alpha(circle_alpha));
    painter.circle_stroke(c, 20.0, Stroke::new(1.4_f32, Color32::from_white_alpha(220)));
    let tri = vec![
        pos2(c.x - 5.0, c.y - 8.0),
        pos2(c.x - 5.0, c.y + 8.0),
        pos2(c.x + 9.0, c.y),
    ];
    painter.add(egui::Shape::convex_polygon(
        tri,
        if playable {
            Color32::WHITE
        } else {
            Color32::from_gray(175)
        },
        Stroke::NONE,
    ));
    if !dur_badge.is_empty() {
        let badge_r = egui::Rect::from_min_size(
            pos2(rect.right() - 46.0, rect.bottom() - 22.0),
            Vec2::new(40.0, 17.0),
        );
        painter.rect_filled(badge_r, CornerRadius::same(4), Color32::from_black_alpha(160));
        painter.text(
            badge_r.center(),
            Align2::CENTER_CENTER,
            dur_badge,
            FontId::monospace(10.5),
            Color32::WHITE,
        );
    }
}

fn render_voice_bubble(
    ui: &mut egui::Ui,
    is_sender: bool,
    max_bubble_w: f32,
    duration: i64,
    audio_text: &str,
    voice_state: &VoicePlayState,
) -> bool {
    let p = theme::palette();
    let is_playing = matches!(voice_state, VoicePlayState::Playing { .. });
    let is_loading = matches!(voice_state, VoicePlayState::Loading);

    let bg = if is_sender { p.bubble_me } else { p.bg_surface };
    let border = if is_playing {
        p.accent
    } else if is_sender {
        p.bubble_me_border
    } else {
        p.border_hairline
    };

    let bar_w = (156.0 + (duration.clamp(1, 60) as f32 * 1.6)).min(max_bubble_w.min(280.0));
    let mut toggled = false;

    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(12))
        .stroke(Stroke::new(if is_playing { 1.4_f32 } else { 1.0_f32 }, border))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_max_width(max_bubble_w.min(320.0));

            // Interactive top voice playback bar
            let (row_r, row_resp) =
                ui.allocate_exact_size(Vec2::new(bar_w, 30.0), Sense::click());
            let row_hovered = row_resp.hovered();
            if row_resp
                .on_hover_text(if is_playing {
                    "点击停止播放"
                } else {
                    "点击收听语音"
                })
                .clicked()
            {
                toggled = true;
            }

            // Left play/stop circular button
            let btn_center = pos2(row_r.left() + 14.0, row_r.center().y);
            let btn_fill = if is_playing {
                p.accent
            } else if row_hovered {
                p.accent_soft
            } else {
                p.bg_subtle
            };
            ui.painter().circle_filled(btn_center, 13.0, btn_fill);
            if is_playing {
                // Crisp white Stop square
                let sq = egui::Rect::from_center_size(btn_center, Vec2::splat(8.5));
                ui.painter()
                    .rect_filled(sq, CornerRadius::same(2), Color32::WHITE);
            } else if is_loading {
                ui.painter().circle_stroke(
                    btn_center,
                    6.0,
                    Stroke::new(1.6_f32, p.accent),
                );
            } else {
                // Play triangle
                let tri = vec![
                    pos2(btn_center.x - 3.5, btn_center.y - 5.5),
                    pos2(btn_center.x - 3.5, btn_center.y + 5.5),
                    pos2(btn_center.x + 5.5, btn_center.y),
                ];
                ui.painter()
                    .add(egui::Shape::convex_polygon(tri, p.accent, Stroke::NONE));
            }

            // Progress waveform bars
            let progress = match voice_state {
                VoicePlayState::Playing { pos_ms, total_ms } if *total_ms > 0 => {
                    (*pos_ms as f32 / *total_ms as f32).clamp(0.0, 1.0)
                }
                _ => 0.0,
            };
            let right_label = match voice_state {
                VoicePlayState::Loading => "解码…".to_string(),
                VoicePlayState::Playing { pos_ms, total_ms } => {
                    let cur = (*pos_ms / 1000) as i64;
                    let tot = ((*total_ms + 500) / 1000).max(duration.max(1) as u64) as i64;
                    format!("{}/{}", format_duration_mmss(cur), format_duration_mmss(tot))
                }
                _ => {
                    if duration > 0 {
                        format!("{duration}\"")
                    } else {
                        "语音".to_string()
                    }
                }
            };
            let right_w = if is_playing { 62.0 } else { 38.0 };
            let wave_left = row_r.left() + 36.0;
            let wave_right = (row_r.right() - right_w - 6.0).max(wave_left + 32.0);
            let wave_w = wave_right - wave_left;
            let bar_count = 14usize;
            let heights = [
                0.35_f32, 0.65, 0.90, 0.50, 0.80, 1.0, 0.55, 0.85, 0.45, 0.75, 0.95, 0.60, 0.70,
                0.40,
            ];
            let step = wave_w / bar_count as f32;
            for (i, &h_frac) in heights.iter().enumerate() {
                let bx = wave_left + i as f32 * step + step * 0.5;
                let bh = (h_frac * 18.0).max(4.0);
                let frac = (i as f32 + 0.5) / bar_count as f32;
                let col = if is_playing && frac <= progress {
                    p.accent
                } else if is_playing {
                    p.border_strong
                } else {
                    p.text_muted
                };
                let bar_r = egui::Rect::from_center_size(
                    pos2(bx, row_r.center().y),
                    Vec2::new((step * 0.45).clamp(2.0, 3.2), bh),
                );
                ui.painter().rect_filled(bar_r, CornerRadius::same(1), col);
            }

            // Duration / live timer text
            ui.painter().text(
                pos2(row_r.right() - 2.0, row_r.center().y),
                Align2::RIGHT_CENTER,
                right_label,
                FontId::monospace(11.0),
                if is_playing { p.accent } else { p.text_secondary },
            );

            if let VoicePlayState::Error(err) = voice_state {
                ui.add_space(4.0);
                ui.label(RichText::new(err).size(11.0).color(p.status_err));
            }

            if !audio_text.is_empty() {
                ui.add_space(6.0);
                let (sep_r, _) = ui.allocate_exact_size(Vec2::new(bar_w, 1.0), Sense::hover());
                ui.painter().line_segment(
                    [sep_r.left_center(), sep_r.right_center()],
                    Stroke::new(1.0_f32, p.border_hairline),
                );
                ui.add_space(5.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(audio_text)
                            .size(12.5)
                            .color(p.text_secondary),
                    )
                    .wrap(),
                );
            }
        });

    toggled
}

#[cfg(windows)]
fn shell_open_wide(target: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    let op: Vec<u16> = OsStr::new("open")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let file: Vec<u16> = OsStr::new(target)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        );
    }
}

pub fn open_local_file(path: &std::path::Path) {
    #[cfg(windows)]
    {
        let canonical = std::fs::canonicalize(path)
            .ok()
            .and_then(|p| {
                let s = p.to_string_lossy();
                Some(s.strip_prefix(r"\\?\").unwrap_or(&s).to_string())
            })
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        shell_open_wide(&canonical);
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}

pub fn reveal_in_explorer(path: &std::path::Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let canonical = std::fs::canonicalize(path)
            .ok()
            .and_then(|p| {
                let s = p.to_string_lossy();
                Some(s.strip_prefix(r"\\?\").unwrap_or(&s).to_string())
            })
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        let _ = std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{canonical}\""))
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}

fn open_url(url: &str) {
    #[cfg(windows)]
    {
        shell_open_wide(url);
    }
    #[cfg(not(windows))]
    {
        let _ = url;
    }
}

#[allow(dead_code)]
fn _keep_imports(_: StrokeKind, _: Color32) {}
