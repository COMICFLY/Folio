//! Folio (拾笺) visual design system:
//! Cohesive Warm Stone (Light) & Pine-Soot Charcoal (Dark) archival palettes
//! paired with a single Forest Ink accent and `expansion = 0.0` for zero jitter.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin,
    RichText, Sense, Shadow, Stroke, Vec2, Visuals,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg_app: Color32,
    pub bg_sidebar: Color32,
    pub bg_surface: Color32,
    pub bg_subtle: Color32,
    pub bg_input: Color32,
    pub border_hairline: Color32,
    pub border_strong: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_soft: Color32,
    pub bubble_me: Color32,
    pub bubble_me_border: Color32,
    pub quote_me_bg: Color32,
    pub service_bg: Color32,
    pub service_fg: Color32,
    pub chart_bar_muted: Color32,
    pub status_ok: Color32,
    pub status_busy: Color32,
    pub status_idle: Color32,
    pub status_err: Color32,
    pub highlight_bg: Color32,
    pub highlight_fg: Color32,
    pub shadow_alpha: u8,
}

/// Light mode: Warm archival stone paper + Deep Forest Ink.
pub const LIGHT: Palette = Palette {
    bg_app: Color32::from_rgb(246, 245, 241),          // #F6F5F1
    bg_sidebar: Color32::from_rgb(240, 238, 232),      // #F0EEE8
    bg_surface: Color32::from_rgb(255, 255, 255),      // #FFFFFF
    bg_subtle: Color32::from_rgb(235, 232, 224),       // #EBE8E0
    bg_input: Color32::from_rgb(250, 249, 246),        // #FAF9F6
    border_hairline: Color32::from_rgb(227, 223, 214), // #E3DFD6
    border_strong: Color32::from_rgb(205, 200, 189),   // #CDC8BD
    text_primary: Color32::from_rgb(28, 25, 23),       // #1C1917
    text_secondary: Color32::from_rgb(87, 83, 78),     // #57534E
    text_muted: Color32::from_rgb(140, 134, 126),      // #8C867E
    accent: Color32::from_rgb(30, 107, 75),            // #1E6B4B
    accent_hover: Color32::from_rgb(23, 89, 61),       // #17593D
    accent_soft: Color32::from_rgb(232, 243, 237),     // #E8F3ED
    bubble_me: Color32::from_rgb(226, 242, 233),       // #E2F2E9
    bubble_me_border: Color32::from_rgb(202, 226, 213),// #CAE2D5
    quote_me_bg: Color32::from_rgb(211, 232, 220),     // #D3E8DC
    service_bg: Color32::from_rgb(241, 236, 224),      // #F1ECE0
    service_fg: Color32::from_rgb(138, 102, 52),       // #8A6634
    chart_bar_muted: Color32::from_rgb(209, 204, 193), // #D1CCC1
    status_ok: Color32::from_rgb(34, 134, 88),
    status_busy: Color32::from_rgb(194, 124, 32),
    status_idle: Color32::from_rgb(168, 162, 152),
    status_err: Color32::from_rgb(185, 58, 50),
    highlight_bg: Color32::from_rgb(252, 232, 162),    // warm archival highlighter gold
    highlight_fg: Color32::from_rgb(28, 25, 23),
    shadow_alpha: 26,
};

/// Dark mode: Warm pine-soot charcoal (harmonious twin of Warm Stone) + Luminous Moss Forest Ink.
pub const DARK: Palette = Palette {
    bg_app: Color32::from_rgb(23, 22, 20),             // #171614
    bg_sidebar: Color32::from_rgb(29, 28, 25),         // #1D1C19
    bg_surface: Color32::from_rgb(36, 34, 31),         // #24221F
    bg_subtle: Color32::from_rgb(46, 43, 39),          // #2E2B27
    bg_input: Color32::from_rgb(27, 26, 23),           // #1B1A17
    border_hairline: Color32::from_rgb(54, 51, 46),    // #36332E
    border_strong: Color32::from_rgb(74, 70, 63),      // #4A463F
    text_primary: Color32::from_rgb(239, 236, 230),    // #EFECE6
    text_secondary: Color32::from_rgb(184, 178, 168),  // #B8B2A8
    text_muted: Color32::from_rgb(134, 128, 118),      // #868076
    accent: Color32::from_rgb(66, 163, 120),           // #42A378
    accent_hover: Color32::from_rgb(82, 181, 137),     // #52B589
    accent_soft: Color32::from_rgb(29, 52, 41),        // #1D3429
    bubble_me: Color32::from_rgb(29, 58, 45),          // #1D3A2D
    bubble_me_border: Color32::from_rgb(44, 82, 64),   // #2C5240
    quote_me_bg: Color32::from_rgb(23, 46, 36),        // #172E24
    service_bg: Color32::from_rgb(54, 46, 33),         // #362E21
    service_fg: Color32::from_rgb(218, 181, 122),      // #DAB57A
    chart_bar_muted: Color32::from_rgb(72, 68, 61),    // #48443D
    status_ok: Color32::from_rgb(66, 163, 120),
    status_busy: Color32::from_rgb(219, 154, 58),
    status_idle: Color32::from_rgb(122, 116, 108),
    status_err: Color32::from_rgb(224, 92, 82),
    highlight_bg: Color32::from_rgb(92, 74, 28),       // warm ochre highlight on charcoal
    highlight_fg: Color32::from_rgb(255, 236, 173),
    shadow_alpha: 110,
};

// Radii (nested scale on 4px grid)
pub const RADIUS_SM: u8 = 6;
pub const RADIUS_MD: u8 = 8;
pub const RADIUS_LG: u8 = 12;

static DARK_MODE: AtomicBool = AtomicBool::new(false);

pub fn is_dark() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

pub fn palette() -> &'static Palette {
    if is_dark() { &DARK } else { &LIGHT }
}

pub fn setup_fonts_and_theme(ctx: &egui::Context, dark: bool) {
    let mut fonts = FontDefinitions::default();
    let candidates: &[&str] = if cfg!(windows) {
        &[
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\msyh.ttf",
            r"C:\Windows\Fonts\simhei.ttf",
            r"C:\Windows\Fonts\Deng.ttf",
        ]
    } else if cfg!(target_os = "macos") {
        &[
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Medium.ttc",
        ]
    } else {
        &[
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        ]
    };

    let mut loaded_primary = false;
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("cjk".to_owned(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "cjk".to_owned());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("cjk".to_owned());
            loaded_primary = true;
            break;
        }
    }

    // Comprehensive Unicode fallback chain (symbols, kaomoji, JP/KR, rare CJK Ext-B, emoji)
    // to eliminate missing-glyph tofu boxes (□) in WeChat nicknames and chat messages.
    let fallbacks: &[(&str, &str)] = if cfg!(windows) {
        &[
            ("win_sym", r"C:\Windows\Fonts\seguisym.ttf"),
            ("win_jp", r"C:\Windows\Fonts\YuGothR.ttc"),
            ("win_kr", r"C:\Windows\Fonts\malgun.ttf"),
            ("win_extb", r"C:\Windows\Fonts\simsunb.ttf"),
            ("win_segoe", r"C:\Windows\Fonts\segoeui.ttf"),
            ("win_emj", r"C:\Windows\Fonts\seguiemj.ttf"),
        ]
    } else if cfg!(target_os = "macos") {
        &[
            ("mac_sym", "/System/Library/Fonts/Apple Symbols.ttf"),
            ("mac_jp", "/System/Library/Fonts/Hiragino Sans GB.ttc"),
        ]
    } else {
        &[
            ("lin_sym", "/usr/share/fonts/truetype/noto/NotoSansSymbols2-Regular.ttf"),
            ("lin_emj", "/usr/share/fonts/truetype/noto/NotoEmoji-Regular.ttf"),
        ]
    };

    let mut insert_pos = usize::from(loaded_primary);
    for (name, path) in fallbacks {
        if let Ok(bytes) = std::fs::read(path) {
            let key = (*name).to_owned();
            fonts
                .font_data
                .insert(key.clone(), Arc::new(FontData::from_owned(bytes)));
            let prop = fonts.families.entry(FontFamily::Proportional).or_default();
            if *name == "win_emj" {
                // Keep built-in NotoEmoji-Regular ahead of Windows COLR emoji font
                prop.push(key.clone());
            } else {
                let pos = insert_pos.min(prop.len());
                prop.insert(pos, key.clone());
                insert_pos += 1;
            }
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push(key);
        }
    }

    ctx.set_fonts(fonts);
    ctx.options_mut(|o| {
        if let Some(p) = std::num::NonZeroUsize::new(3) {
            o.max_passes = p;
        }
    });
    apply_theme(ctx, dark);
}

pub fn apply_theme(ctx: &egui::Context, dark: bool) {
    DARK_MODE.store(dark, Ordering::Relaxed);
    let p = palette();

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.window_margin = Margin::same(16);
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.floating = true;

    let mut visuals = if dark { Visuals::dark() } else { Visuals::light() };
    visuals.panel_fill = p.bg_app;
    visuals.window_fill = p.bg_surface;
    visuals.extreme_bg_color = p.bg_input;
    visuals.faint_bg_color = p.bg_subtle;
    visuals.override_text_color = Some(p.text_primary);
    visuals.window_stroke = Stroke::new(1.0_f32, p.border_hairline);
    visuals.window_corner_radius = CornerRadius::same(RADIUS_LG);
    visuals.window_shadow = Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(p.shadow_alpha),
    };
    visuals.popup_shadow = visuals.window_shadow;
    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0_f32, p.accent);

    // Zero expansion across ALL states so NO border or control ever shifts/jumps on hover!
    visuals.widgets.noninteractive.bg_fill = Color32::TRANSPARENT;
    visuals.widgets.noninteractive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border_hairline);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(RADIUS_MD);
    visuals.widgets.noninteractive.expansion = 0.0;

    visuals.widgets.inactive.bg_fill = p.bg_surface;
    visuals.widgets.inactive.weak_bg_fill = p.bg_surface;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border_hairline);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(RADIUS_MD);
    visuals.widgets.inactive.expansion = 0.0;

    visuals.widgets.hovered.bg_fill = p.bg_subtle;
    visuals.widgets.hovered.weak_bg_fill = p.bg_subtle;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(RADIUS_MD);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = p.accent_soft;
    visuals.widgets.active.weak_bg_fill = p.accent_soft;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.active.corner_radius = CornerRadius::same(RADIUS_MD);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = p.bg_surface;
    visuals.widgets.open.weak_bg_fill = p.bg_surface;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.open.corner_radius = CornerRadius::same(RADIUS_MD);
    visuals.widgets.open.expansion = 0.0;

    style.visuals = visuals;
    ctx.set_style(style);
}

/// Fixed-width card container that strictly constrains inner `available_width()` so side-by-side
/// cards NEVER expand and push neighbor cards outside the viewport.
pub fn fixed_card(ui: &mut egui::Ui, width: f32, add_contents: impl FnOnce(&mut egui::Ui)) {
    let p = palette();
    let inner_w = (width - 40.0).max(120.0);
    Frame::new()
        .fill(p.bg_surface)
        .corner_radius(CornerRadius::same(RADIUS_LG))
        .stroke(Stroke::new(1.0_f32, p.border_hairline))
        .inner_margin(Margin::same(20))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(inner_w, 0.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_min_width(inner_w);
                    ui.set_max_width(inner_w);
                    add_contents(ui);
                },
            );
        });
}

#[allow(clippy::too_many_arguments)]
fn paint_centered_button(
    ui: &mut egui::Ui,
    label: &str,
    font_size: f32,
    min_w: f32,
    height: f32,
    pad_x: f32,
    radius: u8,
    fill: Color32,
    hover_fill: Color32,
    stroke: Stroke,
    hover_stroke: Stroke,
    text_col: Color32,
    enabled: bool,
) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), FontId::proportional(font_size), text_col);
    let width = (galley.size().x + pad_x * 2.0).max(min_w);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let bg = if enabled && (resp.hovered() || resp.is_pointer_button_down_on()) {
        hover_fill
    } else {
        fill
    };
    let border = if enabled && (resp.hovered() || resp.is_pointer_button_down_on()) {
        hover_stroke
    } else {
        stroke
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(radius), bg);
    if border.width > 0.0 && border.color != Color32::TRANSPARENT {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(radius),
            border,
            egui::StrokeKind::Inside,
        );
    }
    let bounds = galley.mesh_bounds;
    let text_pos = if bounds.is_finite() && bounds.width() > 0.0 && bounds.height() > 0.0 {
        egui::pos2(
            (rect.center().x - bounds.center().x).round(),
            (rect.center().y - bounds.center().y).round(),
        )
    } else {
        egui::pos2(
            (rect.center().x - galley.size().x * 0.5).round(),
            (rect.center().y - galley.size().y * 0.5).round(),
        )
    };
    ui.painter().galley(text_pos, galley, text_col);
    resp
}

/// Primary button with fixed height, crisp contrast, strictly centered single-line text, and zero layout expansion.
pub fn primary_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    let p = palette();
    let fill = if enabled { p.accent } else { p.bg_subtle };
    let text_col = if enabled { Color32::WHITE } else { p.text_muted };
    paint_centered_button(
        ui,
        label,
        13.0,
        88.0,
        32.0,
        14.0,
        RADIUS_MD,
        fill,
        p.accent_hover,
        Stroke::NONE,
        Stroke::NONE,
        text_col,
        enabled,
    )
}

/// Quiet secondary button with hairline border, auto-fit strictly centered single-line text, and fixed 32px height.
pub fn secondary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let p = palette();
    paint_centered_button(
        ui,
        label,
        13.0,
        64.0,
        32.0,
        12.0,
        RADIUS_MD,
        p.bg_surface,
        p.bg_subtle,
        Stroke::new(1.0_f32, p.border_hairline),
        Stroke::new(1.0_f32, p.border_strong),
        p.text_primary,
        true,
    )
}

/// Compact auto-width button for toolbars and inline actions (`-`, `+`, `1:1`, `应用`, etc.).
pub fn compact_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let p = palette();
    paint_centered_button(
        ui,
        label,
        12.0,
        30.0,
        28.0,
        10.0,
        RADIUS_SM,
        p.bg_surface,
        p.bg_subtle,
        Stroke::new(1.0_f32, p.border_hairline),
        Stroke::new(1.0_f32, p.border_strong),
        p.text_primary,
        true,
    )
}

/// Styled single-line text input with fixed height (32px), strict outer width, and quiet border.
/// Explicitly sets `desired_width` so egui's default 280px `text_edit_width` NEVER forces resizable panels to bounce back.
pub fn styled_input(
    ui: &mut egui::Ui,
    value: &mut String,
    hint: &str,
    width: f32,
    password: bool,
) -> egui::Response {
    let p = palette();
    let outer_w = width.max(48.0);
    let inner_w = (outer_w - 20.0).max(24.0);
    ui.add_sized(
        Vec2::new(outer_w, 32.0),
        egui::TextEdit::singleline(value)
            .desired_width(inner_w)
            .clip_text(true)
            .hint_text(RichText::new(hint).color(p.text_muted))
            .password(password)
            .margin(Margin::symmetric(10, 7)),
    )
}
