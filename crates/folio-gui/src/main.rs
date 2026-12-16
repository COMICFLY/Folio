#![allow(unused_imports)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod media;
mod state;
mod stats;
mod ui;

pub(crate) use media::{audio, images};
pub(crate) use ui::{cards, icons, theme};
use ui::widgets::paint_small_avatar;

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
        .with_transparent(true)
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
        [0.0, 0.0, 0.0, 0.0]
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
            || self.person_detail_loading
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
        apply_win11_glass_backdrop(is_maximized, self.config.dark_mode);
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
        if self.person_detail_open {
            self.ui_person_detail_modal(ctx);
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

/// Apply native Windows 11 DWM Acrylic Gaussian blur backdrop, rounded corners,
/// immersive dark mode, and theme-matched border color to our frameless window.
#[cfg(windows)]
fn apply_win11_glass_backdrop(maximized: bool, dark_mode: bool) {
    use std::sync::atomic::{AtomicU8, Ordering};

    static LAST_STATE: AtomicU8 = AtomicU8::new(0);
    let desired: u8 = 1 | if maximized { 2 } else { 0 } | if dark_mode { 4 } else { 0 };
    if LAST_STATE.load(Ordering::Relaxed) == desired {
        return;
    }

    #[repr(C)]
    struct Margins {
        cx_left_width: i32,
        cx_right_width: i32,
        cy_top_height: i32,
        cy_bottom_height: i32,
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
        fn DwmExtendFrameIntoClientArea(hwnd: isize, p_mar_inset: *const Margins) -> i32;
    }

    let title_w: Vec<u16> = "Folio · 拾笺\0".encode_utf16().collect();
    let hwnd = unsafe {
        let h = FindWindowW(std::ptr::null(), title_w.as_ptr());
        if h != 0 { h } else { GetActiveWindow() }
    };
    if hwnd == 0 {
        return;
    }

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWCP_ROUND: u32 = 2;
    const DWMSBT_TRANSIENTWINDOW: u32 = 3; // Acrylic Gaussian blur

    let margins = Margins {
        cx_left_width: -1,
        cx_right_width: -1,
        cy_top_height: -1,
        cy_bottom_height: -1,
    };
    let dark_val: i32 = if dark_mode { 1 } else { 0 };
    let corner_pref: u32 = if maximized { DWMWCP_DONOTROUND } else { DWMWCP_ROUND };
    let backdrop_type: u32 = DWMSBT_TRANSIENTWINDOW;
    // COLORREF is 0x00BBGGRR
    let border_color: u32 = if dark_mode { 0x003A_3834 } else { 0x00C8_C4BC };

    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const i32 as *const std::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_pref as *const u32 as *const std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop_type as *const u32 as *const std::ffi::c_void,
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
}
