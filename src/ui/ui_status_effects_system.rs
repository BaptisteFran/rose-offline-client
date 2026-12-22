use std::time::Duration;

use bevy::{
    prelude::{Assets, Query, Res, With},
    time::Time,
};
use bevy_egui::{egui, EguiContexts};
use rose_data::StatusEffectData;
use rose_game_common::components::StatusEffects;

use crate::{
    components::PlayerCharacter,
    resources::{GameData, UiResources, UiSprite, UiSpriteSheetType},
    rmlui::RmlUiPort,
    ui::widgets::Dialog,
};

const EXPIRING: Duration = Duration::from_secs(30);

pub(super) struct StatusIcon<'a> {
    pub(super) data: &'a StatusEffectData,
    pub(super) sprite: Option<UiSprite>,
    remaining: Option<Duration>,
}

impl StatusIcon<'_> {
    pub(super) fn expiring(&self) -> bool {
        self.remaining
            .is_some_and(|remaining| remaining <= EXPIRING)
    }

    pub(super) fn tooltip(&self, ui: &mut egui::Ui, native: bool) {
        ui.strong(self.data.name);
        if native && !self.data.description.is_empty() {
            ui.label(self.data.description);
        }
        if let Some(remaining) = self.remaining {
            ui.label(format!("Time remaining: {} s", remaining.as_secs()));
        }
    }
}

pub(super) fn status_effect_icons<'a>(
    status_effects: &'a StatusEffects,
    game_data: &'a GameData,
    ui_resources: &'a UiResources,
    time: &Time,
) -> impl Iterator<Item = StatusIcon<'a>> + 'a {
    let now = time.last_update();
    status_effects
        .active
        .iter()
        .filter_map(move |(effect_type, active)| {
            let data = game_data
                .status_effects
                .get_status_effect(active.as_ref()?.id)?;
            Some(StatusIcon {
                data,
                sprite: ui_resources
                    .get_sprite_by_index(UiSpriteSheetType::StateIcon, data.icon_id as usize),
                remaining: status_effects.expire_times[effect_type]
                    .zip(now)
                    .map(|(expires, now)| expires.saturating_duration_since(now)),
            })
        })
}

pub(super) fn draw_status_effect_tray(
    ui: &mut egui::Ui,
    status_effects: &StatusEffects,
    game_data: &GameData,
    ui_resources: &UiResources,
    time: &Time,
    native: bool,
) {
    let draw_icons = |ui: &mut egui::Ui| {
        for icon in status_effect_icons(status_effects, game_data, ui_resources, time) {
            if !native && icon.sprite.is_none() {
                continue;
            }
            let tint = if native && icon.expiring() {
                ui.ctx().request_repaint();
                let phase = (time.elapsed_seconds_f64() / 0.6 * std::f64::consts::TAU).cos();
                egui::Color32::from_white_alpha((160.0 + phase * 95.0) as u8)
            } else {
                egui::Color32::WHITE
            };
            let (rect, response) =
                ui.allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
            if let Some(sprite) = &icon.sprite {
                ui.painter().image(sprite.texture_id, rect, sprite.uv, tint);
            } else {
                ui.painter()
                    .rect_filled(rect, 3.0, ui.visuals().widgets.inactive.bg_fill);
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    icon.data.name.chars().next().unwrap_or('?'),
                    egui::FontId::proportional(12.0),
                    tint,
                );
            }
            response.on_hover_ui(|ui| icon.tooltip(ui, native));
        }
    };

    if status_effects
        .active
        .iter()
        .all(|(_, effect)| effect.is_none())
    {
        return;
    }
    if native {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
            ui.horizontal_wrapped(draw_icons);
        });
    } else {
        ui.horizontal_top(draw_icons);
    }
}

pub fn ui_status_effects_system(
    mut egui_context: EguiContexts,
    query_player: Query<&StatusEffects, With<PlayerCharacter>>,
    game_data: Res<GameData>,
    ui_resources: Res<UiResources>,
    dialog_assets: Res<Assets<Dialog>>,
    time: Res<Time>,
    rml_ui: Option<Res<RmlUiPort>>,
) {
    // Only the XML HUD needs a separate tray.
    if rml_ui.is_some_and(|ui| ui.hud.ready)
        || dialog_assets
            .get(&ui_resources.dialog_player_info)
            .is_none()
    {
        return;
    }
    let Ok(status_effects) = query_player.get_single() else {
        return;
    };

    egui::Window::new("Player Status Effects")
        .anchor(egui::Align2::LEFT_TOP, [250.0, 40.0])
        .frame(egui::Frame::none())
        .title_bar(false)
        .resizable(false)
        .show(egui_context.ctx_mut(), |ui| {
            draw_status_effect_tray(ui, status_effects, &game_data, &ui_resources, &time, false);
        });
}
