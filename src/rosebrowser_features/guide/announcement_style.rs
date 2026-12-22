use bevy_egui::egui::{
    self,
    epaint::{text::LayoutJob, RectShape, Shadow, Tessellator},
    pos2, vec2, Align, Color32, FontId, Painter, Pos2, Rect, Rounding, Shape, Stroke,
};

use crate::resources::UiTheme;

const GOLD: Color32 = Color32::from_rgb(223, 206, 155);
const MODERN_TEXT: Color32 = Color32::from_rgb(245, 237, 218);
const CLASSIC_EDGE: Color32 = Color32::from_rgb(255, 188, 172);
const CLASSIC_TEXT: Color32 = Color32::from_rgb(255, 224, 229);

pub(super) fn paint(ctx: &egui::Context, theme: UiTheme, message: &str) {
    let screen = ctx.screen_rect();
    let modern = theme == UiTheme::Modern;
    // Match mobile-announcement.less (Modern) and style.less (Classic),
    // including the desktop breakpoints. Insets include the border widths.
    let (max_width, top, left, right, vertical, font, color, rows) = if modern {
        let (width, top) = match screen.width() {
            w if w <= 600.0 => (320.0_f32, 214.0_f32),
            w if w <= 1100.0 => (360.0, 80.0),
            _ => (480.0, 18.0),
        };
        (
            width.min(screen.width() - 32.0),
            top,
            59.0,
            17.0,
            13.0,
            13.0,
            MODERN_TEXT,
            3,
        )
    } else {
        (
            screen.width() - 12.0,
            40.0,
            25.0,
            25.0,
            11.0,
            18.0,
            CLASSIC_TEXT,
            1,
        )
    };
    let text_width = max_width - left - right;
    if text_width <= 0.0 {
        return;
    }
    let mut job = LayoutJob::simple(
        message.to_owned(),
        FontId::proportional(font),
        color,
        text_width,
    );
    job.wrap.max_rows = rows;
    if !modern {
        job.halign = Align::Center;
        job.wrap.break_anywhere = true;
    }
    let text = ctx.fonts(|fonts| fonts.layout_job(job));
    let (width, height) = if modern {
        let line_height = 19.5 * text.rows.len() as f32;
        (
            max_width,
            (text.size().y.max(line_height) + 2.0 * vertical).max(58.0),
        )
    } else {
        (
            (text.size().x + left + right).min(max_width),
            text.size().y + 2.0 * vertical,
        )
    };
    let top = screen.top() + top.min((screen.height() - height - 8.0).max(0.0));
    let rect = Rect::from_min_size(
        pos2(screen.center().x - width / 2.0, top),
        vec2(width, height),
    );
    let text_pos = pos2(
        if modern {
            rect.left() + left
        } else {
            rect.center().x
        },
        rect.center().y - text.size().y / 2.0,
    );

    // Paint without registering an egui area: the banner must never intercept game input.
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("rosebrowser_announce_banner"),
    ));
    let rgba = Color32::from_rgba_unmultiplied;
    if modern {
        modern_chrome(&painter, rect);
        painter.galley_with_color(
            text_pos + vec2(0.0, 1.0),
            text.clone(),
            rgba(0, 20, 26, 128),
        );
    } else {
        let shadow = Shadow {
            extrusion: 10.0,
            color: Color32::from_black_alpha(96),
        };
        painter.add(shadow.tessellate(rect, 5.0));
        painter.rect(
            rect,
            5.0,
            rgba(40, 10, 10, 115),
            Stroke::new(1.0_f32, CLASSIC_EDGE),
        );
    }
    painter.galley(text_pos, text);
}

fn modern_chrome(painter: &Painter, rect: Rect) {
    let rgba = Color32::from_rgba_unmultiplied;
    let rounding = Rounding::same(8.0);
    let shadow = Shadow {
        extrusion: 18.0,
        color: rgba(0, 20, 26, 77),
    };
    painter.add(shadow.tessellate(rect.translate(vec2(0.0, 5.0)), rounding));

    let mut mesh = egui::Mesh::default();
    Tessellator::new(
        painter.ctx().pixels_per_point(),
        Default::default(),
        [1; 2],
        Vec::new(),
    )
    .tessellate_rect(
        &RectShape::filled(rect, rounding, Color32::WHITE),
        &mut mesh,
    );
    // CSS's 115-degree gradient; leave egui's transparent antialias fringe intact.
    let direction = vec2(1.0, 0.4663);
    let span = direction.dot(rect.size());
    for vertex in &mut mesh.vertices {
        if vertex.color != Color32::TRANSPARENT {
            let t = (direction.dot(vertex.pos - rect.min) / span).clamp(0.0, 1.0);
            let channel = |start: f32, end: f32| egui::lerp(start..=end, t).round() as u8;
            vertex.color = rgba(
                channel(36.0, 8.0),
                channel(92.0, 37.0),
                channel(87.0, 45.0),
                240,
            );
        }
    }
    painter.add(mesh);
    painter.rect_stroke(
        rect,
        rounding,
        Stroke::new(1.0_f32, rgba(223, 206, 155, 140)),
    );
    painter
        .with_clip_rect(Rect::from_min_max(
            rect.min,
            pos2(rect.left() + 3.0, rect.bottom()),
        ))
        .rect_filled(rect, rounding, GOLD);
    megaphone(painter, pos2(rect.left() + 29.0, rect.center().y));
}

fn megaphone(painter: &Painter, center: Pos2) {
    painter.circle(
        center,
        14.5,
        Color32::from_rgba_unmultiplied(119, 164, 137, 31),
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(223, 206, 155, 89)),
    );
    // Trace the same 24-unit icon as the inline SVG, at its 21px display size.
    let scale = 21.0_f32 / 24.0;
    let p = |x: f32, y: f32| center + vec2(x - 12.0, y - 12.0) * scale;
    let stroke = Stroke::new(1.5 * scale, GOLD);
    painter.add(Shape::closed_line(
        vec![
            p(4.0, 10.0),
            p(4.0, 15.0),
            p(8.0, 15.0),
            p(17.0, 19.0),
            p(17.0, 6.0),
            p(8.0, 10.0),
        ],
        stroke,
    ));
    painter.add(Shape::line(
        vec![p(8.0, 15.0), p(10.0, 20.0), p(13.0, 20.0), p(11.0, 16.0)],
        stroke,
    ));
    painter.line_segment([p(20.0, 10.0), p(20.0, 15.0)], stroke);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modern_banner_resizes_and_limits_the_preview_without_grabbing_the_pointer() {
        let ctx = egui::Context::default();
        let message = "A long notice with an unbroken word: ".to_owned() + &"W".repeat(240);
        for (width, height, banner_width, top, dpi) in [
            (1280.0, 720.0, 480.0, 18.0, 1.0),
            (960.0, 540.0, 360.0, 80.0, 1.0),
            (540.0, 360.0, 320.0, 214.0, 2.0),
            (240.0, 220.0, 208.0, 127.5, 2.0),
        ] {
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
            let pointer = pos2(screen.center().x, top + 20.0);
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    pixels_per_point: Some(dpi),
                    events: vec![egui::Event::PointerMoved(pointer)],
                    ..Default::default()
                },
                |ctx| {
                    paint(ctx, UiTheme::Modern, &message);
                    assert!(!ctx.is_pointer_over_area());
                    assert!(!ctx.wants_pointer_input());
                },
            );
            let accent = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.1 {
                    Shape::Rect(panel) if panel.fill == GOLD => Some(panel),
                    _ => None,
                })
                .unwrap();
            assert_eq!(accent.rect.center().x, screen.center().x);
            assert_eq!(accent.rect.width(), banner_width);
            assert_eq!(accent.rect.top(), top);
            assert!(screen.contains_rect(accent.rect));
            assert!(accent.rect.contains(pointer));
            assert!(output
                .shapes
                .iter()
                .any(|shape| matches!(&shape.1, Shape::Circle(_))));
            let text = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.1 {
                    Shape::Text(text) if text.override_text_color.is_none() => Some(&text.galley),
                    _ => None,
                })
                .unwrap();
            assert_eq!(text.job.sections[0].format.color, MODERN_TEXT);
            assert_eq!(text.rows.len(), 3);
            assert_eq!(text.rows[2].glyphs.last().unwrap().chr, '…');
            assert!(text.size().x <= banner_width - 76.0);
        }
    }

    #[test]
    fn classic_banner_is_centered_and_uses_the_web_palette() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 540.0));
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                paint(ctx, UiTheme::Classic, "System : Server restart soon.");
            },
        );
        let panel = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.1 {
                Shape::Rect(panel) if panel.stroke.color == CLASSIC_EDGE => Some(panel),
                _ => None,
            })
            .unwrap();
        assert_eq!(panel.fill, Color32::from_rgba_unmultiplied(40, 10, 10, 115));
        assert_eq!(panel.rect.center_top(), pos2(480.0, 40.0));
        assert!(!output
            .shapes
            .iter()
            .any(|shape| matches!(&shape.1, Shape::Circle(_))));
        let text = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.1 {
                Shape::Text(text) => Some(text),
                _ => None,
            })
            .unwrap();
        assert_eq!(text.galley.job.sections[0].format.color, CLASSIC_TEXT);
        assert_eq!(text.galley.rows.len(), 1);
        assert_eq!(text.pos.x, panel.rect.center().x);
        assert_eq!(panel.rect.width(), text.galley.size().x + 50.0);
    }
}
