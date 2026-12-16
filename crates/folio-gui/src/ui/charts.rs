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

/// 5-step archival forest-ink heatmap palette adapted for both Light & Dark themes.
pub(crate) fn heatmap_cell_color(count: usize, max_val: usize) -> Color32 {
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

pub(crate) fn paint_heatmap_legend(ui: &mut egui::Ui) {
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
pub(crate) fn paint_year_calendar_heatmap(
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
pub(crate) fn paint_weekday_hour_heatmap(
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
pub(crate) fn month_to_date_bounds(ym: &str) -> Option<(String, String)> {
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
/// click-to-toggle monthly ranking (keeping all other months visible), and customizable date-range controls.
/// Returns `Some("YYYY-MM")` when the user clicks a month bar.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_monthly_chart(
    ui: &mut egui::Ui,
    id_salt: &str,
    monthly: &[(String, usize)],
    selected_month: Option<&str>,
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
            let is_selected = selected_month.is_some_and(|sm| sm == ym.as_str());
            let has_selection = selected_month.is_some();
            let is_peak = i == peak_idx && *cnt > 0;
            let is_hovered = hover_pos.is_some_and(|hp| {
                hp.x >= cx - slot_w * 0.5
                    && hp.x < cx + slot_w * 0.5
                    && hp.y >= plot.top() - 8.0
                    && hp.y <= plot.bottom() + 4.0
            });
            if is_selected {
                ui.painter().rect_filled(
                    Rect::from_min_max(
                        pos2(cx - slot_w * 0.45, plot.top()),
                        pos2(cx + slot_w * 0.45, plot.bottom()),
                    ),
                    CornerRadius::same(3),
                    p.accent_soft,
                );
            } else if is_hovered {
                ui.painter().rect_filled(
                    Rect::from_min_max(
                        pos2(cx - slot_w * 0.45, plot.top()),
                        pos2(cx + slot_w * 0.45, plot.bottom()),
                    ),
                    CornerRadius::same(3),
                    p.bg_subtle,
                );
            }
            if is_hovered {
                hovered_idx = Some(i);
            }
            // Clear visual hierarchy:
            // - Selected month = accent green (unmistakable selection state)
            // - Hovered unselected month = secondary neutral highlight
            // - Unselected months (including peak) = muted neutral bar (dimmed slightly when another month is selected)
            // - Peak month gets a distinct tiny warm-amber dot above the bar, never sharing the green selection color
            let fill = if is_selected {
                p.accent
            } else if is_hovered {
                p.text_secondary
            } else if has_selection {
                Color32::from_rgba_unmultiplied(
                    p.chart_bar_muted.r(),
                    p.chart_bar_muted.g(),
                    p.chart_bar_muted.b(),
                    145,
                )
            } else {
                p.chart_bar_muted
            };
            ui.painter().rect_filled(bar_r, CornerRadius::same(3), fill);

            if is_peak && !is_selected && !is_hovered {
                ui.painter().circle_filled(
                    pos2(cx, (bar_r.top() - 5.0).max(rect.top() + 6.0)),
                    2.5,
                    p.status_busy,
                );
            }

            if is_hovered || is_selected {
                ui.painter().text(
                    pos2(cx, (bar_r.top() - 7.0).max(rect.top() + 8.0)),
                    Align2::CENTER_CENTER,
                    format_compact_num(*cnt),
                    FontId::monospace(10.0),
                    if is_selected { p.accent } else { p.text_primary },
                );
            }

            if i % label_step == 0 || i + 1 == n || is_selected {
                let short = if ym.len() >= 7 { &ym[2..7] } else { ym.as_str() };
                ui.painter().text(
                    pos2(cx, plot.bottom() + 12.0),
                    Align2::CENTER_CENTER,
                    short,
                    FontId::monospace(9.5),
                    if is_selected { p.accent } else { p.text_muted },
                );
            }
        }

        if let Some(hi) = hovered_idx {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            let (ym, cnt) = slice[hi];
            let is_sel = selected_month.is_some_and(|sm| sm == ym.as_str());
            let pct = if total_in_range > 0 {
                *cnt as f32 * 100.0 / total_in_range as f32
            } else {
                0.0
            };
            let peak_tag = if hi == peak_idx && *cnt > 0 {
                " · 峰值月"
            } else {
                ""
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
            let action_hint = if is_sel {
                "当前已选中 · 再次点击取消筛选"
            } else {
                "点击查看该月排行（其他月份保持可见）"
            };
            if resp.clicked() {
                clicked_month = Some(ym.clone());
            }
            resp.on_hover_text(format!(
                "{ym}{peak_tag}\n消息数：{cnt} 条（占当前范围 {pct:.1}%）{mom_line}\n{action_hint}"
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

pub(crate) fn days_in_month(year: i32, month: u32) -> u32 {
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
pub(crate) fn numeric_date_picker(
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
pub(crate) fn paint_loading_dots(ui: &mut egui::Ui) {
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
