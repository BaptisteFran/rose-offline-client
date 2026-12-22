//! Equipment refining. Only the game connection applies result deltas; the UI
//! stages current inventory slots and displays the server's outcome.

use std::time::{Duration, Instant};

use bevy::{math::Vec3Swizzles, prelude::*};
use bevy_egui::{egui, EguiContexts};
use rose_data::{
    EquipmentItem, Item, ItemDatabase, ProductDatabase, SkillData, SkillId, SkillType, ZoneId,
};
use rose_game_common::{
    components::{Inventory, InventoryPageType, ItemSlot, ManaPoints, Npc, SkillList, SkillSlot},
    messages::ClientEntityId,
};

use super::{
    artisan::{inventory_label, item_label, load_products},
    RoseBrowserEvent,
};
use crate::{
    components::{ClientEntity, ClientEntityName, Dead, PersonalStore, Position},
    events::ChatboxEvent,
    resources::{ClientEntityList, GameConnection, GameData, WorldRates},
    ui::{
        rose_style::{button, panel},
        UiStateWindows,
    },
    Config,
};

mod model;
pub(super) use model::{decode_server, is_message};
use model::{
    displayed_percent, material_slot, prepare_attempt, recipe, target_equipment, wire_npc_id,
    wire_skill_slot, Cost, Material, Materials, Outcome, PendingAttempt, Refiner, Requirement,
    Staged, MAX_GRADE,
};

const NPC_RANGE: f32 = 6000.0; // Craft system's NPC range in zone coordinates.
const RESULT_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, Event)]
pub enum RefineRequest {
    Skill(SkillSlot),
    Npc(Entity),
}

pub(crate) fn supports_skill(skill: &SkillData) -> bool {
    skill.skill_type == SkillType::CreateWindow && skill.item_make_number == 42
}

fn skill_at<'a>(slot: SkillSlot, skills: &SkillList, data: &'a GameData) -> Option<&'a SkillData> {
    if !wire_skill_slot(slot) {
        return None;
    }
    let skill = data.skills.get_skill(skills.get_skill(slot)?)?;
    (skill.page == slot.0 && supports_skill(skill)).then_some(skill)
}

#[derive(Clone, Copy)]
enum Origin {
    Skill(SkillSlot, SkillId),
    Npc(Entity, ClientEntityId),
}

#[derive(Default)]
pub(super) struct RefiningUi {
    player: Option<Entity>,
    zone: Option<ZoneId>,
    origin: Option<Origin>,
    target: Option<Staged>,
    materials: Materials,
    pending: Option<PendingAttempt>,
    status: Option<String>,
}

impl RefiningUi {
    fn set_origin(&mut self, origin: Option<Origin>) {
        self.origin = origin;
        self.target = None;
        self.materials.fill(None);
        self.status = None;
        // Closing or reopening the window must not release an in-flight attempt.
    }
}

pub(super) fn ui_system(
    mut egui: EguiContexts,
    mut requests: EventReader<RefineRequest>,
    mut events: EventReader<RoseBrowserEvent>,
    mut chat: EventWriter<ChatboxEvent>,
    mut windows: ResMut<UiStateWindows>,
    connection: Option<Res<GameConnection>>,
    entities: Res<ClientEntityList>,
    data: Res<GameData>,
    world_rates: Option<Res<WorldRates>>,
    config: Res<Config>,
    player: Query<(
        &Inventory,
        &ManaPoints,
        &SkillList,
        &Position,
        Option<&Dead>,
        Option<&PersonalStore>,
    )>,
    npcs: Query<(&ClientEntity, &Position, Option<&ClientEntityName>), With<Npc>>,
    mut state: Local<RefiningUi>,
    mut products: Local<Option<Result<ProductDatabase, String>>>,
) {
    let conn = connection
        .as_deref()
        .filter(|conn| !conn.client_message_tx.is_closed());
    let player_entity = conn.and(entities.player_entity);
    if state.player != player_entity {
        windows.refine_open = false;
        *state = RefiningUi {
            player: player_entity,
            zone: entities.zone_id,
            ..Default::default()
        };
    } else if state.zone != entities.zone_id {
        windows.refine_open = false;
        state.zone = entities.zone_id;
    }
    if !windows.refine_open && state.origin.is_some() {
        state.set_origin(None);
    }
    let Some((conn, player_entity)) = conn.zip(player_entity) else {
        requests.clear();
        events.clear();
        return;
    };
    for RoseBrowserEvent(message) in events.iter() {
        if let Some(outcome) = PendingAttempt::receive(&mut state.pending, message) {
            if matches!(outcome, Outcome::Rolled { .. } | Outcome::Dropped { .. }) {
                state.target = None;
                state.materials.fill(None);
            }
            let text = outcome.text();
            chat.send(ChatboxEvent::System(text.clone()));
            state.status = Some(text);
        }
    }
    let Ok((inventory, mana, skills, position, dead, store)) = player.get(player_entity) else {
        return;
    };
    let npc_at = |entity| {
        let (client, npc_position, name) = npcs.get(entity).ok()?;
        (wire_npc_id(client.id)
            && entities.get(client.id) == Some(entity)
            && position
                .position
                .xy()
                .distance_squared(npc_position.position.xy())
                <= NPC_RANGE.powi(2))
        .then_some((client.id, name.map_or("Refining NPC", |name| name.as_str())))
    };
    for &request in requests.iter() {
        let origin = match request {
            RefineRequest::Skill(slot) => {
                skill_at(slot, skills, &data).map(|skill| Origin::Skill(slot, skill.id))
            }
            RefineRequest::Npc(entity) => npc_at(entity).map(|(id, _)| Origin::Npc(entity, id)),
        };
        if let Some(origin) = origin {
            state.set_origin(Some(origin));
            windows.refine_open = true;
            windows.inventory_open = true;
        }
    }
    if !windows.refine_open {
        return;
    }
    let refiner = match state.origin {
        Some(Origin::Skill(slot, id)) => skill_at(slot, skills, &data)
            .filter(|skill| skill.id == id)
            .map(|skill| (Refiner::Skill(slot), skill.name)),
        Some(Origin::Npc(entity, id)) => npc_at(entity)
            .filter(|(current, _)| *current == id)
            .map(|(_, name)| (Refiner::Npc(id), name)),
        None => None,
    };
    let Some((refiner, label)) = refiner else {
        windows.refine_open = false;
        if state.origin.is_some() {
            chat.send(ChatboxEvent::System(
                "The refining skill or NPC is no longer available.".into(),
            ));
        }
        state.set_origin(None);
        return;
    };
    let products = products.get_or_insert_with(|| {
        load_products(config.filesystem.shared_assets()).map_err(|error| {
            let text = format!("{error:#}");
            log::warn!("{text}");
            text
        })
    });
    egui::Window::new("Item Refining")
        .id(egui::Id::new("rosebrowser_refining"))
        .frame(panel())
        .default_width(420.0)
        .open(&mut windows.refine_open)
        .show(egui.ctx_mut(), |ui| {
            ui.label(label);
            ui.separator();
            match products.as_ref() {
                Ok(products) => draw_form(
                    ui,
                    &mut state,
                    &View {
                        conn,
                        refiner,
                        inventory,
                        mp: mana.mp,
                        items: &data.items,
                        products,
                        world_prod: world_rates.as_ref().map(|rates| rates.craft_rate),
                        can_act: dead.is_none() && store.is_none(),
                    },
                ),
                Err(_) => {
                    ui.label("Refining requires the server's Products catalogue (products.json).");
                }
            }
            if let Some(pending) = &state.pending {
                ui.label(if pending.since.elapsed() < RESULT_TIMEOUT {
                    "Waiting for the server…"
                } else {
                    // A rejection has no request ID and can still arrive late.
                    "No confirmation yet. Reconnect before retrying."
                });
            }
            if let Some(text) = &state.status {
                ui.label(text);
            }
        });
}

struct View<'a> {
    conn: &'a GameConnection,
    refiner: Refiner,
    inventory: &'a Inventory,
    mp: i32,
    items: &'a ItemDatabase,
    products: &'a ProductDatabase,
    world_prod: Option<i32>,
    can_act: bool,
}

fn draw_form(ui: &mut egui::Ui, state: &mut RefiningUi, view: &View<'_>) {
    if state
        .target
        .as_ref()
        .is_some_and(|target| target.current(view.inventory).is_none())
    {
        state.target = None;
        state.materials.fill(None);
        state.status = Some("The selected equipment changed. Choose it again.".into());
    }
    let editable = state.pending.is_none();
    ui.add_enabled_ui(editable, |ui| {
        let mut target = state.target.clone();
        let selected = target
            .as_ref()
            .map(|entry| target_label(view.items, entry.slot, &entry.item));
        egui::ComboBox::from_id_source("refining_target")
            .selected_text(
                selected
                    .as_deref()
                    .unwrap_or("Choose equipment from your inventory"),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut target, None, "No equipment selected");
                for (index, item) in view.inventory.equipment.slots.iter().enumerate() {
                    let Some(item) = item else { continue };
                    let slot = ItemSlot::Inventory(InventoryPageType::Equipment, index);
                    if target_equipment(slot, item).is_some() {
                        ui.selectable_value(
                            &mut target,
                            Some(Staged::new(slot, item)),
                            target_label(view.items, slot, item),
                        );
                    }
                }
            });
        if state.target != target {
            state.target = target;
            state.materials.fill(None);
            state.status = None;
        }
    });
    let Some(target) = state.target.as_ref() else {
        return;
    };
    let Some(equipment) = target_equipment(target.slot, &target.item) else {
        return;
    };
    if equipment.grade >= MAX_GRADE {
        ui.label(format!(
            "This equipment is already at maximum grade (+{MAX_GRADE})."
        ));
        return;
    }
    let Some((quality, required)) = recipe(view.items, view.products, equipment) else {
        ui.label("No refining recipe or grade data for this equipment.");
        return;
    };
    ui.label(format!(
        "Grade +{} → +{} on success",
        equipment.grade,
        equipment.grade + 1
    ));
    let cost = view.refiner.cost(equipment.grade, quality);
    ui.label(match cost {
        Cost::Mana(mp) => format!("Cost: {mp} MP"),
        Cost::Zuly(zuly) => format!("Cost: {zuly} Zuly"),
    });
    if !cost.can_pay(view.mp, view.inventory.money) {
        ui.label(match cost {
            Cost::Mana(_) => "Not enough MP.",
            Cost::Zuly(_) => "Not enough Zuly.",
        });
    }
    ui.add_enabled_ui(editable, |ui| {
        for (index, requirement) in required.iter().copied().enumerate() {
            if draw_material(ui, view, &mut state.materials, index, requirement) {
                state.status = Some("A selected material stack changed. Choose it again.".into());
            }
        }
    });
    draw_chance(ui, view, equipment, quality, state.materials[0].as_ref());
    ui.label("A failed roll consumes the cost and materials, and may reduce grade or durability.");
    if !view.can_act {
        ui.label("You cannot refine while defeated or running a personal store.");
    }
    let attempt = prepare_attempt(
        view.refiner,
        view.inventory,
        view.mp,
        view.items,
        view.products,
        target,
        &state.materials,
    );
    if ui
        .add_enabled(
            editable && view.can_act && attempt.is_ok(),
            button("Begin refining"),
        )
        .clicked()
    {
        if let Ok(request) = attempt {
            if view.conn.client_message_tx.send(request).is_ok() {
                state.pending = Some(PendingAttempt::new(target, Instant::now()));
                state.status = None;
            } else {
                state.status = Some("Not connected to the game server.".into());
            }
        }
    }
}

fn target_label(items: &ItemDatabase, slot: ItemSlot, item: &Item) -> String {
    let (ItemSlot::Inventory(_, index), Some(equipment)) = (slot, item.as_equipment()) else {
        unreachable!("refining target picker")
    };
    format!(
        "{} +{} (slot {})",
        item_label(items, equipment.item),
        equipment.grade,
        index + 1
    )
}

fn draw_material(
    ui: &mut egui::Ui,
    view: &View<'_>,
    materials: &mut Materials,
    index: usize,
    requirement: Requirement,
) -> bool {
    let available = |slot, item: &Item| {
        material_slot(slot)
            && requirement.matches(view.items, item)
            && !materials.iter().enumerate().any(|(i, other)| {
                i != index && other.as_ref().is_some_and(|other| other.slot == slot)
            })
    };
    let current = materials[index].as_ref().filter(|entry| {
        entry
            .current(view.inventory)
            .is_some_and(|item| available(entry.slot, item))
    });
    let stale = current.is_none() && materials[index].is_some();
    let mut choice = current.cloned();
    let name = match requirement.material {
        Material::Class(class) => format!("{class:?} (any quality)"),
        Material::Exact(reference) => item_label(view.items, reference),
    };
    ui.label(format!("{name} ×{}", requirement.quantity));
    egui::ComboBox::from_id_source(("refining_material", index))
        .selected_text(current.map_or_else(
            || "Choose a stack".to_owned(),
            |entry| inventory_label(view.items, entry.slot, &entry.item),
        ))
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut choice, None, "No material selected");
            for (index, item) in view.inventory.materials.slots.iter().enumerate() {
                let Some(item) = item else { continue };
                let slot = ItemSlot::Inventory(InventoryPageType::Materials, index);
                if available(slot, item) {
                    ui.selectable_value(
                        &mut choice,
                        Some(Staged::new(slot, item)),
                        inventory_label(view.items, slot, item),
                    );
                }
            }
        });
    materials[index] = choice;
    stale
}

fn draw_chance(
    ui: &mut egui::Ui,
    view: &View<'_>,
    equipment: &EquipmentItem,
    quality: i32,
    staged: Option<&Staged>,
) {
    let Some(staged) = staged else {
        ui.label("Select the first material to estimate the chance of success.");
        return;
    };
    let catalyst = view
        .items
        .get_base_item(staged.item.get_item_reference())
        .map_or(0, |item| item.quality);
    let rate = displayed_percent(
        equipment.grade,
        quality,
        equipment.durability,
        catalyst,
        view.world_prod.unwrap_or(100),
    );
    ui.label(format!("Estimated success: {rate}%"))
        .on_hover_text("Same estimate as RoseBrowser. The game server rolls the result.");
}
