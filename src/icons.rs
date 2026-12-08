use egui::{pos2, vec2, Color32, Painter, Pos2, Rect, Stroke, Vec2};

#[derive(Clone, Copy)]
pub enum Icon {
    Brand,
    Sidebar,
    NewChat,
    Search,
    Folder,
    Shield,
    ChevronDown,
    Refresh,
    Plus,
    ArrowUp,
    StopSquare,
    Dots,
    Check,
}

pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height());
    let stroke = Stroke::new((s * 0.095).clamp(1.3, 2.0), color);

    match icon {
        Icon::Brand => {
            // Original geometric terminal monogram (`>_`) inside a crisp rounded frame
            let frame = Rect::from_center_size(c, Vec2::splat(s * 0.86));
            painter.rect_stroke(frame, 4.0_f32, stroke, egui::StrokeKind::Middle);
            let d = s * 0.20;
            let chev = Stroke::new((s * 0.11).clamp(1.5, 2.2), color);
            painter.line_segment(
                [
                    pos2(c.x - d * 1.15, c.y - d * 0.85),
                    pos2(c.x - d * 0.15, c.y),
                ],
                chev,
            );
            painter.line_segment(
                [
                    pos2(c.x - d * 0.15, c.y),
                    pos2(c.x - d * 1.15, c.y + d * 0.85),
                ],
                chev,
            );
            painter.line_segment(
                [
                    pos2(c.x + d * 0.15, c.y + d * 0.85),
                    pos2(c.x + d * 1.15, c.y + d * 0.85),
                ],
                Stroke::new((s * 0.11).clamp(1.5, 2.2), Color32::from_rgb(16, 163, 127)),
            );
        }
        Icon::Sidebar => {
            let box_r = Rect::from_center_size(c, vec2(s * 0.78, s * 0.72));
            painter.rect_stroke(box_r, 3.0_f32, stroke, egui::StrokeKind::Middle);
            let x = box_r.left() + box_r.width() * 0.34;
            painter.line_segment([pos2(x, box_r.top()), pos2(x, box_r.bottom())], stroke);
        }
        Icon::NewChat => {
            let box_r = Rect::from_center_size(c, vec2(s * 0.74, s * 0.74));
            let m = box_r.width() * 0.42;
            painter.line_segment(
                [pos2(box_r.left() + m, box_r.top()), box_r.left_top()],
                stroke,
            );
            painter.line_segment([box_r.left_top(), box_r.left_bottom()], stroke);
            painter.line_segment([box_r.left_bottom(), box_r.right_bottom()], stroke);
            painter.line_segment(
                [box_r.right_bottom(), pos2(box_r.right(), box_r.top() + m)],
                stroke,
            );
            painter.line_segment(
                [
                    pos2(c.x - s * 0.05, c.y + s * 0.05),
                    pos2(box_r.right() + 0.5, box_r.top() - 0.5),
                ],
                stroke,
            );
        }
        Icon::Search => {
            let lc = pos2(c.x - s * 0.08, c.y - s * 0.08);
            let lr = s * 0.27;
            painter.circle_stroke(lc, lr, stroke);
            painter.line_segment(
                [
                    pos2(lc.x + lr * 0.72, lc.y + lr * 0.72),
                    pos2(c.x + s * 0.34, c.y + s * 0.34),
                ],
                stroke,
            );
        }
        Icon::Folder => {
            let w = s * 0.78;
            let h = s * 0.60;
            let l = c.x - w * 0.5;
            let t = c.y - h * 0.5;
            let pts = [
                pos2(l, t + h * 0.15),
                pos2(l, t + h),
                pos2(l + w, t + h),
                pos2(l + w, t + h * 0.24),
                pos2(l + w * 0.48, t + h * 0.24),
                pos2(l + w * 0.36, t),
                pos2(l + w * 0.08, t),
                pos2(l, t + h * 0.15),
            ];
            for pair in pts.windows(2) {
                painter.line_segment([pair[0], pair[1]], stroke);
            }
        }
        Icon::Shield => {
            let w = s * 0.64;
            let h = s * 0.76;
            let top = c.y - h * 0.5;
            let bot = c.y + h * 0.5;
            let mid_y = c.y + h * 0.06;
            let pts = [
                pos2(c.x, top),
                pos2(c.x + w * 0.5, top + h * 0.18),
                pos2(c.x + w * 0.44, mid_y),
                pos2(c.x, bot),
                pos2(c.x - w * 0.44, mid_y),
                pos2(c.x - w * 0.5, top + h * 0.18),
                pos2(c.x, top),
            ];
            for pair in pts.windows(2) {
                painter.line_segment([pair[0], pair[1]], stroke);
            }
        }
        Icon::ChevronDown => {
            let dx = s * 0.24;
            let dy = s * 0.13;
            painter.line_segment([pos2(c.x - dx, c.y - dy), pos2(c.x, c.y + dy)], stroke);
            painter.line_segment([pos2(c.x, c.y + dy), pos2(c.x + dx, c.y - dy)], stroke);
        }
        Icon::Refresh => {
            let rr = s * 0.32;
            let steps = 16;
            let mut prev: Option<Pos2> = None;
            for k in 0..=steps {
                let t = (k as f32) / (steps as f32);
                let ang = -0.35 + t * std::f32::consts::TAU * 0.80;
                let pt = pos2(c.x + ang.cos() * rr, c.y + ang.sin() * rr);
                if let Some(p0) = prev {
                    painter.line_segment([p0, pt], stroke);
                }
                prev = Some(pt);
            }
            let tip = pos2(c.x + rr * 0.94, c.y - rr * 0.34);
            painter.line_segment([tip, pos2(tip.x - 4.0, tip.y - 1.5)], stroke);
            painter.line_segment([tip, pos2(tip.x - 1.0, tip.y - 4.8)], stroke);
        }
        Icon::Plus => {
            let d = s * 0.30;
            painter.line_segment([pos2(c.x - d, c.y), pos2(c.x + d, c.y)], stroke);
            painter.line_segment([pos2(c.x, c.y - d), pos2(c.x, c.y + d)], stroke);
        }
        Icon::ArrowUp => {
            let d = s * 0.28;
            let st = Stroke::new(2.0_f32, color);
            painter.line_segment([pos2(c.x, c.y + d), pos2(c.x, c.y - d)], st);
            painter.line_segment(
                [pos2(c.x - d * 0.75, c.y - d * 0.1), pos2(c.x, c.y - d)],
                st,
            );
            painter.line_segment(
                [pos2(c.x + d * 0.75, c.y - d * 0.1), pos2(c.x, c.y - d)],
                st,
            );
        }
        Icon::StopSquare => {
            let sq = Rect::from_center_size(c, Vec2::splat(s * 0.38));
            painter.rect_filled(sq, 2.0_f32, color);
        }
        Icon::Dots => {
            let rr = (s * 0.085).clamp(1.3, 2.2);
            let gap = s * 0.26;
            painter.circle_filled(pos2(c.x - gap, c.y), rr, color);
            painter.circle_filled(c, rr, color);
            painter.circle_filled(pos2(c.x + gap, c.y), rr, color);
        }
        Icon::Check => {
            let st = Stroke::new(1.9_f32, color);
            let p1 = pos2(c.x - s * 0.28, c.y + s * 0.02);
            let p2 = pos2(c.x - s * 0.06, c.y + s * 0.24);
            let p3 = pos2(c.x + s * 0.30, c.y - s * 0.22);
            painter.line_segment([p1, p2], st);
            painter.line_segment([p2, p3], st);
        }
    }
}
