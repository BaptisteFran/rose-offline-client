use bevy_egui::egui::{self, Color32, Rounding, Stroke, WidgetText};

pub(crate) fn panel() -> egui::Frame {
    egui::Frame::none()
        .fill(Color32::from_rgba_unmultiplied(42, 49, 59, 224))
        .stroke(Stroke::new(1.0_f32, Color32::from_gray(136)))
        .rounding(Rounding::same(8.0))
        .inner_margin(8.0)
}

pub(crate) fn button(text: impl Into<WidgetText>) -> egui::Button {
    egui::Button::new(text).fill(Color32::from_rgb(125, 62, 44))
}
