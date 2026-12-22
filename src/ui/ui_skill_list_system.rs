use std::time::Duration;

use bevy::{
    ecs::query::WorldQuery,
    prelude::{Entity, EventWriter, Local, Query, Res, ResMut, With},
};
use bevy_egui::{egui, EguiContexts};
use rose_data::{AbilityType, SkillCooldown, SkillData, SkillDatabase, SkillId, SkillType};
use rose_data_irose::IroseSkillPageType;
use rose_game_common::{
    components::{CharacterInfo, SkillList, SkillPoints, SkillSlot},
    messages::client::ClientMessage,
};

use crate::{
    bundles::ability_values_get_value,
    components::{Cooldowns, Dead, PlayerCharacter},
    events::PlayerCommandEvent,
    resources::{GameConnection, GameData, UiResources, UiSpriteSheetType},
    systems::can_activate_skill as can_activate,
    ui::{
        rose_style,
        tooltips::{PlayerTooltipQuery, PlayerTooltipQueryItem, SkillTooltipType},
        ui_add_skill_tooltip, DragAndDropId, DragAndDropSlot, UiStateDragAndDrop, UiStateWindows,
    },
};

use super::{
    ui_drag_and_drop_system::{plain_slot_gesture, ui_modal_open},
    ui_skill_tree_system::has_skill_tree,
};

#[cfg(feature = "rmlui")]
use crate::rmlui::{push_escaped_text, with_hit_ui, Panel, RmlUiPort};
#[cfg(feature = "rmlui")]
use std::fmt::Write;

const PAGES: [(IroseSkillPageType, &str); 4] = [
    (IroseSkillPageType::Basic, "Basic"),
    (IroseSkillPageType::Active, "Actives"),
    (IroseSkillPageType::Passive, "Passives"),
    (IroseSkillPageType::Clan, "Unique"),
];

#[derive(Default)]
pub struct UiStateSkillList {
    entity: Option<Entity>,
    page: usize,
    selected: Option<usize>,
    #[cfg(feature = "rmlui")]
    job_page: Option<usize>,
    #[cfg(feature = "rmlui")]
    last_icon_click: Option<((usize, usize, SkillId), f64)>,
}

#[cfg(feature = "rmlui")]
impl UiStateSkillList {
    fn click_icon(&mut self, slot: SkillSlot, id: SkillId, time: f64) -> bool {
        let key = (slot.0, slot.1, id);
        // egui 0.22 counts recent clicks globally, including clicks on other documents.
        if self
            .last_icon_click
            .take()
            .is_some_and(|(previous, when)| previous == key && (0.0..0.3).contains(&(time - when)))
        {
            true
        } else {
            self.last_icon_click = Some((key, time));
            false
        }
    }
}

#[derive(WorldQuery)]
pub struct PlayerQuery<'w> {
    entity: Entity,
    character_info: &'w CharacterInfo,
    skill_list: &'w SkillList,
    skill_points: &'w SkillPoints,
    cooldowns: &'w Cooldowns,
    dead: Option<&'w Dead>,
}

pub(super) fn next_skill_rank<'a>(
    skills: &'a SkillDatabase,
    current: &SkillData,
) -> Option<&'a SkillData> {
    let next = skills.get_skill(SkillId::new(current.id.get().checked_add(1)?)?)?;
    (next.base_skill_id == current.base_skill_id
        && Some(next.level) == current.level.checked_add(1))
    .then_some(next)
}

pub(super) struct SkillUpgrade {
    level: u32,
    cost: u32,
}

impl SkillUpgrade {
    pub(super) fn next(skills: &SkillDatabase, skill: &SkillData) -> Option<Self> {
        let next = next_skill_rank(skills, skill)?;
        Some(Self {
            level: next.level,
            cost: next.learn_point_cost,
        })
    }

    pub(super) fn enabled(&self, points: &SkillPoints, connected: bool) -> bool {
        connected && points.points >= self.cost
    }

    pub(super) fn hint(&self, points: &SkillPoints, connected: bool) -> String {
        let cost = self.cost;
        if !connected {
            "Not connected.".into()
        } else if points.points < cost {
            format!("Not enough skill points (need {cost} SP).")
        } else {
            format!("Level up to {} ({cost} SP)", self.level)
        }
    }

    pub(super) fn request(
        &self,
        slot: SkillSlot,
        points: &SkillPoints,
        connection: Option<&GameConnection>,
    ) {
        if let Some(connection) = connection.filter(|_| self.enabled(points, true)) {
            connection
                .client_message_tx
                .send(ClientMessage::LevelUpSkill { skill_slot: slot })
                .ok();
        }
    }
}

pub(super) fn draw_skill_upgrade(
    ui: &mut egui::Ui,
    skill: &SkillData,
    slot: SkillSlot,
    points: &SkillPoints,
    game_data: &GameData,
    connection: Option<&GameConnection>,
) {
    let Some(upgrade) = SkillUpgrade::next(&game_data.skills, skill) else {
        return;
    };
    let hint = upgrade.hint(points, connection.is_some());
    if ui
        .add_enabled(
            upgrade.enabled(points, connection.is_some()),
            rose_style::button("+"),
        )
        .on_hover_text(&hint)
        .on_disabled_hover_text(hint)
        .clicked()
    {
        upgrade.request(slot, points, connection);
    }
}

fn cooldown_remaining(cooldowns: &Cooldowns, skill: &SkillData) -> Duration {
    let local = match skill.cooldown {
        SkillCooldown::Skill { .. } => cooldowns.skills.get(&skill.id.get()),
        SkillCooldown::Group { group, .. } => cooldowns.skill_groups.get(&group.get()),
    };
    [cooldowns.global.as_ref(), local.and_then(Option::as_ref)]
        .into_iter()
        .flatten()
        .map(|(remaining, _)| *remaining)
        .max()
        .unwrap_or_default()
}

fn skill_costs(
    skill: &SkillData,
    game_data: &GameData,
    player: Option<&PlayerTooltipQueryItem>,
    mut visit: impl FnMut(String, bool),
) {
    for &(ability, mut cost) in &skill.use_ability {
        let current = player.and_then(|player| {
            if ability == AbilityType::Mana {
                cost = player.mana_cost(cost);
            }
            ability_values_get_value(
                ability,
                player.ability_values,
                Some(player.character_info),
                Some(player.experience_points),
                Some(player.health_points),
                Some(player.inventory),
                Some(player.level),
                Some(player.mana_points),
                Some(player.move_speed),
                Some(player.skill_points),
                Some(player.stamina),
                Some(player.stat_points),
                Some(player.team),
                Some(player.union_membership),
            )
        });
        let text = format!(
            "{} {cost}",
            game_data.string_database.get_ability_type(ability)
        );
        visit(text, current.is_some_and(|value| value < cost));
    }
}

fn draw_skill_costs(
    ui: &mut egui::Ui,
    skill: &SkillData,
    game_data: &GameData,
    player: Option<&PlayerTooltipQueryItem>,
) {
    if !skill.use_ability.is_empty() {
        ui.horizontal_wrapped(|ui| {
            skill_costs(skill, game_data, player, |text, unmet| {
                if unmet {
                    ui.colored_label(ui.visuals().error_fg_color, text);
                } else {
                    ui.weak(text);
                }
            })
        });
    }
}

fn skill_title(skill: &SkillData) -> String {
    if skill.level > 0 {
        format!("{} (Lv. {})", skill.name, skill.level)
    } else {
        skill.name.to_owned()
    }
}

fn draw_skill_icon(
    ui: &mut egui::Ui,
    skill: &SkillData,
    slot: SkillSlot,
    cooldowns: Option<&Cooldowns>,
    game_data: &GameData,
    ui_resources: &UiResources,
    dnd: &mut UiStateDragAndDrop,
    can_drag: bool,
) -> egui::Response {
    let can_drag = can_drag && ui.input(|input| plain_slot_gesture(input.modifiers));
    let id = DragAndDropId::Skill(slot);
    if ui_resources
        .get_sprite_by_index(UiSpriteSheetType::Skill, skill.icon_number as usize)
        .is_some()
    {
        let mut dropped_item = None;
        ui.add(
            DragAndDropSlot::with_skill(
                id,
                Some(&skill.id),
                cooldowns,
                game_data,
                ui_resources,
                |_| false,
                &mut dnd.dragged_item,
                &mut dropped_item,
                [40.0, 40.0],
            )
            .native(can_drag),
        )
    } else {
        // Missing art must not make an otherwise valid skill impossible to put on the hotbar.
        let sense = if can_drag {
            egui::Sense::click_and_drag()
        } else {
            egui::Sense::click()
        };
        let response = ui.add(
            rose_style::button(format!("#{}", skill.id.get()))
                .min_size(egui::vec2(40.0, 40.0))
                .sense(sense),
        );
        if can_drag && response.drag_started_by(egui::PointerButton::Primary) {
            dnd.dragged_item.get_or_insert(id);
        }
        response
    }
}

#[cfg(feature = "rmlui")]
const SKILLS_SCROLL: &str = "skills-scroll";

#[cfg(feature = "rmlui")]
fn skill_control_id(control: &str, slot: SkillSlot, id: SkillId) -> String {
    let SkillSlot(page, index) = slot;
    format!("skills-{control}-{page}-{index}-{}", id.get())
}

#[cfg(feature = "rmlui")]
#[allow(clippy::too_many_arguments)]
fn draw_rml_skills(
    ctx: &egui::Context,
    panel: &mut Panel,
    state: &mut UiStateSkillList,
    windows: &mut UiStateWindows,
    enabled: bool,
    can_interact: bool,
    player: &PlayerQueryItem,
    player_tooltip: Option<&PlayerTooltipQueryItem>,
    game_data: &GameData,
    ui_resources: &UiResources,
    connection: Option<&GameConnection>,
    dnd: &mut UiStateDragAndDrop,
    player_commands: &mut EventWriter<PlayerCommandEvent>,
) {
    let clicks = panel.take_clicks();
    let clicked = |id: &str| enabled && clicks.iter().any(|click| click == id);
    if clicked("skills-close") {
        windows.skill_list_open = false;
        panel.visible = false;
        state.last_icon_click = None;
        return;
    }
    panel.visible = true;
    let show_tree = has_skill_tree(&game_data.job_class, player.character_info.job);
    if show_tree && clicked("skills-tree") {
        windows.skill_tree_open = !windows.skill_tree_open;
    }
    panel.set_class("skills-tree", "progression-hidden", !show_tree);
    panel.set_class("skills-tree", "active", windows.skill_tree_open);
    panel.set_text(
        "skills-points",
        format!("Skill Points: {}", player.skill_points.points),
    );

    let [basic, active, passive, unique] = PAGES.map(|(page, _)| page as usize);
    for id in clicks.iter().filter(|_| enabled) {
        let page = match id.as_str() {
            "skills-tab-basic" => basic,
            "skills-tab-job" => state.job_page.unwrap_or(active),
            "skills-tab-active" => active,
            "skills-tab-passive" => passive,
            "skills-tab-unique" => unique,
            _ => continue,
        };
        if page != state.page {
            state.page = page;
            state.selected = None;
            state.last_icon_click = None;
        }
        if page == active || page == passive {
            state.job_page = Some(page);
        }
    }
    let page = state.page;
    for (pane, _) in PAGES {
        let pane = pane as usize;
        panel.set_class(
            format!("skills-page-{pane}"),
            "progression-hidden",
            pane != page,
        );
    }
    let on_job_page = page == active || page == passive;
    for (id, selected) in [
        ("basic", page == basic),
        ("job", on_job_page),
        ("unique", page == unique),
        ("active", page == active),
        ("passive", page == passive),
    ] {
        panel.set_class(format!("skills-tab-{id}"), "active", selected);
    }
    for id in ["skills-tab-active", "skills-tab-passive"] {
        panel.set_class(id, "progression-hidden", !on_job_page);
    }
    panel.set_class("skills-tab-label", "progression-hidden", on_job_page);
    panel.set_text(
        "skills-tab-label",
        if page == unique { "Unique 1" } else { "Basic" },
    );

    let entries = player
        .skill_list
        .get_page(page)
        .map_or(&[][..], |page| page.skills.as_slice());
    let mut markup = String::new();
    let mut boxes = Vec::new();
    if entries.iter().all(Option::is_none) {
        markup.push_str("<div class=\"progression-empty\" style=\"width:100%;\">No learned skills on this page.</div>");
    }
    let (can_drag, time, any_click) = ctx.input(|input| {
        (
            can_interact && plain_slot_gesture(input.modifiers),
            input.time,
            input.pointer.any_click(),
        )
    });
    let mut icon_clicked = false;
    let mut used = false;
    for (index, entry) in entries.iter().enumerate() {
        let Some(skill_id) = *entry else {
            markup.push_str("<div class=\"progression-slot skill-grid-slot empty\"/>");
            continue;
        };
        let slot = SkillSlot(page, index);
        let id = skill_control_id("slot", slot, skill_id);
        boxes.push(id.clone());
        let Some(skill) = game_data.skills.get_skill(skill_id) else {
            let _ = write!(markup, "<div id=\"{id}\" class=\"progression-slot skill-grid-slot empty\"><div class=\"progression-art-fallback\">#{}</div></div>", skill_id.get());
            if enabled && panel.hovered_in_scroll(ctx, &id, SKILLS_SCROLL) {
                egui::show_tooltip_at_pointer(ctx, egui::Id::new(id), |ui| {
                    ui.label(format!("Unknown skill #{}", skill_id.get()));
                });
            }
            continue;
        };
        let usable = can_activate(skill);
        let remaining = usable
            .then(|| cooldown_remaining(player.cooldowns, skill))
            .unwrap_or_default();
        let rect = panel.rect(&id);
        let mut ignored_drop = None;
        let widget = DragAndDropSlot::with_skill(
            DragAndDropId::Skill(slot),
            Some(&skill_id),
            usable.then_some(player.cooldowns),
            game_data,
            ui_resources,
            |_| false,
            &mut dnd.dragged_item,
            &mut ignored_drop,
            rect.map_or(egui::vec2(40.0, 40.0), |rect| rect.size()),
        );
        let mut visual = widget.rml_visual();
        let percent = visual.cooldown.take().unwrap_or_default().clamp(0.0, 1.0) * 100.0;
        let _ = write!(
            markup,
            "<div id=\"{id}\" class=\"progression-slot skill-grid-slot\">"
        );
        if visual.sprite.is_none() {
            let _ = write!(
                markup,
                "<div class=\"progression-art-fallback\">#{}</div>",
                skill_id.get()
            );
        }
        let _ = write!(markup, "<div id=\"{id}-image\" class=\"progression-art\"/><div id=\"{id}-cooldown\" class=\"skill-grid-cooldown\"/><div id=\"{id}-timer\" class=\"skill-grid-cooldown-label\"/>");
        if skill.level > 0 {
            let _ = write!(
                markup,
                "<div class=\"progression-rank\">Lv. {}</div>",
                skill.level
            );
        }
        panel.set_slot(format!("{id}-image"), visual);
        panel.set_property(format!("{id}-cooldown"), "height", format!("{percent:.2}%"));
        panel.set_text(
            format!("{id}-timer"),
            if remaining.is_zero() {
                String::new()
            } else {
                format!("{:.1}s", remaining.as_secs_f32())
            },
        );
        panel.set_class(
            format!("{id}-timer"),
            "progression-hidden",
            remaining.is_zero(),
        );

        if let Some((rect, clip)) = rect.zip(panel.scrolled_hit_rect(&id, SKILLS_SCROLL)) {
            let hovered = panel.hovered_in_scroll(ctx, &id, SKILLS_SCROLL);
            let response = with_hit_ui(ctx, &id, rect, enabled, |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(clip));
                ui.add(widget.rml_hit_only(can_drag, hovered))
            });
            if hovered && response.clicked() {
                icon_clicked = true;
                state.selected = Some(index);
                if state.click_icon(slot, skill_id, time)
                    && can_interact
                    && usable
                    && remaining.is_zero()
                {
                    player_commands.send(PlayerCommandEvent::UseSkill(slot));
                    used = true;
                }
            }
            if hovered {
                response.on_hover_ui(|ui| {
                    let extra = ui.input(|input| input.pointer.secondary_down());
                    ui_add_skill_tooltip(
                        ui,
                        if extra {
                            SkillTooltipType::Extra
                        } else {
                            SkillTooltipType::Detailed
                        },
                        game_data,
                        player_tooltip,
                        skill_id,
                    );
                });
            }
        }

        if let Some(upgrade) = SkillUpgrade::next(&game_data.skills, skill) {
            let plus = skill_control_id("upgrade", slot, skill_id);
            let _ = write!(markup, "<div id=\"{plus}\" class=\"progression-button progression-plus\"><div class=\"progression-button-label\">+</div></div>");
            panel.set_class(
                &plus,
                "disabled",
                !upgrade.enabled(player.skill_points, connection.is_some()),
            );
            if enabled && panel.hovered_in_scroll(ctx, &plus, SKILLS_SCROLL) {
                egui::show_tooltip_at_pointer(ctx, egui::Id::new(&plus), |ui| {
                    ui.label(upgrade.hint(player.skill_points, connection.is_some()));
                });
            }
            if clicked(&plus) {
                upgrade.request(slot, player.skill_points, connection);
            }
        }
        markup.push_str("</div>");
    }
    if !can_interact || (any_click && !icon_clicked) {
        state.last_icon_click = None;
    }
    panel.set_structure(&format!("skills-grid-{page}"), markup, boxes);

    // Publish selection after processing all hit-only widgets, including a same-frame change.
    let selected = state
        .selected
        .map(|index| SkillSlot(page, index))
        .and_then(|slot| {
            game_data
                .skills
                .get_skill(player.skill_list.get_skill(slot)?)
                .map(|skill| (slot, skill))
        });
    if let Some((slot, skill)) = selected {
        panel.set_class(skill_control_id("slot", slot, skill.id), "active", true);
    }
    for (index, id) in entries.iter().enumerate() {
        if let Some(id) = id.filter(|_| state.selected != Some(index)) {
            panel.set_class(
                skill_control_id("slot", SkillSlot(page, index), id),
                "active",
                false,
            );
        }
    }
    let mut costs = String::new();
    let mut can_use = false;
    if let Some((slot, skill)) = selected {
        let usable = can_activate(skill);
        let remaining = usable
            .then(|| cooldown_remaining(player.cooldowns, skill))
            .unwrap_or_default();
        can_use = can_interact && usable && remaining.is_zero();
        if can_use && !used && clicked("skills-use") {
            player_commands.send(PlayerCommandEvent::UseSkill(slot));
        }
        panel.set_text("skills-selected-name", skill_title(skill));
        panel.set_text(
            "skills-selected-status",
            if !remaining.is_zero() {
                format!("Cooldown: {:.1}s", remaining.as_secs_f32())
            } else if skill.skill_type == SkillType::Passive {
                "Passive".into()
            } else {
                String::new()
            },
        );
        skill_costs(skill, game_data, player_tooltip, |text, unmet| {
            costs.push_str(if unmet {
                "<span class=\"skill-cost unmet\">"
            } else {
                "<span class=\"skill-cost\">"
            });
            push_escaped_text(&mut costs, &text);
            costs.push_str("</span>");
        });
    } else {
        panel.set_text("skills-selected-name", "Select a skill");
        panel.set_text("skills-selected-status", "");
    }
    panel.set_markup("skills-selected-costs", costs);
    panel.set_class("skills-use", "disabled", !can_use);
}

pub fn ui_skill_list_system(
    mut egui_context: EguiContexts,
    mut state: Local<UiStateSkillList>,
    mut dnd: ResMut<UiStateDragAndDrop>,
    mut windows: ResMut<UiStateWindows>,
    mut player_commands: EventWriter<PlayerCommandEvent>,
    query_player: Query<PlayerQuery, With<PlayerCharacter>>,
    query_player_tooltip: Query<PlayerTooltipQuery, With<PlayerCharacter>>,
    game_data: Res<GameData>,
    ui_resources: Res<UiResources>,
    game_connection: Option<Res<GameConnection>>,
    #[cfg(feature = "rmlui")] mut rml_port: Option<ResMut<RmlUiPort>>,
) {
    #[cfg(feature = "rmlui")]
    let rml_port = rml_port.as_deref_mut().filter(|port| port.skills.ready);
    let Some(player) = query_player
        .get_single()
        .ok()
        .filter(|_| windows.skill_list_open)
    else {
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port {
            port.skills.visible = false;
            port.skills.take_clicks();
            state.last_icon_click = None;
        }
        return;
    };
    if state.entity != Some(player.entity) {
        *state = UiStateSkillList {
            entity: Some(player.entity),
            ..Default::default()
        };
    }
    let connection = game_connection
        .as_deref()
        .filter(|connection| !connection.client_message_tx.is_closed());
    let player_tooltip = query_player_tooltip.get_single().ok();
    let ctx = egui_context.ctx_mut();
    let can_interact = connection.is_some()
        && player.dead.is_none()
        && !ui_modal_open(ctx, &windows)
        && dnd.inventory_transfer.is_none();
    #[cfg(feature = "rmlui")]
    if let Some(port) = rml_port {
        let enabled = !ui_modal_open(ctx, &windows) && !port.native_pointer_blocked();
        draw_rml_skills(
            ctx,
            &mut port.skills,
            &mut state,
            &mut windows,
            enabled,
            enabled && can_interact,
            &player,
            player_tooltip.as_ref(),
            &game_data,
            &ui_resources,
            connection,
            &mut dnd,
            &mut player_commands,
        );
        return;
    }
    let mut toggle_tree = false;

    egui::Window::new("Skills")
        .frame(rose_style::panel())
        .open(&mut windows.skill_list_open)
        .collapsible(false)
        .default_width(345.0)
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Skill Points: {}", player.skill_points.points));
                if has_skill_tree(&game_data.job_class, player.character_info.job) {
                    toggle_tree = ui.add(rose_style::button("Skill Tree")).clicked();
                }
            });
            ui.horizontal_wrapped(|ui| {
                for &(page, name) in &PAGES {
                    let page = page as usize;
                    if ui.selectable_label(state.page == page, name).clicked() && state.page != page
                    {
                        state.page = page;
                        state.selected = None;
                    }
                }
            });
            ui.separator();

            let page = state.page;
            egui::ScrollArea::vertical()
                .id_source(("skill_page", page))
                .max_height(300.0)
                .drag_to_scroll(false)
                .show(ui, |ui| {
                    let mut occupied = false;
                    if let Some(page_slots) = player.skill_list.get_page(page) {
                        for (index, entry) in page_slots.skills.iter().enumerate() {
                            let Some(id) = *entry else { continue };
                            occupied = true;
                            let Some(skill) = game_data.skills.get_skill(id) else {
                                ui.weak(format!("Unknown skill #{}", id.get()));
                                continue;
                            };
                            let slot = SkillSlot(page, index);
                            let usable = can_activate(skill);
                            let remaining = usable
                                .then(|| cooldown_remaining(player.cooldowns, skill))
                                .unwrap_or_default();
                            ui.push_id(index, |ui| {
                                ui.horizontal(|ui| {
                                    let icon = draw_skill_icon(
                                        ui,
                                        skill,
                                        slot,
                                        usable.then_some(player.cooldowns),
                                        &game_data,
                                        &ui_resources,
                                        &mut dnd,
                                        can_interact,
                                    );
                                    let name = ui
                                        .vertical(|ui| {
                                            let title = skill_title(skill);
                                            let response = ui.selectable_label(
                                                state.selected == Some(index),
                                                title,
                                            );
                                            draw_skill_costs(
                                                ui,
                                                skill,
                                                &game_data,
                                                player_tooltip.as_ref(),
                                            );
                                            response
                                        })
                                        .inner;
                                    if icon.clicked() || name.clicked() {
                                        state.selected = Some(index);
                                    }
                                    if can_interact
                                        && usable
                                        && remaining.is_zero()
                                        && (icon.double_clicked() || name.double_clicked())
                                    {
                                        player_commands.send(PlayerCommandEvent::UseSkill(slot));
                                    }
                                    icon.on_hover_ui(|ui| {
                                        let extra =
                                            ui.input(|input| input.pointer.secondary_down());
                                        ui_add_skill_tooltip(
                                            ui,
                                            if extra {
                                                SkillTooltipType::Extra
                                            } else {
                                                SkillTooltipType::Detailed
                                            },
                                            &game_data,
                                            player_tooltip.as_ref(),
                                            id,
                                        );
                                    });
                                    if !remaining.is_zero() {
                                        ui.weak(format!("{:.1}s", remaining.as_secs_f32()));
                                    } else if skill.skill_type == SkillType::Passive {
                                        ui.weak("Passive");
                                    }
                                    draw_skill_upgrade(
                                        ui,
                                        skill,
                                        slot,
                                        player.skill_points,
                                        &game_data,
                                        connection,
                                    );
                                });
                            });
                        }
                    }
                    if !occupied {
                        ui.weak("No learned skills on this page.");
                    }
                });

            let selected_slot = state.selected.map(|index| SkillSlot(page, index));
            let selected_skill = selected_slot
                .and_then(|slot| player.skill_list.get_skill(slot))
                .and_then(|id| game_data.skills.get_skill(id));
            let can_use = can_interact
                && selected_skill.is_some_and(|skill| {
                    can_activate(skill) && cooldown_remaining(player.cooldowns, skill).is_zero()
                });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(can_use, rose_style::button("Use")).clicked() {
                    if let Some(slot) = selected_slot {
                        player_commands.send(PlayerCommandEvent::UseSkill(slot));
                    }
                }
                ui.weak("Double-click to use · Drag an icon to the hotbar");
            });
        });

    if toggle_tree {
        windows.skill_tree_open = !windows.skill_tree_open;
    }
}
