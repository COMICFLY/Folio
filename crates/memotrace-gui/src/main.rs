#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod cards;
mod icons;
mod images;
mod state;
mod stats;
mod theme;

use chrono::{Datelike, Local, NaiveDate, TimeZone};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, Vec2, ViewportCommand, pos2,
};
use icons::{Icon, paint_icon};
use state::{
    BgResult, ChatDatePreset, ChatTypeFilter, ContactFilter, ContactSort, ExportFormatChoice,
    FolioApp, GlobalSearchScope, JumpTarget, MonthlyChartRange, NavTab, ScrollGoal, StatsRankTab,
    is_service_or_system,
};
use stats::{
    SpeakerSort, StatsDatePreset, StatsDirectionFilter, StatsPreviewTarget, StatsScope,
    StatsTypeFilter,
};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use theme::{
    RADIUS_LG, RADIUS_MD, RADIUS_SM, compact_button, fixed_card, primary_button, secondary_button,
    styled_input,
};
use wx_core::{Contact, Message, MessagePayload};
use wx_exporter::{ExportOptions, export_messages};

fn load_app_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../../../assets/folio-icon.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Folio · 拾笺")
        .with_decorations(false)
        .with_inner_size([1240.0, 800.0])
        .with_min_inner_size([720.0, 520.0]);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Folio",
        options,
        Box::new(|cc| {
            let app = FolioApp::new();
            theme::setup_fonts_and_theme(&cc.egui_ctx, app.config.dark_mode);
            Ok(Box::new(app))
        }),
    )
}

impl eframe::App for FolioApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::palette().bg_app.to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_background();
        let img_updated = self.image_cache.poll(ctx);
        let voice_updated = self.voice_player.poll();
        if img_updated {
            ctx.request_repaint();
        } else if voice_updated || self.voice_player.is_active() {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
        } else if self.busy
            || self.stats_loading
            || self.chat_active_dates_loading
            || self.global_search_loading
            || self.chat_search_loading
            || self.image_cache.has_pending()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }

        // Handle frameless window edge/corner resize when unmaximized
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        #[cfg(windows)]
        apply_win11_rounded_corners(is_maximized, self.config.dark_mode);
        if !is_maximized {
            handle_window_resize(ctx);
        }

        // Ctrl+K opens global search; Ctrl+F opens in-conversation search
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::K)) {
            self.tab = NavTab::Chat;
            self.global_search_open = true;
            self.global_search_focus = true;
            self.chat_search_open = false;
            self.chat_export_open = false;
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
            self.tab = NavTab::Chat;
            self.chat_search_open = true;
            self.chat_search_focus = true;
            self.global_search_open = false;
            self.chat_export_open = false;
        }

        // Custom Archival Frameless Titlebar (38px, cohesive with Folio palette)
        self.ui_custom_titlebar(ctx, is_maximized);

        let p = theme::palette();

        // Fixed, non-resizable archival sidebar (196px)
        egui::SidePanel::left("folio_sidebar")
            .exact_width(196.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(p.bg_sidebar)
                    .inner_margin(Margin::symmetric(16, 16)),
            )
            .show(ctx, |ui| {
                // Draw subtle right hairline divider
                let panel_rect = ui.max_rect().expand2(Vec2::new(16.0, 16.0));
                ui.painter().line_segment(
                    [panel_rect.right_top(), panel_rect.right_bottom()],
                    Stroke::new(1.0_f32, p.border_hairline),
                );

                // Primary Navigation Group
                ui.label(RichText::new("归档").size(11.5).color(p.text_muted));
                ui.add_space(6.0);
                let primary_nav = [
                    (NavTab::Chat, Icon::Chat, "会话记录"),
                    (NavTab::Stats, Icon::Chart, "消息统计"),
                    (NavTab::Export, Icon::Export, "备份与导入"),
                ];
                for (tab, icon, label) in primary_nav {
                    if nav_row(ui, icon, label, self.tab == tab) {
                        self.tab = tab;
                        if tab == NavTab::Stats
                            && self.stats_report.is_none()
                            && !self.stats_loading
                            && self.db.is_some()
                        {
                            self.trigger_stats_query();
                        }
                    }
                    ui.add_space(2.0);
                }

                ui.add_space(20.0);
                ui.label(RichText::new("工作台").size(11.5).color(p.text_muted));
                ui.add_space(6.0);
                let tool_nav = [
                    (NavTab::Tools, Icon::Tools, "导入与解密"),
                    (NavTab::Settings, Icon::Settings, "偏好设置"),
                    (NavTab::About, Icon::Info, "关于软件"),
                ];
                for (tab, icon, label) in tool_nav {
                    if nav_row(ui, icon, label, self.tab == tab) {
                        self.tab = tab;
                    }
                    ui.add_space(2.0);
                }

                // Bottom fixed status indicator (signature 6px status dot — never shifts)
                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(164.0, 44.0), Sense::hover());
                    ui.painter().rect_filled(
                        rect,
                        CornerRadius::same(RADIUS_MD),
                        p.bg_surface,
                    );
                    ui.painter().rect_stroke(
                        rect,
                        CornerRadius::same(RADIUS_MD),
                        Stroke::new(1.0_f32, p.border_hairline),
                        StrokeKind::Inside,
                    );

                    let dot_color = if self.busy || self.stats_loading {
                        p.status_busy
                    } else if self.last_error {
                        p.status_err
                    } else if self.db.is_some() {
                        p.status_ok
                    } else {
                        p.status_idle
                    };
                    let dot_center = pos2(rect.left() + 14.0, rect.center().y);
                    ui.painter().circle_filled(dot_center, 3.5, dot_color);

                    let clip_rect = Rect::from_min_max(
                        pos2(rect.left() + 24.0, rect.top() + 4.0),
                        pos2(rect.right() - 8.0, rect.bottom() - 4.0),
                    );
                    let clipped = ui.painter().with_clip_rect(clip_rect);
                    clipped.text(
                        pos2(clip_rect.left(), rect.center().y),
                        Align2::LEFT_CENTER,
                        &self.status_text,
                        FontId::proportional(11.5),
                        p.text_secondary,
                    );
                });
            });

        match self.tab {
            NavTab::Chat => self.ui_chat_tab(ctx),
            NavTab::Stats => self.ui_stats_tab(ctx),
            NavTab::Export => self.ui_export_tab(ctx),
            NavTab::Tools => self.ui_tools_tab(ctx),
            NavTab::Settings => self.ui_settings_tab(ctx),
            NavTab::About => self.ui_about_tab(ctx),
        }

        if self.chat_stats_modal_open {
            self.ui_chat_stats_modal(ctx);
        }
        if self.stats_preview_open {
            self.ui_stats_preview_modal(ctx);
        }

        self.ui_lightbox_overlay(ctx);

        // Crisp 1px outer frame border when frameless window is unmaximized
        if !is_maximized {
            let screen = ctx.screen_rect();
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("folio_outer_border"),
            ))
            .rect_stroke(
                screen,
                CornerRadius::same(8),
                Stroke::new(1.0_f32, theme::palette().border_strong),
                StrokeKind::Inside,
            );
        }
    }
}

/// Apply native Windows 11 DWM rounded corners & theme-matched border color to our frameless window.
#[cfg(windows)]
fn apply_win11_rounded_corners(maximized: bool, dark_mode: bool) {
    use std::sync::atomic::{AtomicU8, Ordering};

    static LAST_STATE: AtomicU8 = AtomicU8::new(0);
    let desired: u8 = 1 | if maximized { 2 } else { 0 } | if dark_mode { 4 } else { 0 };
    if LAST_STATE.load(Ordering::Relaxed) == desired {
        return;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> isize;
        fn GetActiveWindow() -> isize;
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            dw_attribute: u32,
            pv_attribute: *const std::ffi::c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    let title_w: Vec<u16> = "Folio · 拾笺\0".encode_utf16().collect();
    let hwnd = unsafe {
        let h = FindWindowW(std::ptr::null(), title_w.as_ptr());
        if h != 0 { h } else { GetActiveWindow() }
    };
    if hwnd == 0 {
        return;
    }

    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWCP_ROUND: u32 = 2;

    let corner_pref: u32 = if maximized { DWMWCP_DONOTROUND } else { DWMWCP_ROUND };
    // COLORREF is 0x00BBGGRR
    let border_color: u32 = if dark_mode { 0x002D_3034 } else { 0x00CC_D0D6 };

    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_pref as *const u32 as *const std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_color as *const u32 as *const std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
    LAST_STATE.store(desired, Ordering::Relaxed);
}

/// Enable smooth 8-direction OS window resize along the outer 6px edges of our frameless window.
fn handle_window_resize(ctx: &egui::Context) {
    let screen = ctx.screen_rect();
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let margin = 6.0;
    let left = pos.x <= screen.left() + margin;
    let right = pos.x >= screen.right() - margin;
    let top = pos.y <= screen.top() + margin;
    let bottom = pos.y >= screen.bottom() - margin;

    let dir = match (left, right, top, bottom) {
        (true, false, true, false) => Some((egui::ResizeDirection::NorthWest, egui::CursorIcon::ResizeNwSe)),
        (false, true, true, false) => Some((egui::ResizeDirection::NorthEast, egui::CursorIcon::ResizeNeSw)),
        (true, false, false, true) => Some((egui::ResizeDirection::SouthWest, egui::CursorIcon::ResizeNeSw)),
        (false, true, false, true) => Some((egui::ResizeDirection::SouthEast, egui::CursorIcon::ResizeNwSe)),
        (true, false, false, false) => Some((egui::ResizeDirection::West, egui::CursorIcon::ResizeHorizontal)),
        (false, true, false, false) => Some((egui::ResizeDirection::East, egui::CursorIcon::ResizeHorizontal)),
        (false, false, true, false) => Some((egui::ResizeDirection::North, egui::CursorIcon::ResizeVertical)),
        (false, false, false, true) => Some((egui::ResizeDirection::South, egui::CursorIcon::ResizeVertical)),
        _ => None,
    };
    if let Some((resize_dir, cursor)) = dir {
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(resize_dir));
        }
    }
}

/// Fixed 34px height nav row painted directly so borders never expand or shift.
fn nav_row(ui: &mut egui::Ui, icon: Icon, label: &str, active: bool) -> bool {
    let p = theme::palette();
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::click());
    let bg = if active {
        p.bg_surface
    } else if resp.hovered() {
        p.bg_subtle
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
    }
    if active {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(RADIUS_MD),
            Stroke::new(1.0_f32, p.border_hairline),
            StrokeKind::Inside,
        );
    }

    let icon_color = if active { p.accent } else { p.text_secondary };
    let text_color = if active { p.text_primary } else { p.text_secondary };

    let icon_rect = Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), Vec2::splat(16.0));
    paint_icon(ui.painter(), icon_rect, icon, icon_color);
    ui.painter().text(
        pos2(rect.left() + 36.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.5),
        text_color,
    );
    resp.clicked()
}

impl FolioApp {
    fn ui_custom_titlebar(&mut self, ctx: &egui::Context, is_maximized: bool) {
        let p = theme::palette();
        egui::TopBottomPanel::top("folio_titlebar")
            .exact_height(38.0)
            .show_separator_line(false)
            .frame(Frame::new().fill(p.bg_sidebar).inner_margin(Margin::same(0)))
            .show(ctx, |ui| {
                let bar_rect = ui.max_rect();
                ui.painter().line_segment(
                    [bar_rect.left_bottom(), bar_rect.right_bottom()],
                    Stroke::new(1.0_f32, p.border_hairline),
                );

                // Reserve right side for theme toggle (36px) + 3 window controls (3 * 42px = 126px)
                let controls_w = 166.0;
                let drag_rect = Rect::from_min_max(
                    bar_rect.min,
                    pos2((bar_rect.right() - controls_w).max(bar_rect.left() + 80.0), bar_rect.bottom()),
                );
                let drag_resp = ui.interact(
                    drag_rect,
                    egui::Id::new("folio_titlebar_drag"),
                    Sense::click_and_drag(),
                );
                if drag_resp.double_clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_maximized));
                } else if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }

                // Clean wordmark painted inside left of titlebar (no icon clutter)
                ui.painter().text(
                    pos2(bar_rect.left() + 16.0, bar_rect.center().y),
                    Align2::LEFT_CENTER,
                    "Folio",
                    FontId::proportional(13.5),
                    p.text_primary,
                );
                ui.painter().text(
                    pos2(bar_rect.left() + 54.0, bar_rect.center().y),
                    Align2::LEFT_CENTER,
                    "拾笺",
                    FontId::proportional(11.5),
                    p.text_muted,
                );

                // Right-aligned theme toggle & native-feel window control buttons
                let ctrl_rect = Rect::from_min_max(
                    pos2(bar_rect.right() - controls_w, bar_rect.top()),
                    bar_rect.max,
                );
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(ctrl_rect), |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;

                        // Close button
                        let (close_r, close_resp) =
                            ui.allocate_exact_size(Vec2::new(42.0, 38.0), Sense::click());
                        if close_resp.hovered() {
                            ui.painter().rect_filled(
                                close_r,
                                CornerRadius::ZERO,
                                Color32::from_rgb(196, 54, 48),
                            );
                        }
                        paint_icon(
                            ui.painter(),
                            Rect::from_center_size(close_r.center(), Vec2::splat(14.0)),
                            Icon::WinClose,
                            if close_resp.hovered() {
                                Color32::WHITE
                            } else {
                                p.text_secondary
                            },
                        );
                        if close_resp.on_hover_text("关闭").clicked() {
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }

                        // Maximize / Restore button
                        let (max_r, max_resp) =
                            ui.allocate_exact_size(Vec2::new(42.0, 38.0), Sense::click());
                        if max_resp.hovered() {
                            ui.painter()
                                .rect_filled(max_r, CornerRadius::ZERO, p.bg_subtle);
                        }
                        paint_icon(
                            ui.painter(),
                            Rect::from_center_size(max_r.center(), Vec2::splat(14.0)),
                            if is_maximized {
                                Icon::WinRestore
                            } else {
                                Icon::WinMax
                            },
                            p.text_secondary,
                        );
                        if max_resp
                            .on_hover_text(if is_maximized { "还原" } else { "最大化" })
                            .clicked()
                        {
                            ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_maximized));
                        }

                        // Minimize button
                        let (min_r, min_resp) =
                            ui.allocate_exact_size(Vec2::new(42.0, 38.0), Sense::click());
                        if min_resp.hovered() {
                            ui.painter()
                                .rect_filled(min_r, CornerRadius::ZERO, p.bg_subtle);
                        }
                        paint_icon(
                            ui.painter(),
                            Rect::from_center_size(min_r.center(), Vec2::splat(14.0)),
                            Icon::WinMin,
                            p.text_secondary,
                        );
                        if min_resp.on_hover_text("最小化").clicked() {
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                        }

                        // Dark / Light Theme Toggle button
                        let (th_r, th_resp) =
                            ui.allocate_exact_size(Vec2::new(38.0, 38.0), Sense::click());
                        if th_resp.hovered() {
                            ui.painter()
                                .rect_filled(th_r, CornerRadius::ZERO, p.bg_subtle);
                        }
                        let dark_now = theme::is_dark();
                        paint_icon(
                            ui.painter(),
                            Rect::from_center_size(th_r.center(), Vec2::splat(15.0)),
                            if dark_now { Icon::Sun } else { Icon::Moon },
                            if th_resp.hovered() {
                                p.accent
                            } else {
                                p.text_secondary
                            },
                        );
                        if th_resp
                            .on_hover_text(if dark_now {
                                "切换为浅色纸墨模式"
                            } else {
                                "切换为暗黑松烟模式"
                            })
                            .clicked()
                        {
                            let next = !dark_now;
                            self.config.dark_mode = next;
                            let _ = self.config.save(&self.config_path);
                            theme::apply_theme(ctx, next);
                        }
                    });
                });
            });
    }
    fn ui_chat_tab(&mut self, ctx: &egui::Context) {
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
                                            if contact_row(
                                                ui, row_w, c, is_sel, avatar_id, ts, preview,
                                                indented, "",
                                            ) {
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
                if let Some((wxid, name)) = clicked {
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
                            let chat_search_lbl = if bar_w >= 490.0 { "搜本会话" } else { "搜索" };
                            let right_reserve = if bar_w >= 490.0 { 334.0 } else { 304.0 };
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
                                            if is_group {
                                                let av_wxid = if m.is_sender {
                                                    my_wxid.as_str()
                                                } else {
                                                    m.sender_id.as_str()
                                                };
                                                let clip = ui.clip_rect();
                                                let cy = ui.cursor().top();
                                                let near_view =
                                                    cy >= clip.top() - 400.0 && cy <= clip.bottom() + 400.0;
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
                                                let group_bubble_w =
                                                    (bubble_max_w - 42.0).max(140.0);
                                                let row_layout = if m.is_sender {
                                                    egui::Layout::right_to_left(egui::Align::TOP)
                                                } else {
                                                    egui::Layout::left_to_right(egui::Align::TOP)
                                                };
                                                ui.with_layout(row_layout, |ui| {
                                                    paint_small_avatar(
                                                        ui,
                                                        30.0,
                                                        av_tex,
                                                        &m.display_name,
                                                        m.is_sender,
                                                    );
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
                                                                group_bubble_w,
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
                                            } else {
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
                                                            bubble_max_w,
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
                                            }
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

    fn build_group_member_options(&self) -> Vec<(String, String, String)> {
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

                        // Export scope filter box: Date + Custom Range + Type + Group Member + Keyword
                        Frame::new()
                            .fill(p.bg_app)
                            .corner_radius(CornerRadius::same(RADIUS_MD))
                            .stroke(Stroke::new(1.0_f32, p.border_hairline))
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                let box_w = (inner_w - 20.0).max(160.0);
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

                        ui.add_space(8.0);

                        // Scrollable 9-format one-click export list
                        let used_overhead = 256.0
                            + if is_group { 42.0 } else { 0.0 }
                            + if self.chat_export_date_preset == ChatDatePreset::Custom { 68.0 } else { 0.0 }
                            + if self.chat_export_member_picker_open { 200.0 } else { 0.0 };
                        let list_max_h = (max_h - used_overhead).max(120.0);
                        ScrollArea::vertical()
                            .id_salt("chat_export_formats_scroll")
                            .max_height(list_max_h)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                let row_w = (inner_w - 6.0).max(200.0);
                                ui.spacing_mut().item_spacing.y = 3.0;
                                for fmt in ExportFormatChoice::ALL {
                                    if export_menu_row(ui, row_w, fmt, !self.busy) {
                                        export_fmt_clicked = Some(fmt);
                                    }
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

                        // Inline export progress / result banner
                        if self.busy || !self.export_log.is_empty() {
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

    fn ui_stats_tab(&mut self, ctx: &egui::Context) {
        let p = theme::palette();
        let mut need_requery = false;
        let mut jump_to_chat_stats: Option<(String, String)> = None;
        let mut open_preview: Option<(StatsPreviewTarget, StatsTypeFilter)> = None;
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
                                 jump_stats: &mut Option<(String, String)>,
                                 open_prev: &mut Option<(StatsPreviewTarget, StatsTypeFilter)>| {
                                    fixed_card(ui, w, |ui| {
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
                                                ScrollArea::vertical()
                                                    .id_salt("stats_top_chats_scroll")
                                                    .min_scrolled_height(520.0)
                                                    .max_height(520.0)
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
                                                ScrollArea::vertical()
                                                    .id_salt("stats_speakers_scroll")
                                                    .min_scrolled_height(480.0)
                                                    .max_height(480.0)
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

                                                            let (row_r, resp) =
                                                                ui.allocate_exact_size(
                                                                    Vec2::new(row_w, 54.0),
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
                                                                        scope_chat,
                                                                    },
                                                                    speaker_preview_type,
                                                                ));
                                                            }
                                                            ui.add_space(2.0);
                                                        }
                                                    });
                                            }
                                        }
                                    });
                                };

                            let render_types = |ui: &mut egui::Ui, w: f32| {
                                fixed_card(ui, w, |ui| {
                                    let bar_w = (w - 40.0).max(120.0);
                                    ui.label(
                                        RichText::new("消息类型构成")
                                            .size(14.5)
                                            .strong()
                                            .color(p.text_primary),
                                    );
                                    ui.add_space(10.0);
                                    let tot = report.total_messages.max(1) as f32;
                                    for (idx, (k, v)) in
                                        report.type_counts.iter().take(7).enumerate()
                                    {
                                        let ratio = (*v as f32) / tot;
                                        let pct = (ratio * 100.0).round() as usize;
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(k).size(12.0).color(p.text_primary),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format!("{v} ({pct}%)"))
                                                            .size(11.5)
                                                            .color(p.text_muted),
                                                    );
                                                },
                                            );
                                        });
                                        let (bar_r, _) = ui.allocate_exact_size(
                                            Vec2::new(bar_w, 4.0),
                                            Sense::hover(),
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
                                        let col = if idx == 0 {
                                            p.accent
                                        } else {
                                            p.text_muted
                                        };
                                        ui.painter().rect_filled(
                                            fill_r,
                                            CornerRadius::same(2),
                                            col,
                                        );
                                        ui.add_space(5.0);
                                    }
                                });
                            };

                            let mut clicked_month: Option<String> = None;
                            let render_monthly =
                                |app: &mut FolioApp, ui: &mut egui::Ui, w: f32, out_month: &mut Option<String>| {
                                    fixed_card(ui, w, |ui| {
                                        let inner_w = (w - 40.0).max(160.0);
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new("月度消息趋势")
                                                    .size(14.5)
                                                    .strong()
                                                    .color(p.text_primary),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new("点击柱条查看当月排行")
                                                            .size(11.0)
                                                            .color(p.text_muted),
                                                    );
                                                },
                                            );
                                        });
                                        ui.add_space(8.0);
                                        if let Some(ym) = paint_monthly_chart(
                                            ui,
                                            "stats_global_monthly",
                                            &report.monthly_counts,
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
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;
                                    render_leaderboard(
                                        self,
                                        ui,
                                        left_w,
                                        &mut jump_to_chat_stats,
                                        &mut open_preview,
                                    );
                                    ui.vertical(|ui| {
                                        ui.set_min_width(right_w);
                                        ui.set_max_width(right_w);
                                        render_types(ui, right_w);
                                        ui.add_space(12.0);
                                        render_monthly(self, ui, right_w, &mut clicked_month);
                                    });
                                });
                            } else {
                                render_leaderboard(
                                    self,
                                    ui,
                                    page_w,
                                    &mut jump_to_chat_stats,
                                    &mut open_preview,
                                );
                                ui.add_space(12.0);
                                render_types(ui, page_w);
                                ui.add_space(12.0);
                                render_monthly(self, ui, page_w, &mut clicked_month);
                            }
                            if let Some(ym) = clicked_month
                                && let Some((ms, me)) = month_to_date_bounds(&ym)
                            {
                                self.push_stats_history();
                                self.stats_date_preset = StatsDatePreset::Custom;
                                self.stats_start_date = ms;
                                self.stats_end_date = me;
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
            self.stats_focus_date = None;
            self.stats_focus_weekday_hour = None;
            self.trigger_stats_query();
        } else if let Some((wxid, name)) = jump_to_chat_stats {
            self.open_conversation_stats(wxid, name);
        } else if need_requery {
            self.trigger_stats_query();
        }
    }

    /// Standalone Conversation Statistics Modal opened directly from the chat header
    /// without leaving the Chat tab or overwriting the Global Statistics tab state.
    fn ui_chat_stats_modal(&mut self, ctx: &egui::Context) {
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

        if !self.stats_preview_open
            && self.lightbox_path.is_none()
            && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            close_now = true;
        }

        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("folio_chat_stats_backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (_, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(115));
                if !opened_this_frame
                    && !self.stats_preview_open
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

        egui::Area::new(egui::Id::new("folio_chat_stats_modal"))
            .order(egui::Order::Middle)
            .fixed_pos(modal_pos)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.bg_app)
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

                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = col_gap;

                                    // Left: Speakers leaderboard
                                    Frame::new()
                                        .fill(p.bg_surface)
                                        .corner_radius(CornerRadius::same(RADIUS_MD))
                                        .stroke(Stroke::new(1.0_f32, p.border_hairline))
                                        .inner_margin(Margin::same(14))
                                        .show(ui, |ui| {
                                            ui.vertical(|ui| {
                                                ui.set_min_width(left_w - 28.0);
                                                ui.set_max_width(left_w - 28.0);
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
                                                egui::ScrollArea::vertical()
                                                    .id_salt("chat_stats_modal_speakers")
                                                    .min_scrolled_height(320.0)
                                                    .max_height(360.0)
                                                    .auto_shrink([false, false])
                                                    .show(ui, |ui| {
                                                        for (idx, sp) in
                                                            report.speakers.iter().take(60).enumerate()
                                                        {
                                                            let frac =
                                                                sp.total as f32 / max_sp as f32;
                                                            let row_w = ui.available_width();
                                                            let (row_r, row_resp) = ui
                                                                .allocate_exact_size(
                                                                    Vec2::new(row_w, 42.0),
                                                                    Sense::click(),
                                                                );
                                                            if row_resp.hovered() {
                                                                ui.ctx().set_cursor_icon(
                                                                    egui::CursorIcon::PointingHand,
                                                                );
                                                                ui.painter().rect_filled(
                                                                    row_r,
                                                                    CornerRadius::same(RADIUS_SM),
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
                                                                .get_avatar(av_key, self.db.as_ref());
                                                            let av_rect = Rect::from_center_size(
                                                                pos2(
                                                                    row_r.left() + 40.0,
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
                                                                ui.painter().circle_filled(
                                                                    av_rect.center(),
                                                                    12.0,
                                                                    p.accent_soft,
                                                                );
                                                                let ch: String = sp
                                                                    .name
                                                                    .chars()
                                                                    .next()
                                                                    .map(|c| c.to_string())
                                                                    .unwrap_or_else(|| "友".into());
                                                                ui.painter().text(
                                                                    av_rect.center(),
                                                                    Align2::CENTER_CENTER,
                                                                    ch,
                                                                    FontId::proportional(11.0),
                                                                    p.accent,
                                                                );
                                                            }
                                                            let text_left = row_r.left() + 60.0;
                                                            let right_edge = row_r.right() - 10.0;
                                                            let pct = if total > 0 {
                                                                (sp.total as f64 * 100.0
                                                                    / total as f64)
                                                                    .round()
                                                                    as usize
                                                            } else {
                                                                0
                                                            };
                                                            let stat_str =
                                                                format!("{} 条 ({pct}%)", sp.total);
                                                            ui.painter().text(
                                                                pos2(
                                                                    right_edge,
                                                                    row_r.top() + 13.0,
                                                                ),
                                                                Align2::RIGHT_CENTER,
                                                                &stat_str,
                                                                FontId::monospace(11.5),
                                                                p.accent,
                                                            );
                                                            let name_clip = Rect::from_min_max(
                                                                pos2(text_left, row_r.top()),
                                                                pos2(
                                                                    (right_edge - 96.0)
                                                                        .max(text_left + 40.0),
                                                                    row_r.top() + 26.0,
                                                                ),
                                                            );
                                                            ui.painter()
                                                                .with_clip_rect(name_clip)
                                                                .text(
                                                                    pos2(
                                                                        text_left,
                                                                        row_r.top() + 13.0,
                                                                    ),
                                                                    Align2::LEFT_CENTER,
                                                                    &sp.name,
                                                                    FontId::proportional(12.5),
                                                                    p.text_primary,
                                                                );
                                                            let bar_w =
                                                                (right_edge - text_left).max(40.0);
                                                            let bar_bg = Rect::from_min_size(
                                                                pos2(text_left, row_r.bottom() - 9.0),
                                                                Vec2::new(bar_w, 4.0),
                                                            );
                                                            ui.painter().rect_filled(
                                                                bar_bg,
                                                                CornerRadius::same(2),
                                                                p.bg_app,
                                                            );
                                                            let bar_fg = Rect::from_min_size(
                                                                bar_bg.min,
                                                                Vec2::new(
                                                                    (bar_w * frac).max(3.0),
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
                                                                open_speaker_preview = Some((
                                                                    sp.wxid.clone(),
                                                                    sp.name.clone(),
                                                                    sp.is_me,
                                                                ));
                                                            }
                                                            ui.add_space(3.0);
                                                        }
                                                    });
                                            }
                                            });
                                        });

                                    // Right: Type Breakdown + Monthly Trend
                                    ui.vertical(|ui| {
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
                                                ui.label(
                                                    RichText::new("消息类型构成")
                                                        .size(13.5)
                                                        .strong()
                                                        .color(p.text_primary),
                                                );
                                                ui.add_space(8.0);
                                                let max_t = report
                                                    .type_counts
                                                    .first()
                                                    .map(|(_, c)| *c)
                                                    .unwrap_or(1)
                                                    .max(1);
                                                let bar_full = (right_w - 28.0).max(80.0);
                                                for (i, (label, cnt)) in
                                                    report.type_counts.iter().take(7).enumerate()
                                                {
                                                    let pct = if total > 0 {
                                                        (*cnt as f64 * 100.0 / total as f64).round()
                                                            as usize
                                                    } else {
                                                        0
                                                    };
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            RichText::new(label)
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
                                                                        "{cnt} ({pct}%)"
                                                                    ))
                                                                    .size(11.5)
                                                                    .color(p.text_muted),
                                                                );
                                                            },
                                                        );
                                                    });
                                                    let (br, _) = ui.allocate_exact_size(
                                                        Vec2::new(bar_full, 5.0),
                                                        Sense::hover(),
                                                    );
                                                    ui.painter().rect_filled(
                                                        br,
                                                        CornerRadius::same(2),
                                                        p.bg_app,
                                                    );
                                                    let fw = (bar_full
                                                        * (*cnt as f32 / max_t as f32))
                                                        .max(3.0);
                                                    ui.painter().rect_filled(
                                                        Rect::from_min_size(
                                                            br.min,
                                                            Vec2::new(fw, 5.0),
                                                        ),
                                                        CornerRadius::same(2),
                                                        if i == 0 {
                                                            p.accent
                                                        } else {
                                                            p.border_strong
                                                        },
                                                    );
                                                    ui.add_space(5.0);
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
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.label(
                                                                RichText::new(
                                                                    "点击柱条查看当月排行",
                                                                )
                                                                .size(11.0)
                                                                .color(p.text_muted),
                                                            );
                                                        },
                                                    );
                                                });
                                                ui.add_space(8.0);
                                                if let Some(ym) = paint_monthly_chart(
                                                    ui,
                                                    "chat_stats_modal_monthly",
                                                    &report.monthly_counts,
                                                    (right_w - 28.0).max(160.0),
                                                    156.0,
                                                    &mut self.chat_stats_monthly_range,
                                                    &mut self.chat_stats_monthly_start,
                                                    &mut self.chat_stats_monthly_end,
                                                ) {
                                                    if let Some((s, e)) = month_to_date_bounds(&ym)
                                                    {
                                                        self.chat_stats_modal_date_preset =
                                                            StatsDatePreset::Custom;
                                                        self.chat_stats_modal_start_date = s;
                                                        self.chat_stats_modal_end_date = e;
                                                        requery_now = true;
                                                    }
                                                }
                                            });
                                    });
                                });
                            });
                    });
            });

        if close_now {
            self.chat_stats_modal_open = false;
        } else if open_full_stats_tab {
            self.chat_stats_modal_open = false;
            self.open_conversation_stats(chat_wxid, chat_name);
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
    fn ui_stats_preview_modal(&mut self, ctx: &egui::Context) {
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
        egui::Area::new(egui::Id::new("folio_stats_preview_backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (_, bg_resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(115));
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
                    .fill(p.bg_surface)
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

    fn ui_export_tab(&mut self, ctx: &egui::Context) {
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
                                            RichText::new("支持 JSON / CSV")
                                                .size(11.0)
                                                .color(p.text_secondary),
                                        );
                                    });
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "支持导入单个会话归档（可一次多选）或整个导出目录；导入后会自动保存到本地并显示在「会话记录」左侧列表，无需连接微信数据库即可浏览。",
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
                                        .set_title("选择要导入的会话归档（可多选）")
                                        .add_filter("Folio / MemoTrace 归档", &["json", "csv"])
                                        .pick_files()
                                {
                                    self.trigger_import_files(files);
                                }
                                if secondary_button(ui, "导入整个目录…").clicked()
                                    && !self.busy
                                    && let Some(dir) = rfd::FileDialog::new()
                                        .set_title("选择包含 JSON / CSV 会话归档的目录")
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

    fn trigger_single_chat_export(&mut self, fmt_choice: ExportFormatChoice) {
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

        self.export_format = fmt_choice;
        self.busy = true;
        self.last_error = false;
        self.status_text = format!("正在导出 {}…", fmt_choice.badge());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let opts = ExportOptions {
                output_dir: out_dir,
                template_html_path: tpl.exists().then_some(tpl),
                pdf_template_html_path: pdf_tpl.exists().then_some(pdf_tpl),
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

    fn trigger_export(&mut self) {
        let Some(db) = self.db.clone() else { return };
        let fmt = self.export_format.to_exporter_fmt();
        let fmt_badge = self.export_format.badge();
        let out_dir = PathBuf::from(&self.config.output_dir);
        let res_dir = PathBuf::from(&self.config.resources_dir);
        let tpl = res_dir.join("template.html");
        let pdf_tpl = res_dir.join("pdf_template.html");

        self.busy = true;
        self.last_error = false;
        self.status_text = format!("正在备份全部联系人（{fmt_badge}）…");
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let opts = ExportOptions {
                output_dir: out_dir,
                template_html_path: tpl.exists().then_some(tpl),
                pdf_template_html_path: pdf_tpl.exists().then_some(pdf_tpl),
                ..ExportOptions::default()
            };
            let res = wx_exporter::batch::export_all_contacts(db.as_ref(), fmt, &opts)
                .map(|paths| {
                    format!(
                        "全部联系人备份完成（{fmt_badge}），共生成 {} 个文件",
                        paths.len()
                    )
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(BgResult::ExportFinished(res));
        });
    }

    fn ui_tools_tab(&mut self, ctx: &egui::Context) {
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

    fn ui_about_tab(&mut self, ctx: &egui::Context) {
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
                                let bytes = include_bytes!("../../../assets/folio-icon.png");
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

    fn ui_settings_tab(&mut self, ctx: &egui::Context) {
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
    fn ui_lightbox_overlay(&mut self, ctx: &egui::Context) {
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

/// Multi-word & subsequence fuzzy matcher (case-insensitive, expects lowercase args).
fn fuzzy_contains(haystack: &str, query: &str) -> bool {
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
fn paint_small_avatar(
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
fn global_section_header(ui: &mut egui::Ui, width: f32, title: &str, count: usize) {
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
fn paint_chevron(painter: &egui::Painter, center: Pos2, up: bool, color: Color32) {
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
fn dropdown_secondary_button(ui: &mut egui::Ui, label: &str, open: bool) -> egui::Response {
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
fn export_menu_row(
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
fn filter_pill(ui: &mut egui::Ui, label: &str, active: bool) -> bool {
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
fn render_member_picker(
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

fn member_picker_row(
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
fn format_search_snippet(m: &Message, query: &str) -> String {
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
fn paint_clipped_highlighted_text(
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
fn env_detail_row(ui: &mut egui::Ui, label: &str, value: &str, openable_path: bool) {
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
fn chat_search_hit_card(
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
fn dropdown_msg_row(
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

fn format_short_time(ts: i64) -> String {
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
fn compact_sort_btn(ui: &mut egui::Ui, sort: ContactSort, height: f32) -> bool {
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
fn compact_refresh_btn(ui: &mut egui::Ui, height: f32) -> bool {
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
fn service_folder_row(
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
fn contact_row(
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

fn form_input_width(page_w: f32, with_browse_btn: bool) -> f32 {
    let card_inner = (page_w - 40.0).max(120.0);
    let stacked = card_inner < 400.0;
    let label_reserve = if stacked { 0.0 } else { 112.0 };
    let btn_reserve = if with_browse_btn { 84.0 } else { 0.0 };
    (card_inner - label_reserve - btn_reserve).max(96.0)
}

fn form_row(ui: &mut egui::Ui, label: &str, add_field: impl FnOnce(&mut egui::Ui)) {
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

fn folder_row(ui: &mut egui::Ui, label: &str, value: &mut String, input_w: f32) {
    form_row(ui, label, |ui| {
        styled_input(ui, value, "选择目录", input_w, false);
        if secondary_button(ui, "选择").clicked()
            && let Some(dir) = rfd::FileDialog::new().pick_folder()
        {
            *value = dir.display().to_string();
        }
    });
}

fn format_compact_num(n: usize) -> String {
    if n >= 100_000_000 {
        format!("{:.2}亿", n as f64 / 100_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}万", n as f64 / 10_000.0)
    } else {
        n.to_string()
    }
}

fn kpi_card_sub(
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

fn paint_avatar_in_rect(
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

/// 5-step archival forest-ink heatmap palette adapted for both Light & Dark themes.
fn heatmap_cell_color(count: usize, max_val: usize) -> Color32 {
    let dark = theme::is_dark();
    if count == 0 || max_val == 0 {
        return if dark {
            Color32::from_rgb(38, 36, 32)
        } else {
            Color32::from_rgb(235, 233, 226)
        };
    }
    let ratio = (count as f32 / max_val as f32).clamp(0.0, 1.0);
    if dark {
        if ratio < 0.20 {
            Color32::from_rgb(26, 56, 43)
        } else if ratio < 0.45 {
            Color32::from_rgb(35, 92, 67)
        } else if ratio < 0.72 {
            Color32::from_rgb(48, 134, 96)
        } else {
            Color32::from_rgb(72, 184, 134)
        }
    } else if ratio < 0.20 {
        Color32::from_rgb(207, 232, 219)
    } else if ratio < 0.45 {
        Color32::from_rgb(138, 198, 169)
    } else if ratio < 0.72 {
        Color32::from_rgb(64, 149, 111)
    } else {
        Color32::from_rgb(30, 107, 75)
    }
}

fn paint_heatmap_legend(ui: &mut egui::Ui) {
    let p = theme::palette();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        ui.label(RichText::new("多").size(10.5).color(p.text_muted));
        for level in [100usize, 60, 35, 10, 0] {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            ui.painter().rect_filled(
                r,
                CornerRadius::same(2),
                heatmap_cell_color(level, 100),
            );
        }
        ui.label(RichText::new("少").size(10.5).color(p.text_muted));
    });
}

/// Full-year (Jan–Dec) interactive calendar heatmap strictly constrained to `avail_w`.
/// Clicking any day cell returns `Some(date)` to drill down leaderboards & stats to that exact day.
fn paint_year_calendar_heatmap(
    ui: &mut egui::Ui,
    year: i32,
    daily: &BTreeMap<NaiveDate, usize>,
    avail_w: f32,
    selected_date: Option<NaiveDate>,
) -> Option<NaiveDate> {
    let p = theme::palette();
    let jan1 = NaiveDate::from_ymd_opt(year, 1, 1)?;
    let dec31 = NaiveDate::from_ymd_opt(year, 12, 31)?;
    let jan1_offset = jan1.weekday().num_days_from_monday() as i64;
    let start_monday = jan1 - chrono::Duration::days(jan1_offset);
    let total_days = (dec31 - start_monday).num_days() + 1;
    let weeks = ((total_days + 6) / 7) as usize;

    let left_margin = 24.0_f32;
    let top_margin = 18.0_f32;
    let gap = 2.5_f32;
    let usable_w = (avail_w - left_margin - 2.0).max(120.0);
    let cell = ((usable_w / weeks.max(1) as f32) - gap).clamp(4.0, 14.0);
    let pitch = cell + gap;
    let total_h = top_margin + 7.0 * pitch + 2.0;

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, total_h), Sense::click());
    let max_val = daily
        .range(jan1..=dec31)
        .map(|(_, &c)| c)
        .max()
        .unwrap_or(1)
        .max(1);

    for (row, lbl) in [(0usize, "一"), (2, "三"), (4, "五"), (6, "日")] {
        let cy = rect.top() + top_margin + row as f32 * pitch + cell * 0.5;
        ui.painter().text(
            pos2(rect.left() + left_margin - 6.0, cy),
            Align2::RIGHT_CENTER,
            lbl,
            FontId::proportional(10.0),
            p.text_muted,
        );
    }

    let hover_pos = resp.hover_pos();
    let interact_pos = resp.interact_pointer_pos().or(hover_pos);
    let mut hovered_tip: Option<String> = None;
    let mut hovered_date: Option<NaiveDate> = None;
    let mut last_month = 0u32;
    let wd_names = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

    for w in 0..weeks {
        let x = rect.left() + left_margin + w as f32 * pitch;
        let col_monday = start_monday + chrono::Duration::days(w as i64 * 7);
        for d in 0..7usize {
            let date = col_monday + chrono::Duration::days(d as i64);
            if date.year() == year && date.month() != last_month {
                last_month = date.month();
                if pitch * 2.0 >= 11.0 {
                    ui.painter().text(
                        pos2(x, rect.top() + 8.0),
                        Align2::LEFT_CENTER,
                        format!("{}月", date.month()),
                        FontId::proportional(9.5),
                        p.text_muted,
                    );
                }
                break;
            }
        }
        for d in 0..7usize {
            let date = col_monday + chrono::Duration::days(d as i64);
            if date.year() != year {
                continue;
            }
            let y = rect.top() + top_margin + d as f32 * pitch;
            let cell_r = Rect::from_min_size(pos2(x, y), Vec2::splat(cell));
            let cnt = daily.get(&date).copied().unwrap_or(0);
            let is_selected = selected_date == Some(date);
            ui.painter().rect_filled(
                cell_r,
                CornerRadius::same(2),
                heatmap_cell_color(cnt, max_val),
            );
            if is_selected {
                ui.painter().rect_stroke(
                    cell_r.expand(0.5),
                    CornerRadius::same(2),
                    Stroke::new(1.8_f32, p.accent),
                    StrokeKind::Outside,
                );
            }
            if interact_pos.is_some_and(|hp| cell_r.expand(1.25).contains(hp)) {
                hovered_date = Some(date);
                if !is_selected {
                    ui.painter().rect_stroke(
                        cell_r,
                        CornerRadius::same(2),
                        Stroke::new(1.2_f32, p.text_primary),
                        StrokeKind::Outside,
                    );
                }
                let action_hint = if is_selected {
                    "再次点击恢复全部"
                } else {
                    "点击查看当日排行统计"
                };
                hovered_tip = Some(format!(
                    "{} ({}) · {} 条消息 · {action_hint}",
                    date.format("%Y-%m-%d"),
                    wd_names[d],
                    cnt
                ));
            }
        }
    }

    let clicked = resp.clicked();
    if let Some(tip) = hovered_tip {
        resp.on_hover_text(tip);
    }
    if clicked { hovered_date } else { None }
}

/// 7×24 Weekday × Hour interactive activity heatmap matrix strictly constrained to `avail_w`.
/// Clicking any `(weekday, hour)` cell returns `Some((wd, h))` to filter leaderboards to that time slot.
fn paint_weekday_hour_heatmap(
    ui: &mut egui::Ui,
    matrix: &[[usize; 24]; 7],
    avail_w: f32,
    selected_slot: Option<(usize, usize)>,
) -> Option<(usize, usize)> {
    let p = theme::palette();
    let left_margin = 34.0_f32;
    let bottom_margin = 20.0_f32;
    let gap = 3.0_f32;
    let usable_w = (avail_w - left_margin - 2.0).max(160.0);
    let cell_w = ((usable_w / 24.0) - gap).clamp(6.0, 34.0);
    let cell_h = 18.0_f32;
    let pitch_x = cell_w + gap;
    let pitch_y = cell_h + gap;
    let total_h = 7.0 * pitch_y + bottom_margin;

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, total_h), Sense::click());
    let max_val = matrix
        .iter()
        .flat_map(|r| r.iter())
        .copied()
        .max()
        .unwrap_or(1)
        .max(1);

    let wd_names = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
    let interact_pos = resp.interact_pointer_pos().or(resp.hover_pos());
    let mut hovered_tip: Option<String> = None;
    let mut hovered_slot: Option<(usize, usize)> = None;

    for (wd, row) in matrix.iter().enumerate() {
        let y = rect.top() + wd as f32 * pitch_y;
        ui.painter().text(
            pos2(rect.left() + left_margin - 6.0, y + cell_h * 0.5),
            Align2::RIGHT_CENTER,
            wd_names[wd],
            FontId::proportional(10.5),
            p.text_muted,
        );
        for (h, &cnt) in row.iter().enumerate() {
            let x = rect.left() + left_margin + h as f32 * pitch_x;
            let cell_r = Rect::from_min_size(pos2(x, y), Vec2::new(cell_w, cell_h));
            let is_selected = selected_slot == Some((wd, h));
            ui.painter()
                .rect_filled(cell_r, CornerRadius::same(3), heatmap_cell_color(cnt, max_val));
            if is_selected {
                ui.painter().rect_stroke(
                    cell_r.expand(0.5),
                    CornerRadius::same(3),
                    Stroke::new(1.8_f32, p.accent),
                    StrokeKind::Outside,
                );
            }
            if interact_pos.is_some_and(|hp| cell_r.expand(1.5).contains(hp)) {
                hovered_slot = Some((wd, h));
                if !is_selected {
                    ui.painter().rect_stroke(
                        cell_r,
                        CornerRadius::same(3),
                        Stroke::new(1.2_f32, p.text_primary),
                        StrokeKind::Outside,
                    );
                }
                let action_hint = if is_selected {
                    "再次点击恢复全部"
                } else {
                    "点击查看该时段排行统计"
                };
                hovered_tip = Some(format!(
                    "{} {:02}:00–{:02}:59 · {} 条消息 · {action_hint}",
                    wd_names[wd], h, h, cnt
                ));
            }
        }
    }

    for h in 0..24usize {
        if h % 3 == 0 || h == 23 {
            let cx = rect.left() + left_margin + h as f32 * pitch_x + cell_w * 0.5;
            ui.painter().text(
                pos2(cx, rect.top() + 7.0 * pitch_y + 10.0),
                Align2::CENTER_CENTER,
                format!("{h:02}"),
                FontId::monospace(10.0),
                p.text_muted,
            );
        }
    }

    let clicked = resp.clicked();
    if let Some(tip) = hovered_tip {
        resp.on_hover_text(tip);
    }
    if clicked { hovered_slot } else { None }
}

/// Convert `"YYYY-MM"` into inclusive `("YYYY-MM-01", "YYYY-MM-DD")` bounds.
fn month_to_date_bounds(ym: &str) -> Option<(String, String)> {
    let (ys, ms) = ym.split_once('-')?;
    let y: i32 = ys.parse().ok()?;
    let m: u32 = ms.parse().ok()?;
    if !(1..=12).contains(&m) {
        return None;
    }
    let last_day = days_in_month(y, m);
    Some((
        format!("{y:04}-{m:02}-01"),
        format!("{y:04}-{m:02}-{last_day:02}"),
    ))
}

/// Interactive monthly trend vertical bar chart with Y-axis ticks, rich hover details,
/// click-to-jump monthly ranking, and customizable date-range controls below the chart.
/// Returns `Some("YYYY-MM")` when the user clicks a month bar.
#[allow(clippy::too_many_arguments)]
fn paint_monthly_chart(
    ui: &mut egui::Ui,
    id_salt: &str,
    monthly: &[(String, usize)],
    chart_w: f32,
    chart_h: f32,
    range: &mut MonthlyChartRange,
    custom_start: &mut String,
    custom_end: &mut String,
) -> Option<String> {
    let p = theme::palette();
    if monthly.is_empty() {
        ui.label(RichText::new("暂无月度数据").size(12.5).color(p.text_muted));
        return None;
    }

    // Initialize custom bounds to the full available span if empty
    if custom_start.is_empty()
        && let Some((first, _)) = monthly.first()
    {
        *custom_start = first.clone();
    }
    if custom_end.is_empty()
        && let Some((last, _)) = monthly.last()
    {
        *custom_end = last.clone();
    }

    let slice: Vec<&(String, usize)> = match *range {
        MonthlyChartRange::Last6 => monthly
            .iter()
            .skip(monthly.len().saturating_sub(6))
            .collect(),
        MonthlyChartRange::Last12 => monthly
            .iter()
            .skip(monthly.len().saturating_sub(12))
            .collect(),
        MonthlyChartRange::Last24 => monthly
            .iter()
            .skip(monthly.len().saturating_sub(24))
            .collect(),
        MonthlyChartRange::All => monthly.iter().collect(),
        MonthlyChartRange::Custom => {
            let s = custom_start.as_str();
            let e = custom_end.as_str();
            let (lo, hi) = if !s.is_empty() && !e.is_empty() && s > e {
                (e, s)
            } else {
                (s, e)
            };
            monthly
                .iter()
                .filter(|(ym, _)| {
                    (lo.is_empty() || ym.as_str() >= lo) && (hi.is_empty() || ym.as_str() <= hi)
                })
                .collect()
        }
    };

    let mut clicked_month: Option<String> = None;

    if slice.is_empty() {
        ui.label(
            RichText::new("当前自定义范围内暂无月度数据")
                .size(12.0)
                .color(p.text_muted),
        );
    } else {
        let chart_w = chart_w.max(160.0);
        let chart_h = chart_h.max(136.0);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(chart_w, chart_h), Sense::click());

        let plot = Rect::from_min_max(
            pos2(rect.left() + 44.0, rect.top() + 18.0),
            pos2(rect.right() - 8.0, rect.bottom() - 24.0),
        );
        let max_val = slice.iter().map(|(_, c)| *c).max().unwrap_or(1).max(1);
        let total_in_range: usize = slice.iter().map(|(_, c)| *c).sum();
        let peak_idx = slice
            .iter()
            .enumerate()
            .max_by_key(|(_, (_, c))| *c)
            .map(|(i, _)| i)
            .unwrap_or(0);

        // Y-axis vertical spine + 4 horizontal gridlines with numeric ticks
        ui.painter().line_segment(
            [pos2(plot.left(), plot.top()), pos2(plot.left(), plot.bottom())],
            Stroke::new(1.0_f32, p.border_strong),
        );
        for step in 0..=3 {
            let frac = step as f32 / 3.0;
            let y = plot.bottom() - plot.height() * frac;
            ui.painter().line_segment(
                [pos2(plot.left(), y), pos2(plot.right(), y)],
                Stroke::new(1.0_f32, p.border_hairline),
            );
            let tick_val = ((max_val as f32) * frac).round() as usize;
            ui.painter().text(
                pos2(plot.left() - 6.0, y),
                Align2::RIGHT_CENTER,
                format_compact_num(tick_val),
                FontId::monospace(10.0),
                p.text_muted,
            );
        }

        let n = slice.len().max(1);
        let slot_w = plot.width() / n as f32;
        let bar_w = (slot_w * 0.58).clamp(4.0, 24.0);
        let hover_pos: Option<Pos2> = resp.hover_pos();
        let mut hovered_idx: Option<usize> = None;
        let label_step = (n / 6).max(1);

        for (i, (ym, cnt)) in slice.iter().enumerate() {
            let cx = plot.left() + slot_w * (i as f32 + 0.5);
            let bh = if *cnt == 0 {
                2.0
            } else {
                ((*cnt as f32 / max_val as f32) * plot.height()).max(4.0)
            };
            let bar_r = Rect::from_min_max(
                pos2(cx - bar_w * 0.5, plot.bottom() - bh),
                pos2(cx + bar_w * 0.5, plot.bottom()),
            );
            let is_hovered = hover_pos.is_some_and(|hp| {
                hp.x >= cx - slot_w * 0.5
                    && hp.x < cx + slot_w * 0.5
                    && hp.y >= plot.top() - 8.0
                    && hp.y <= plot.bottom() + 4.0
            });
            if is_hovered {
                hovered_idx = Some(i);
                ui.painter().rect_filled(
                    Rect::from_min_max(
                        pos2(cx - slot_w * 0.45, plot.top()),
                        pos2(cx + slot_w * 0.45, plot.bottom()),
                    ),
                    CornerRadius::same(3),
                    p.accent_soft,
                );
            }
            let fill = if is_hovered {
                p.accent
            } else if i == peak_idx && *cnt > 0 {
                p.accent
            } else {
                p.chart_bar_muted
            };
            ui.painter().rect_filled(bar_r, CornerRadius::same(3), fill);

            if is_hovered {
                ui.painter().text(
                    pos2(cx, (bar_r.top() - 6.0).max(rect.top() + 8.0)),
                    Align2::CENTER_CENTER,
                    format_compact_num(*cnt),
                    FontId::monospace(10.0),
                    p.accent,
                );
            }

            if i % label_step == 0 || i + 1 == n {
                let short = if ym.len() >= 7 { &ym[2..7] } else { ym.as_str() };
                ui.painter().text(
                    pos2(cx, plot.bottom() + 12.0),
                    Align2::CENTER_CENTER,
                    short,
                    FontId::monospace(9.5),
                    p.text_muted,
                );
            }
        }

        if let Some(hi) = hovered_idx {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            let (ym, cnt) = slice[hi];
            let pct = if total_in_range > 0 {
                *cnt as f32 * 100.0 / total_in_range as f32
            } else {
                0.0
            };
            let mom_line = if hi > 0 {
                let prev = slice[hi - 1].1;
                let diff = *cnt as isize - prev as isize;
                if prev > 0 {
                    let rate = diff as f32 * 100.0 / prev as f32;
                    format!("\n较上月：{diff:+} 条（{rate:+.1}%）")
                } else {
                    format!("\n较上月：{diff:+} 条")
                }
            } else {
                String::new()
            };
            if resp.clicked() {
                clicked_month = Some(ym.clone());
            }
            resp.on_hover_text(format!(
                "{ym}\n消息数：{cnt} 条（占当前范围 {pct:.1}%）{mom_line}\n点击查看该月统计排行榜"
            ));
        }
    }

    // Customizable range selector directly below the chart
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
        ui.label(RichText::new("统计范围").size(11.0).color(p.text_muted));
        for (opt, label) in MonthlyChartRange::ALL {
            let active = *range == opt;
            let btn = egui::Button::new(
                RichText::new(label)
                    .size(11.5)
                    .color(if active { p.accent } else { p.text_secondary }),
            )
            .fill(if active { p.accent_soft } else { p.bg_subtle })
            .stroke(Stroke::new(
                1.0_f32,
                if active { p.accent } else { p.border_hairline },
            ))
            .corner_radius(CornerRadius::same(RADIUS_SM));
            if ui
                .add(btn)
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                *range = opt;
            }
        }
    });

    if *range == MonthlyChartRange::Custom {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            egui::ComboBox::from_id_salt(format!("{id_salt}_mstart"))
                .selected_text(custom_start.as_str())
                .width(86.0)
                .show_ui(ui, |ui| {
                    for (ym, _) in monthly {
                        ui.selectable_value(custom_start, ym.clone(), ym.as_str());
                    }
                });
            ui.label(RichText::new("至").size(11.5).color(p.text_muted));
            egui::ComboBox::from_id_salt(format!("{id_salt}_mend"))
                .selected_text(custom_end.as_str())
                .width(86.0)
                .show_ui(ui, |ui| {
                    for (ym, _) in monthly {
                        ui.selectable_value(custom_end, ym.clone(), ym.as_str());
                    }
                });
        });
    }

    clicked_month
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month >= 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let next_first = NaiveDate::from_ymd_opt(ny, nm, 1);
    let this_first = NaiveDate::from_ymd_opt(year, month, 1);
    match (this_first, next_first) {
        (Some(a), Some(b)) => (b - a).num_days().clamp(28, 31) as u32,
        _ => 30,
    }
}

/// Compact reusable numeric Year / Month / Day dropdown selector.
/// Returns `true` whenever the user selects a new year, month, or day.
fn numeric_date_picker(
    ui: &mut egui::Ui,
    id_salt: &str,
    date_str: &mut String,
    fallback: NaiveDate,
) -> bool {
    let cur = NaiveDate::parse_from_str(date_str.trim(), "%Y-%m-%d").unwrap_or(fallback);
    let mut y = cur.year();
    let mut m = cur.month();
    let mut d = cur.day();
    let max_year = Local::now().date_naive().year().max(y);
    let min_year = 2012.min(y);
    let mut changed = false;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let row_h = ui.spacing().interact_size.y.max(26.0);
        ui.spacing_mut().interact_size.y = row_h;

        egui::ComboBox::from_id_salt((id_salt, "year"))
            .width(74.0)
            .selected_text(format!("{y}年"))
            .show_ui(ui, |ui| {
                for yr in (min_year..=max_year).rev() {
                    if ui.selectable_value(&mut y, yr, format!("{yr}年")).changed() {
                        changed = true;
                    }
                }
            });

        egui::ComboBox::from_id_salt((id_salt, "month"))
            .width(58.0)
            .selected_text(format!("{m:02}月"))
            .show_ui(ui, |ui| {
                for mo in 1..=12u32 {
                    if ui
                        .selectable_value(&mut m, mo, format!("{mo:02}月"))
                        .changed()
                    {
                        changed = true;
                    }
                }
            });

        let max_d = days_in_month(y, m);
        if d > max_d {
            d = max_d;
            changed = true;
        }

        egui::ComboBox::from_id_salt((id_salt, "day"))
            .width(58.0)
            .selected_text(format!("{d:02}日"))
            .show_ui(ui, |ui| {
                for dy in 1..=max_d {
                    if ui
                        .selectable_value(&mut d, dy, format!("{dy:02}日"))
                        .changed()
                    {
                        changed = true;
                    }
                }
            });
    });

    if changed || date_str.trim().is_empty() {
        let clamped_d = d.min(days_in_month(y, m));
        if let Some(nd) = NaiveDate::from_ymd_opt(y, m, clamped_d) {
            let formatted = nd.format("%Y-%m-%d").to_string();
            if *date_str != formatted {
                *date_str = formatted;
            }
        }
    }
    changed
}

/// Three-dot pulsing indicator for async stats & leaderboard loading states.
fn paint_loading_dots(ui: &mut egui::Ui) {
    let p = theme::palette();
    let t = ui.ctx().input(|i| i.time);
    let (r, _) = ui.allocate_exact_size(Vec2::new(26.0, 14.0), Sense::hover());
    for i in 0..3 {
        let phase = (t * 4.2 - i as f64 * 0.75).sin();
        let alpha = ((phase * 0.5 + 0.5) * 200.0 + 55.0).clamp(55.0, 255.0) as u8;
        let radius = 2.2 + ((phase * 0.5 + 0.5) as f32) * 0.9;
        let cx = r.left() + 4.0 + i as f32 * 8.5;
        let cy = r.center().y;
        let col = Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), alpha);
        ui.painter().circle_filled(pos2(cx, cy), radius, col);
    }
}
