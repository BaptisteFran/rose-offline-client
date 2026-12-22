use bevy::prelude::{Assets, Entity, Local, Query, Res, ResMut};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::components::{
    AbilityValues, CharacterInfo, EffectivePlayerStats, HealthPoints, Npc,
};

use crate::{
    components::{ClientEntityName, Dead, PlayerCharacter},
    resources::{SelectedTarget, UiResources},
    rmlui::RmlUiPort,
    ui::{
        rose_style,
        ui_player_info_system::{draw_hud_gauge, draw_hud_heading, gauge_fraction, HEALTH_COLOR},
        widgets::Dialog,
        UiStateWindows,
    },
};

const TARGET_STATUS_WIDTH: f32 = 240.0;

#[derive(Default)]
pub struct UiSelectedTargetState {
    previous_target: Option<Entity>,
    observed_max_hp: i32,
}

impl UiSelectedTargetState {
    fn observe(&mut self, target: Option<Entity>, hp: i32) -> i32 {
        if self.previous_target != target {
            self.previous_target = target;
            self.observed_max_hp = 0;
        }
        self.observed_max_hp = self.observed_max_hp.max(hp);
        self.observed_max_hp
    }
}

fn draw_legacy_target(
    ctx: &egui::Context,
    ui_resources: &UiResources,
    name: &str,
    level: i32,
    hp: i32,
    max_hp: i32,
) -> Option<()> {
    let top = ui_resources.get_sprite(0, "UI18_PARTYOPTION_TOP")?;
    let middle = ui_resources.get_sprite(0, "UI18_PARTYOPTION_MIDDLE")?;
    let bottom = ui_resources.get_sprite(0, "UI18_PARTYOPTION_BOTTOM")?;
    let background = ui_resources.get_sprite(0, "UI00_GUAGE_BACKGROUND")?;
    let foreground = ui_resources.get_sprite(0, "UI00_GUAGE_RED")?;

    egui::Window::new("Selected Target")
        .anchor(egui::Align2::CENTER_TOP, [0.0, 0.0])
        .frame(egui::Frame::none())
        .title_bar(false)
        .resizable(false)
        .show(ctx, |ui| {
            let style = ui.style_mut();
            style.visuals.widgets.noninteractive.fg_stroke.color = egui::Color32::BLACK;
            style.spacing.item_spacing = egui::Vec2::ZERO;
            style.spacing.window_margin = egui::style::Margin::same(0.0);

            let size = egui::vec2(middle.width, top.height + middle.height + bottom.height);
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            top.draw(ui, rect.min);
            middle.draw(ui, rect.min + egui::vec2(0.0, top.height - 1.0));
            bottom.draw(
                ui,
                rect.min + egui::vec2(0.0, top.height + middle.height - 2.0),
            );

            let gauge_rect = egui::Rect::from_min_size(
                egui::pos2(
                    rect.center().x - background.width * 0.5,
                    rect.bottom() - 24.0,
                ),
                egui::vec2(background.width, background.height),
            );
            background.draw_stretched(ui, gauge_rect);
            let fraction = gauge_fraction(hp.into(), max_hp.into());
            if fraction > 0.0 {
                let mut fill_rect = gauge_rect;
                fill_rect.set_width(foreground.width * fraction);
                let mut uv = foreground.uv;
                uv.set_width(uv.width() * fraction);
                ui.painter()
                    .image(foreground.texture_id, fill_rect, uv, egui::Color32::WHITE);
            }
            let hp_text = format!("{hp} / {max_hp}");
            ui.put(
                gauge_rect.translate(egui::vec2(1.0, 1.0)),
                egui::Label::new(&hp_text),
            );
            ui.put(
                gauge_rect,
                egui::Label::new(egui::RichText::new(hp_text).color(egui::Color32::WHITE)),
            );

            let mut title = egui::Rect::from_min_size(
                rect.min + egui::vec2(0.0, 11.0),
                egui::vec2(rect.width(), 20.0),
            );
            ui.put(title, egui::Label::new(name));
            title = title.translate(egui::vec2(0.0, 14.0));
            ui.put(title, egui::Label::new(format!("Level: {level}")));
        });
    Some(())
}

pub fn ui_selected_target_system(
    mut egui_context: EguiContexts,
    mut ui_state: Local<UiSelectedTargetState>,
    ui_state_windows: Res<UiStateWindows>,
    query_target: Query<(
        &AbilityValues,
        Option<&EffectivePlayerStats>,
        &ClientEntityName,
        Option<&Dead>,
        &HealthPoints,
        Option<&Npc>,
        Option<&CharacterInfo>,
        Option<&PlayerCharacter>,
    )>,
    ui_resources: Res<UiResources>,
    dialog_assets: Res<Assets<Dialog>>,
    mut selected_target: ResMut<SelectedTarget>,
    rml_ui: Option<ResMut<RmlUiPort>>,
) {
    let mut hud = rml_ui
        .filter(|ui| ui.hud.ready)
        .map(|ui| &mut ui.into_inner().hud);
    if let Some(hud) = &mut hud {
        hud.set_class("hud-target", "hud-hidden", true);
    }
    let Some(entity) = selected_target.selected else {
        ui_state.observe(None, 0);
        return;
    };
    let Ok((ability_values, effective_stats, name, dead, health_points, npc, character, player)) =
        query_target.get(entity)
    else {
        selected_target.selected = None;
        ui_state.observe(None, 0);
        return;
    };
    if dead.is_some() && npc.is_some() {
        selected_target.selected = None;
        ui_state.observe(None, 0);
        return;
    }

    let hp = health_points.hp.max(0);
    let reported_max_hp =
        effective_stats.map_or_else(|| ability_values.get_max_health(), |stats| stats.max_health);
    let observed_hp = ui_state.observe(Some(entity), hp);
    let level = ability_values.get_level();
    // Remote player ability values are estimated from their spawn data, which lacks base stats.
    let max_hp = if character.is_some() && player.is_none() {
        reported_max_hp.max(observed_hp)
    } else {
        reported_max_hp.max(0)
    };
    if let Some(hud) = hud {
        hud.set_class("hud-target", "hud-hidden", false);
        hud.set_text("hud-target-name", name.as_str());
        hud.set_text(
            "hud-target-level",
            if level > 0 {
                format!("Lv. {level}")
            } else {
                String::new()
            },
        );
        hud.set_meter("hud-target-hp", hp.into(), max_hp.into());
        return;
    }

    let legacy = dialog_assets
        .get(&ui_resources.dialog_player_info)
        .is_some();
    let ctx = egui_context.ctx_mut();
    if legacy {
        if !ui_state_windows.selected_target_ui_open {
            return;
        }
        if draw_legacy_target(
            ctx,
            &ui_resources,
            name.as_str(),
            level,
            hp,
            reported_max_hp,
        )
        .is_some()
        {
            return;
        }
    }

    let hp_fraction = gauge_fraction(hp.into(), max_hp.into());
    egui::Area::new(egui::Id::new("native_target_status"))
        .anchor(egui::Align2::CENTER_TOP, [0.0, 10.0])
        .show(ctx, |ui| {
            rose_style::panel().show(ui, |ui| {
                draw_hud_heading(ui, TARGET_STATUS_WIDTH, name.as_str(), level, true);
                draw_hud_gauge(
                    ui,
                    TARGET_STATUS_WIDTH,
                    16.0,
                    hp_fraction,
                    HEALTH_COLOR,
                    Some(&format!("HP {hp} / {max_hp}")),
                );
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observed_health_keeps_the_highest_value_only_for_the_current_target() {
        let mut state = UiSelectedTargetState::default();
        let first = Some(Entity::from_raw(1));
        let second = Some(Entity::from_raw(2));
        assert_eq!(state.observe(first, 80), 80);
        assert_eq!(state.observe(first, 20), 80);
        assert_eq!(state.observe(second, 30), 30);
        assert_eq!(state.observe(None, 0), 0);
        assert_eq!(state.observe(first, 50), 50);
    }
}
