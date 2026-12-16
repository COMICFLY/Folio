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
    pub(crate) fn ui_lightbox_overlay(&mut self, ctx: &egui::Context) {
        let Some(img_path) = self.lightbox_path.clone() else {
            return;
        };

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.lightbox_path = None;
            return;
        }

        // Gather local image gallery in the current conversation for ← / → navigation
        let wx_dir = self.config.wx_dir.clone();
        let gallery: Vec<PathBuf> = self
            .messages
            .iter()
            .filter_map(|m| match &m.payload {
                MessagePayload::Image {
                    path,
                    thumb_path,
                    md5,
                    ..
                } => images::resolve_media_path(&wx_dir, path)
                    .or_else(|| {
                        self.image_cache
                            .resolve_hardlink_media(&wx_dir, md5, false, self.db.as_ref())
                    })
                    .or_else(|| images::resolve_media_path(&wx_dir, thumb_path)),
                _ => None,
            })
            .collect();
        let cur_idx = gallery.iter().position(|p| p == &img_path);

        let mut next_path: Option<PathBuf> = None;
        if let Some(idx) = cur_idx {
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) && idx > 0 {
                next_path = Some(gallery[idx - 1].clone());
            } else if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight))
                && idx + 1 < gallery.len()
            {
                next_path = Some(gallery[idx + 1].clone());
            }
        }

        // Mouse-wheel zoom inside lightbox
        let wheel_y = ctx.input(|i| i.raw_scroll_delta.y);
        if wheel_y.abs() > 0.1 {
            let factor = if wheel_y > 0.0 { 1.15 } else { 1.0 / 1.15 };
            self.lightbox_zoom = (self.lightbox_zoom * factor).clamp(0.25, 4.0);
            if self.lightbox_zoom <= 1.01 {
                self.lightbox_pan = Vec2::ZERO;
            }
        }

        let screen = ctx.screen_rect();
        let xor_hint = (self.config.xor_key != 0).then_some(self.config.xor_key);
        let mut close_now = false;
        let mut img_dims: Option<[usize; 2]> = None;

        egui::Area::new(egui::Id::new("folio_lightbox"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (bg_rect, bg_resp) =
                    ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(bg_rect, CornerRadius::ZERO, Color32::from_black_alpha(210));

                // Centered interactive image canvas (supports zoom & drag pan)
                let max_w = (screen.width() - 128.0).max(200.0);
                let max_h = (screen.height() - 128.0).max(200.0);
                let img_area = Rect::from_center_size(
                    pos2(screen.center().x, screen.center().y + 18.0),
                    Vec2::new(max_w, max_h),
                );
                let mut clicked_image = false;
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(img_area), |ui| {
                    ui.set_clip_rect(img_area);
                    match self.image_cache.get_file_texture(&img_path, xor_hint, 4096) {
                        images::ImageStatus::Ready(tex) => {
                            let [tw, th] = tex.size();
                            img_dims = Some([tw, th]);
                            let fit_scale =
                                (max_w / tw as f32).min(max_h / th as f32).min(1.0);
                            let disp = Vec2::new(
                                tw as f32 * fit_scale * self.lightbox_zoom,
                                th as f32 * fit_scale * self.lightbox_zoom,
                            );
                            let center = img_area.center() + self.lightbox_pan;
                            let draw_rect = Rect::from_center_size(center, disp);
                            let img_resp = ui.interact(
                                draw_rect.intersect(img_area),
                                egui::Id::new("folio_lightbox_img_drag"),
                                Sense::click_and_drag(),
                            );
                            if img_resp.dragged() && self.lightbox_zoom > 1.01 {
                                self.lightbox_pan += img_resp.drag_delta();
                            }
                            if img_resp.double_clicked() {
                                if (self.lightbox_zoom - 1.0).abs() < 0.05 {
                                    self.lightbox_zoom = 2.0;
                                } else {
                                    self.lightbox_zoom = 1.0;
                                    self.lightbox_pan = Vec2::ZERO;
                                }
                            }
                            if img_resp.clicked() || img_resp.dragged() {
                                clicked_image = true;
                            }
                            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                            ui.painter().add(egui::Shape::Rect(
                                egui::epaint::RectShape::filled(
                                    draw_rect,
                                    CornerRadius::same(6),
                                    Color32::WHITE,
                                )
                                .with_texture(tex.id(), uv),
                            ));
                        }
                        images::ImageStatus::Loading => {
                            ui.centered_and_justified(|ui| {
                                ui.label(
                                    RichText::new("正在解码高清原图…")
                                        .size(14.0)
                                        .color(Color32::WHITE),
                                );
                            });
                        }
                        images::ImageStatus::Missing => {
                            ui.centered_and_justified(|ui| {
                                ui.label(
                                    RichText::new("无法解码该图片")
                                        .size(14.0)
                                        .color(Color32::from_rgb(248, 113, 113)),
                                );
                            });
                        }
                    }
                });

                // Prev / Next gallery arrows when multiple images exist
                if let Some(idx) = cur_idx {
                    if idx > 0 {
                        let prev_r = Rect::from_center_size(
                            pos2(screen.left() + 34.0, screen.center().y + 18.0),
                            Vec2::splat(40.0),
                        );
                        let pr = ui.interact(
                            prev_r,
                            egui::Id::new("lb_prev"),
                            Sense::click(),
                        );
                        ui.painter().circle_filled(
                            prev_r.center(),
                            19.0,
                            Color32::from_black_alpha(if pr.hovered() { 180 } else { 120 }),
                        );
                        ui.painter().text(
                            prev_r.center(),
                            Align2::CENTER_CENTER,
                            "<",
                            FontId::proportional(18.0),
                            Color32::WHITE,
                        );
                        if pr.on_hover_text("上一张 (←)").clicked() {
                            next_path = Some(gallery[idx - 1].clone());
                            clicked_image = true;
                        }
                    }
                    if idx + 1 < gallery.len() {
                        let next_r = Rect::from_center_size(
                            pos2(screen.right() - 34.0, screen.center().y + 18.0),
                            Vec2::splat(40.0),
                        );
                        let nr = ui.interact(
                            next_r,
                            egui::Id::new("lb_next"),
                            Sense::click(),
                        );
                        ui.painter().circle_filled(
                            next_r.center(),
                            19.0,
                            Color32::from_black_alpha(if nr.hovered() { 180 } else { 120 }),
                        );
                        ui.painter().text(
                            next_r.center(),
                            Align2::CENTER_CENTER,
                            ">",
                            FontId::proportional(18.0),
                            Color32::WHITE,
                        );
                        if nr.on_hover_text("下一张 (→)").clicked() {
                            next_path = Some(gallery[idx + 1].clone());
                            clicked_image = true;
                        }
                    }
                }

                // Top toolbar inside lightbox
                let bar_rect = Rect::from_min_max(
                    pos2(screen.left() + 24.0, screen.top() + 16.0),
                    pos2(screen.right() - 24.0, screen.top() + 54.0),
                );
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(bar_rect), |ui| {
                    ui.horizontal(|ui| {
                        let fname = img_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("图片预览");
                        let idx_txt = cur_idx
                            .map(|i| format!(" ({}/{})", i + 1, gallery.len()))
                            .unwrap_or_default();
                        let dim_txt = img_dims
                            .map(|[w, h]| {
                                format!("  ·  {w}×{h}  ·  {}%", (self.lightbox_zoom * 100.0).round() as i32)
                            })
                            .unwrap_or_default();
                        ui.label(
                            RichText::new(format!("{fname}{idx_txt}{dim_txt}"))
                                .size(12.5)
                                .color(Color32::from_gray(230)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if compact_button(ui, "关闭 (Esc)").clicked() {
                                close_now = true;
                            }
                            if primary_button(ui, "另存为", true).clicked()
                                && let Some((bytes, ext)) =
                                    images::read_decoded_image_bytes(&img_path, xor_hint)
                                && let Some(save_path) = rfd::FileDialog::new()
                                    .set_file_name(format!("image.{ext}"))
                                    .save_file()
                            {
                                let _ = std::fs::write(save_path, bytes);
                            }
                            if compact_button(ui, "定位文件").clicked() {
                                cards::reveal_in_explorer(&img_path);
                            }
                            if compact_button(ui, "1:1").clicked() {
                                self.lightbox_zoom = 1.0;
                                self.lightbox_pan = Vec2::ZERO;
                            }
                            if compact_button(ui, "+").clicked() {
                                self.lightbox_zoom = (self.lightbox_zoom * 1.25).min(4.0);
                            }
                            if compact_button(ui, "-").clicked() {
                                self.lightbox_zoom = (self.lightbox_zoom / 1.25).max(0.25);
                                if self.lightbox_zoom <= 1.01 {
                                    self.lightbox_pan = Vec2::ZERO;
                                }
                            }
                        });
                    });
                });

                if bg_resp.clicked() && !clicked_image {
                    close_now = true;
                }
            });

        if close_now {
            self.lightbox_path = None;
        } else if let Some(np) = next_path {
            self.open_lightbox(np);
        }
    }
}
