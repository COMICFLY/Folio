//! Crisp 16px, 1.5px-stroke monochrome vector line icons painted directly with `egui::Painter`.
//! Zero emoji, zero external icon font files, pixel-aligned on a fixed 16x16 box.

use eframe::egui::{Color32, CornerRadius, Painter, Pos2, Rect, Stroke, StrokeKind, pos2};

#[derive(Debug, Clone, Copy)]
pub enum Icon {
    Chat,
    Chart,
    Export,
    Tools,
    Settings,
    Info,
    Refresh,
    Sun,
    Moon,
    WinMin,
    WinMax,
    WinRestore,
    WinClose,
}

pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = Stroke::new(1.5_f32, color);
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.42;

    match icon {
        Icon::Chat => {
            let box_r = Rect::from_center_size(pos2(c.x, c.y - 1.0), rect.size() * 0.78);
            painter.rect_stroke(box_r, CornerRadius::same(3), s, StrokeKind::Inside);
            painter.line_segment(
                [pos2(box_r.left() + 3.0, box_r.bottom()), pos2(box_r.left() + 2.0, box_r.bottom() + 3.0)],
                s,
            );
            painter.line_segment(
                [pos2(box_r.left() + 2.0, box_r.bottom() + 3.0), pos2(box_r.left() + 6.5, box_r.bottom())],
                s,
            );
        }
        Icon::Chart => {
            let b = c.y + r;
            let x1 = c.x - r * 0.7;
            let x2 = c.x;
            let x3 = c.x + r * 0.7;
            painter.line_segment([pos2(x1, b), pos2(x1, b - r * 0.9)], s);
            painter.line_segment([pos2(x2, b), pos2(x2, b - r * 1.65)], s);
            painter.line_segment([pos2(x3, b), pos2(x3, b - r * 1.25)], s);
            painter.line_segment([pos2(c.x - r, b + 1.0), pos2(c.x + r, b + 1.0)], s);
        }
        Icon::Export => {
            let tray = Rect::from_min_max(
                pos2(c.x - r, c.y + 1.0),
                pos2(c.x + r, c.y + r),
            );
            painter.line_segment([tray.left_top(), tray.left_bottom()], s);
            painter.line_segment([tray.left_bottom(), tray.right_bottom()], s);
            painter.line_segment([tray.right_bottom(), tray.right_top()], s);
            painter.line_segment([pos2(c.x, c.y + 3.0), pos2(c.x, c.y - r)], s);
            painter.line_segment([pos2(c.x, c.y - r), pos2(c.x - 3.5, c.y - r + 3.5)], s);
            painter.line_segment([pos2(c.x, c.y - r), pos2(c.x + 3.5, c.y - r + 3.5)], s);
        }
        Icon::Tools => {
            let box_r = Rect::from_center_size(c, rect.size() * 0.74);
            painter.rect_stroke(box_r, CornerRadius::same(2), s, StrokeKind::Inside);
            painter.line_segment(
                [pos2(box_r.left(), c.y), pos2(box_r.right(), c.y)],
                s,
            );
            painter.line_segment(
                [pos2(c.x, box_r.top()), pos2(c.x, box_r.bottom())],
                s,
            );
        }
        Icon::Settings => {
            painter.circle_stroke(c, r * 0.42, s);
            for i in 0..6 {
                let ang = (i as f32) * std::f32::consts::TAU / 6.0;
                let p1 = Pos2::new(c.x + ang.cos() * r * 0.62, c.y + ang.sin() * r * 0.62);
                let p2 = Pos2::new(c.x + ang.cos() * r * 0.98, c.y + ang.sin() * r * 0.98);
                painter.line_segment([p1, p2], s);
            }
        }
        Icon::Info => {
            painter.circle_stroke(c, r * 0.88, s);
            painter.circle_filled(pos2(c.x, c.y - r * 0.36), 1.1, color);
            painter.line_segment([pos2(c.x, c.y - r * 0.06), pos2(c.x, c.y + r * 0.48)], s);
        }
        Icon::Refresh => {
            // Open circular arc (~285 deg) with a crisp clockwise arrowhead at top-right
            let rad = r * 0.74;
            let start_ang = -0.35_f32; // ~ -20 deg (upper-right)
            let sweep = std::f32::consts::TAU * 0.78;
            let segs = 20;
            let pts: Vec<Pos2> = (0..=segs)
                .map(|i| {
                    let a = start_ang - (i as f32 / segs as f32) * sweep;
                    pos2(c.x + a.cos() * rad, c.y + a.sin() * rad)
                })
                .collect();
            for w in pts.windows(2) {
                painter.line_segment([w[0], w[1]], s);
            }
            // Arrowhead at the start_ang tip (pointing clockwise)
            let tip = pts[0];
            let arr = r * 0.42;
            painter.line_segment([tip, pos2(tip.x - arr * 0.95, tip.y - arr * 0.15)], s);
            painter.line_segment([tip, pos2(tip.x - arr * 0.05, tip.y - arr * 0.95)], s);
        }
        Icon::Sun => {
            painter.circle_stroke(c, r * 0.44, s);
            for i in 0..8 {
                let ang = (i as f32) * std::f32::consts::TAU / 8.0;
                let p1 = Pos2::new(c.x + ang.cos() * r * 0.72, c.y + ang.sin() * r * 0.72);
                let p2 = Pos2::new(c.x + ang.cos() * r * 1.02, c.y + ang.sin() * r * 1.02);
                painter.line_segment([p1, p2], s);
            }
        }
        Icon::Moon => {
            // Exact closed crescent formed by intersecting outer circle O1 and upper-right cutout O2
            let r1 = r * 0.88;
            let r2 = r1 * 0.82;
            let d = r1 * 0.68;
            let theta0 = -std::f32::consts::FRAC_PI_4; // upper-right cutout direction
            let cos_a = ((r1 * r1 + d * d - r2 * r2) / (2.0 * r1 * d)).clamp(-1.0, 1.0);
            let alpha = cos_a.acos();
            let cos_b = ((r2 * r2 + d * d - r1 * r1) / (2.0 * r2 * d)).clamp(-1.0, 1.0);
            let beta = cos_b.acos();

            let c2 = pos2(c.x + theta0.cos() * d, c.y + theta0.sin() * d);
            let mut ring: Vec<Pos2> = Vec::with_capacity(32);

            // Outer arc: long sweep from (theta0 + alpha) to (theta0 + TAU - alpha)
            let out_steps = 18;
            let out_start = theta0 + alpha;
            let out_end = theta0 + std::f32::consts::TAU - alpha;
            for i in 0..=out_steps {
                let t = i as f32 / out_steps as f32;
                let a = out_start + t * (out_end - out_start);
                ring.push(pos2(c.x + a.cos() * r1, c.y + a.sin() * r1));
            }

            // Inner arc: from end intersection (P_b) back to start intersection (P_a) along O2
            let in_steps = 12;
            let in_start = theta0 + std::f32::consts::PI + beta;
            let in_end = theta0 + std::f32::consts::PI - beta;
            for i in 1..in_steps {
                let t = i as f32 / in_steps as f32;
                let a = in_start + t * (in_end - in_start);
                ring.push(pos2(c2.x + a.cos() * r2, c2.y + a.sin() * r2));
            }

            painter.add(eframe::egui::Shape::closed_line(ring, s));
        }
        Icon::WinMin => {
            let s_thin = Stroke::new(1.25_f32, color);
            painter.line_segment([pos2(c.x - 5.0, c.y), pos2(c.x + 5.0, c.y)], s_thin);
        }
        Icon::WinMax => {
            let s_thin = Stroke::new(1.25_f32, color);
            let b = Rect::from_center_size(c, eframe::egui::Vec2::splat(9.0));
            painter.rect_stroke(b, CornerRadius::same(1), s_thin, StrokeKind::Inside);
        }
        Icon::WinRestore => {
            let s_thin = Stroke::new(1.25_f32, color);
            let front = Rect::from_center_size(pos2(c.x - 1.2, c.y + 1.2), eframe::egui::Vec2::splat(7.5));
            painter.rect_stroke(front, CornerRadius::same(1), s_thin, StrokeKind::Inside);
            let back = Rect::from_center_size(pos2(c.x + 1.2, c.y - 1.2), eframe::egui::Vec2::splat(7.5));
            painter.line_segment([pos2(back.left(), back.top()), pos2(back.right(), back.top())], s_thin);
            painter.line_segment([pos2(back.right(), back.top()), pos2(back.right(), back.bottom())], s_thin);
        }
        Icon::WinClose => {
            let s_thin = Stroke::new(1.3_f32, color);
            painter.line_segment([pos2(c.x - 4.5, c.y - 4.5), pos2(c.x + 4.5, c.y + 4.5)], s_thin);
            painter.line_segment([pos2(c.x + 4.5, c.y - 4.5), pos2(c.x - 4.5, c.y + 4.5)], s_thin);
        }
    }
}
