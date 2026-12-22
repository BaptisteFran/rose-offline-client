use bevy::{
    ecs::query::WorldQuery,
    prelude::{Assets, Entity, EventWriter, Query, Res, ResMut, With},
    time::Time,
};
use bevy_egui::{egui, EguiContexts};
use rose_data::{AmmoIndex, EquipmentIndex, Item, ItemClass};
use rose_game_common::components::{
    AbilityValues, CharacterInfo, EffectivePlayerStats, Equipment, ExperiencePoints, HealthPoints,
    Level, ManaPoints, StatusEffects,
};

use crate::{
    components::PlayerCharacter,
    resources::{GameData, SelectedTarget, UiResources},
    rmlui::{BuffVisual, RmlUiPort},
    ui::{
        rose_style,
        tooltips::{PlayerTooltipQuery, PlayerTooltipQueryItem},
        ui_add_item_tooltip,
        ui_drag_and_drop_system::ui_modal_open,
        ui_status_effects_system::{draw_status_effect_tray, status_effect_icons},
        widgets::{DataBindings, Dialog, DrawText},
        DragAndDropId, DragAndDropSlot, UiSoundEvent, UiStateWindows,
    },
};

const IID_GAUGE_HP: i32 = 6;
const IID_GAUGE_MP: i32 = 7;
const IID_GAUGE_EXP: i32 = 8;
const IID_BTN_MENU: i32 = 11;

const PLAYER_STATUS_WIDTH: f32 = 200.0;
pub(super) const HEALTH_COLOR: egui::Color32 = egui::Color32::from_rgb(157, 48, 47);
const MANA_COLOR: egui::Color32 = egui::Color32::from_rgb(50, 93, 162);
const EXP_COLOR: egui::Color32 = egui::Color32::from_rgb(190, 152, 64);

#[derive(WorldQuery)]
pub struct PlayerQuery<'w> {
    entity: Entity,
    ability_values: &'w AbilityValues,
    effective_stats: Option<&'w EffectivePlayerStats>,
    character_info: &'w CharacterInfo,
    level: &'w Level,
    health_points: &'w HealthPoints,
    mana_points: &'w ManaPoints,
    experience_points: &'w ExperiencePoints,
    equipment: &'w Equipment,
    status_effects: Option<&'w StatusEffects>,
}

pub(super) fn gauge_fraction(current: f64, maximum: f64) -> f32 {
    if maximum > 0.0 {
        (current / maximum).clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

pub(super) fn draw_hud_heading(
    ui: &mut egui::Ui,
    width: f32,
    name: &str,
    level: i32,
    centered: bool,
) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 18.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let font = egui::FontId::proportional(14.0);
    let level = (level > 0).then(|| {
        painter.layout_no_wrap(
            format!("Lv. {level}"),
            font.clone(),
            egui::Color32::from_rgb(226, 198, 129),
        )
    });
    let reserved = level.as_ref().map_or(0.0, |level| level.size().x + 8.0);
    let mut name_layout =
        egui::text::LayoutJob::simple_singleline(name.to_owned(), font, egui::Color32::WHITE);
    name_layout.wrap.max_width = (width - reserved).max(0.0);
    name_layout.wrap.max_rows = 1;
    name_layout.wrap.break_anywhere = true;
    let name = ui.fonts(|fonts| fonts.layout_job(name_layout));
    let name_x = if centered {
        rect.center().x - (name.size().x + reserved) * 0.5
    } else {
        rect.left()
    };
    let level_x = name_x + name.size().x + 8.0;
    painter.galley(
        egui::pos2(name_x, rect.center().y - name.size().y * 0.5),
        name,
    );
    if let Some(level) = level {
        let x = if centered {
            level_x
        } else {
            rect.right() - level.size().x
        };
        painter.galley(egui::pos2(x, rect.center().y - level.size().y * 0.5), level);
    }
}

pub(super) fn draw_hud_gauge(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    fraction: f32,
    fill: egui::Color32,
    text: Option<&str>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, egui::Color32::from_gray(31));
    if fraction > 0.0 {
        let mut fill_rect = rect.shrink(1.0);
        fill_rect.set_width(fill_rect.width() * fraction);
        painter.rect_filled(fill_rect, 1.0, fill);
    }
    if let Some(text) = text {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(11.0),
            egui::Color32::WHITE,
        );
    }
    response
}

fn equipped_weapon_or_ammo(
    player: &PlayerQueryItem,
    game_data: &GameData,
    ammo_only: bool,
) -> Option<Item> {
    if ammo_only && player.ability_values.is_driving {
        return None;
    }
    let weapon = player
        .equipment
        .get_equipment_item(EquipmentIndex::Weapon)?;
    let ammo = game_data
        .items
        .get_weapon_item(weapon.item.item_number)
        .and_then(|data| {
            let ammo_index = match data.item_data.class {
                ItemClass::Bow | ItemClass::Crossbow => AmmoIndex::Arrow,
                ItemClass::Gun | ItemClass::DualGuns => AmmoIndex::Bullet,
                ItemClass::Launcher => AmmoIndex::Throw,
                _ => return None,
            };
            player.equipment.get_ammo_item(ammo_index)
        });
    ammo.map(|ammo| Item::Stackable(ammo.clone()))
        .or_else(|| (!ammo_only).then(|| Item::Equipment(weapon.clone())))
}

fn draw_equipped_item_slot(
    ui: &mut egui::Ui,
    item: Option<&Item>,
    player_tooltip_data: Option<&PlayerTooltipQueryItem>,
    game_data: &GameData,
    ui_resources: &UiResources,
) {
    let mut dragged_item = None;
    let mut dropped_item = None;
    let response = ui.add(DragAndDropSlot::with_item(
        DragAndDropId::NotDraggable,
        item,
        None,
        game_data,
        ui_resources,
        |_| false,
        &mut dragged_item,
        &mut dropped_item,
        [40.0, 40.0],
    ));
    if let Some(item) = item {
        response.on_hover_ui(|ui| ui_add_item_tooltip(ui, game_data, player_tooltip_data, item));
    }
}

pub fn ui_player_info_system(
    mut egui_context: EguiContexts,
    mut ui_state_windows: ResMut<UiStateWindows>,
    mut ui_sound_events: EventWriter<UiSoundEvent>,
    query_player: Query<PlayerQuery, With<PlayerCharacter>>,
    query_player_tooltip: Query<PlayerTooltipQuery, With<PlayerCharacter>>,
    game_data: Res<GameData>,
    ui_resources: Res<UiResources>,
    dialog_assets: Res<Assets<Dialog>>,
    mut selected_target: ResMut<SelectedTarget>,
    time: Res<Time>,
    mut rml_ui: Option<ResMut<RmlUiPort>>,
) {
    let Ok(player) = query_player.get_single() else {
        if let Some(port) = rml_ui.as_deref_mut() {
            port.hud.visible = false;
            port.hud
                .take_matching_clicks(|id| id.starts_with("hud-player"));
        }
        return;
    };
    let player_tooltip_data = query_player_tooltip.get_single().ok();
    let hp = player.health_points.hp;
    let mp = player.mana_points.mp;
    let (max_hp, max_mp) = player.effective_stats.map_or_else(
        || {
            (
                player.ability_values.get_max_health(),
                player.ability_values.get_max_mana(),
            )
        },
        |stats| (stats.max_health, stats.max_mana),
    );
    let xp = player.experience_points.xp;
    let need_xp = game_data
        .ability_value_calculator
        .calculate_levelup_require_xp(player.level.level);
    let hp_fraction = gauge_fraction(hp.into(), max_hp.into());
    let mp_fraction = gauge_fraction(mp.into(), max_mp.into());
    let xp_fraction = gauge_fraction(xp as f64, need_xp as f64);
    let ctx = egui_context.ctx_mut();

    if let Some(port) = rml_ui.as_deref_mut().filter(|ui| ui.hud.ready) {
        let blocked = port.native_pointer_blocked() || ui_modal_open(ctx, &ui_state_windows);
        let hud = &mut port.hud;
        let clicks = hud.take_matching_clicks(|id| id.starts_with("hud-player"));
        if hud.visible && !blocked && !clicks.is_empty() {
            selected_target.selected = Some(player.entity);
        }
        hud.visible = true;
        hud.set_text("hud-player-name", player.character_info.name.as_str());
        hud.set_text("hud-player-level", format!("Lv. {}", player.level.level));
        hud.set_meter("hud-player-hp", hp.into(), max_hp.into());
        hud.set_meter("hud-player-mp", mp.into(), max_mp.into());
        hud.set_property(
            "hud-player-xp-fill",
            "width",
            format!("{:.3}%", xp_fraction * 100.0),
        );
        let ammo = equipped_weapon_or_ammo(&player, &game_data, true);
        hud.set_slot(
            "hud-player-ammo-icon",
            DragAndDropSlot::item_visual(ammo.as_ref(), None, &game_data, &ui_resources),
        );
        let buffs: Vec<_> = player
            .status_effects
            .into_iter()
            .flat_map(|effects| status_effect_icons(effects, &game_data, &ui_resources, &time))
            .collect();
        hud.set_buffs(
            buffs
                .iter()
                .map(|icon| BuffVisual {
                    initial: icon.data.name.chars().next().unwrap_or('?'),
                    sprite: icon.sprite.clone(),
                    expiring: icon.expiring(),
                })
                .collect(),
        );

        if let Some(id) = hud.hovered().filter(|_| {
            !blocked
                && !ctx.input(|input| input.pointer.any_down())
                && ctx
                    .pointer_hover_pos()
                    .is_some_and(|pos| ctx.layer_id_at(pos) == Some(egui::LayerId::background()))
        }) {
            let tooltip_id = egui::Id::new(id);
            match id {
                "hud-player-xp" => {
                    egui::show_tooltip_at_pointer(ctx, tooltip_id, |ui| {
                        ui.label(format!(
                            "EXP: {xp} / {need_xp} ({:.2}%)",
                            xp_fraction * 100.0
                        ));
                    });
                }
                "hud-player-ammo" | "hud-player-ammo-icon" => {
                    if let Some(item) = &ammo {
                        egui::show_tooltip_at_pointer(ctx, tooltip_id, |ui| {
                            ui_add_item_tooltip(ui, &game_data, player_tooltip_data.as_ref(), item);
                        });
                    }
                }
                id => {
                    if let Some(icon) = id
                        .strip_prefix("hud-player-buff-")
                        .and_then(|index| index.parse::<usize>().ok())
                        .and_then(|index| buffs.get(index))
                    {
                        egui::show_tooltip_at_pointer(ctx, tooltip_id, |ui| icon.tooltip(ui, true));
                    }
                }
            }
        }
        return;
    }

    let Some(dialog) = dialog_assets.get(&ui_resources.dialog_player_info) else {
        let ammo = equipped_weapon_or_ammo(&player, &game_data, true);
        let response = egui::Area::new(egui::Id::new("native_player_status"))
            .anchor(egui::Align2::LEFT_TOP, [10.0, 10.0])
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    rose_style::panel().show(ui, |ui| {
                        ui.set_width(PLAYER_STATUS_WIDTH);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        draw_hud_heading(
                            ui,
                            PLAYER_STATUS_WIDTH,
                            &player.character_info.name,
                            player.level.level as i32,
                            false,
                        );
                        for (name, value, max, fraction, color) in [
                            ("HP", hp, max_hp, hp_fraction, HEALTH_COLOR),
                            ("MP", mp, max_mp, mp_fraction, MANA_COLOR),
                        ] {
                            draw_hud_gauge(
                                ui,
                                PLAYER_STATUS_WIDTH,
                                16.0,
                                fraction,
                                color,
                                Some(&format!("{name} {} / {}", value.max(0), max.max(0))),
                            );
                        }
                        draw_hud_gauge(ui, PLAYER_STATUS_WIDTH, 6.0, xp_fraction, EXP_COLOR, None)
                            .on_hover_text(format!(
                                "EXP: {xp} / {need_xp} ({:.2}%)",
                                xp_fraction * 100.0
                            ));
                    });
                    if let Some(ammo) = &ammo {
                        draw_equipped_item_slot(
                            ui,
                            Some(ammo),
                            player_tooltip_data.as_ref(),
                            &game_data,
                            &ui_resources,
                        );
                    }
                });
                if let Some(status_effects) = player.status_effects {
                    ui.scope(|ui| {
                        ui.set_max_width(PLAYER_STATUS_WIDTH);
                        draw_status_effect_tray(
                            ui,
                            status_effects,
                            &game_data,
                            &ui_resources,
                            &time,
                            true,
                        );
                    });
                }
            });
        if response.response.clicked() {
            selected_target.selected = Some(player.entity);
        }
        return;
    };

    let mut response_menu_button = None;
    let response = egui::Window::new("Player Info")
        .anchor(egui::Align2::LEFT_TOP, [0.0, 0.0])
        .frame(egui::Frame::none())
        .title_bar(false)
        .resizable(false)
        .default_width(dialog.width)
        .default_height(dialog.height)
        .show(ctx, |ui| {
            dialog.draw(
                ui,
                DataBindings {
                    sound_events: Some(&mut ui_sound_events),
                    response: &mut [(IID_BTN_MENU, &mut response_menu_button)],
                    gauge: &mut [
                        (IID_GAUGE_HP, &hp_fraction, &format!("{hp}/{max_hp}")),
                        (IID_GAUGE_MP, &mp_fraction, &format!("{mp}/{max_mp}")),
                        (
                            IID_GAUGE_EXP,
                            &xp_fraction,
                            &format!("{:.2}%", xp_fraction * 100.0),
                        ),
                    ],
                    ..Default::default()
                },
                |ui, _| {
                    ui.add_label_in(
                        egui::Rect::from_min_max(egui::pos2(15.0, 8.0), egui::pos2(150.0, 25.0)),
                        egui::RichText::new(&player.character_info.name)
                            .color(egui::Color32::from_rgb(0, 255, 42))
                            .font(egui::FontId::new(
                                14.0,
                                egui::FontFamily::Name("Ubuntu-M".into()),
                            )),
                    );
                    ui.add_label_in(
                        egui::Rect::from_min_max(egui::pos2(180.0, 8.0), egui::pos2(230.0, 25.0)),
                        egui::RichText::new(player.level.level.to_string())
                            .color(egui::Color32::YELLOW)
                            .font(egui::FontId::new(
                                14.0,
                                egui::FontFamily::Name("Ubuntu-M".into()),
                            )),
                    );
                    let item = equipped_weapon_or_ammo(&player, &game_data, false);
                    ui.allocate_ui_at_rect(
                        egui::Rect::from_min_size(
                            ui.min_rect().min + egui::vec2(186.0, 36.0),
                            egui::vec2(40.0, 40.0),
                        ),
                        |ui| {
                            draw_equipped_item_slot(
                                ui,
                                item.as_ref(),
                                player_tooltip_data.as_ref(),
                                &game_data,
                                &ui_resources,
                            )
                        },
                    );
                },
            );
        });
    if response.is_some_and(|response| response.response.clicked()) {
        selected_target.selected = Some(player.entity);
    }
    if let Some(button) = response_menu_button {
        if button.clicked() {
            ui_state_windows.menu_open = !ui_state_windows.menu_open;
        }
        if button.clicked_elsewhere() && dialog_assets.get(&ui_resources.dialog_game_menu).is_some()
        {
            ui_state_windows.menu_open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gauges_handle_missing_maxima_and_out_of_range_values() {
        assert_eq!(gauge_fraction(25.0, 100.0), 0.25);
        assert_eq!(gauge_fraction(10.0, 0.0), 0.0);
        assert_eq!(gauge_fraction(-1.0, 100.0), 0.0);
        assert_eq!(gauge_fraction(150.0, 100.0), 1.0);
    }
}
