use std::{fmt::Display, ops::RangeInclusive, str::FromStr};

use bevy_egui::egui;
use rose_data::Item;

use crate::{
    resources::{GameData, UiSprite},
    ui::ui_add_item_tooltip,
};

#[derive(Clone, Copy)]
pub(super) enum Group {
    Columns,
    Catalog,
    Details,
    Actions,
}

/// The two presentations share the same catalog selection, field bounds and typed actions.
pub(super) trait Form: Sized {
    fn group<R>(&mut self, group: Group, draw: impl FnOnce(&mut Self) -> R) -> R;
    fn note(&mut self, text: &str);
    fn title(&mut self, text: &str);
    fn summary(&mut self, id: &str, rows: &[(impl AsRef<str>, impl Display)]);
    fn button(&mut self, id: &str, label: &str, enabled: bool) -> bool;
    fn check(&mut self, id: &str, label: &str, value: &mut bool) -> bool;
    fn text(&mut self, id: &'static str, hint: &str, value: &mut String, limit: usize);
    fn labeled_text(&mut self, id: &'static str, label: &str, value: &mut String, limit: usize) {
        self.note(label);
        self.text(id, "", value, limit);
    }
    fn number<T: egui::emath::Numeric + Display + FromStr>(
        &mut self,
        id: &'static str,
        label: &str,
        value: &mut T,
        range: RangeInclusive<T>,
    );
    fn choose<T: Copy + PartialEq>(
        &mut self,
        id: &'static str,
        label: &str,
        value: &mut T,
        choices: &[(T, impl AsRef<str>)],
    );
    fn list<T>(
        &mut self,
        id: &str,
        rows: &[T],
        empty: &str,
        selected: impl Fn(&T) -> bool,
        entry: impl Fn(&T) -> (String, String),
    ) -> Option<usize>;
    fn item_preview(
        &mut self,
        game: &GameData,
        name: &str,
        sprite: Option<UiSprite>,
        item: Option<&Item>,
    );
    fn map_image(
        &mut self,
        texture: egui::TextureId,
        pixels: egui::Vec2,
        point: Option<egui::Vec2>,
    ) -> Option<egui::Vec2>;

    fn coords(&mut self, [x, y]: &mut [f32; 2]) {
        self.number("world-x", "World X", x, f32::MIN..=f32::MAX);
        self.number("world-y", "World Y", y, f32::MIN..=f32::MAX);
    }

    fn reset_number(&mut self, _id: &'static str) {}
}

impl Form for egui::Ui {
    fn group<R>(&mut self, group: Group, draw: impl FnOnce(&mut Self) -> R) -> R {
        match group {
            Group::Actions => self.horizontal_wrapped(draw).inner,
            Group::Details => {
                self.separator();
                draw(self)
            }
            Group::Columns | Group::Catalog => draw(self),
        }
    }

    fn note(&mut self, text: &str) {
        self.label(text);
    }

    fn title(&mut self, text: &str) {
        self.strong(text);
    }

    fn summary(&mut self, id: &str, rows: &[(impl AsRef<str>, impl Display)]) {
        egui::Grid::new(id).show(self, |ui| {
            for (label, value) in rows {
                ui.label(label.as_ref());
                ui.label(value.to_string());
                ui.end_row();
            }
        });
    }

    fn button(&mut self, _id: &str, label: &str, enabled: bool) -> bool {
        self.add_enabled(enabled, egui::Button::new(label))
            .clicked()
    }

    fn check(&mut self, _id: &str, label: &str, value: &mut bool) -> bool {
        self.checkbox(value, label).changed()
    }

    fn text(&mut self, id: &'static str, hint: &str, value: &mut String, limit: usize) {
        self.add(
            egui::TextEdit::singleline(value)
                .id_source(id)
                .hint_text(hint)
                .char_limit(limit),
        );
    }

    fn number<T: egui::emath::Numeric + Display + FromStr>(
        &mut self,
        _id: &'static str,
        label: &str,
        value: &mut T,
        range: RangeInclusive<T>,
    ) {
        self.horizontal(|ui| {
            ui.label(label);
            ui.add(egui::DragValue::new(value).clamp_range(range));
        });
    }

    fn choose<T: Copy + PartialEq>(
        &mut self,
        id: &'static str,
        _label: &str,
        value: &mut T,
        choices: &[(T, impl AsRef<str>)],
    ) {
        egui::ComboBox::from_id_source(id)
            .selected_text(
                choices
                    .iter()
                    .find(|(key, _)| key == value)
                    .map_or("Select…", |(_, label)| label.as_ref()),
            )
            .show_ui(self, |ui| {
                for (key, text) in choices {
                    ui.selectable_value(value, *key, text.as_ref());
                }
            });
    }

    fn list<T>(
        &mut self,
        id: &str,
        rows: &[T],
        empty: &str,
        selected: impl Fn(&T) -> bool,
        entry: impl Fn(&T) -> (String, String),
    ) -> Option<usize> {
        if rows.is_empty() {
            self.label(empty);
            return None;
        }
        let row_height = self.spacing().interact_size.y;
        egui::ScrollArea::vertical()
            .id_source(id)
            .max_height(155.0)
            .show_rows(self, row_height, rows.len(), |ui, range| {
                let mut clicked = None;
                for index in range {
                    let row = &rows[index];
                    if ui.selectable_label(selected(row), entry(row).1).clicked() {
                        clicked = Some(index);
                    }
                }
                clicked
            })
            .inner
    }

    fn item_preview(
        &mut self,
        game: &GameData,
        name: &str,
        sprite: Option<UiSprite>,
        item: Option<&Item>,
    ) {
        self.horizontal(|ui| {
            if let Some(sprite) = sprite {
                ui.add(egui::Image::new(sprite.texture_id, [28.0, 28.0]).uv(sprite.uv));
            }
            ui.strong(name).on_hover_ui(|ui| {
                if let Some(item) = item {
                    ui_add_item_tooltip(ui, game, None, item);
                }
            });
        });
    }

    fn map_image(
        &mut self,
        texture: egui::TextureId,
        pixels: egui::Vec2,
        point: Option<egui::Vec2>,
    ) -> Option<egui::Vec2> {
        let scale = (self.available_width() / pixels.x)
            .min(200.0 / pixels.y)
            .min(1.0);
        let response =
            self.add(egui::Image::new(texture, pixels * scale).sense(egui::Sense::click()));
        if let Some(point) = point {
            let point = response.rect.min + point * scale;
            if response.rect.contains(point) {
                self.painter_at(response.rect).circle_filled(
                    point,
                    4.0,
                    self.visuals().selection.bg_fill,
                );
            }
        }
        if response.clicked() {
            response
                .interact_pointer_pos()
                .map(|pos| (pos - response.rect.min) / scale)
        } else {
            None
        }
    }

    fn coords(&mut self, [x, y]: &mut [f32; 2]) {
        self.horizontal(|ui| {
            ui.label("World X");
            ui.add(egui::DragValue::new(x).speed(100.0).max_decimals(0));
            ui.label("World Y");
            ui.add(egui::DragValue::new(y).speed(100.0).max_decimals(0));
        });
    }
}
