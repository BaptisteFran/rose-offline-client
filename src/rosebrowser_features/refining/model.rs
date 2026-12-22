use std::time::Instant;

use rose_data::{
    EquipmentItem, Item, ItemClass, ItemDatabase, ItemReference, ItemType, ProductData,
    ProductDatabase,
};
use rose_data_irose::SKILL_PAGE_SIZE;
use rose_game_common::{
    components::{Inventory, InventoryPageType, ItemSlot, Money, SkillSlot, INVENTORY_PAGE_SIZE},
    messages::{
        client::ClientMessage,
        server::{CraftMakeError, ServerMessage},
        ClientEntityId,
    },
};
use rose_network_common::Packet;
use rose_network_irose::game_server_packets::{PacketServerCraftItem, ServerPackets};

pub(super) const MAX_GRADE: u8 = 9;
const MATERIAL_SLOTS: usize = 3;
pub(super) type Materials = [Option<Staged>; MATERIAL_SLOTS];

pub(super) fn wire_skill_slot(SkillSlot(page, index): SkillSlot) -> bool {
    index < SKILL_PAGE_SIZE
        && page
            .checked_mul(SKILL_PAGE_SIZE)
            .and_then(|offset| offset.checked_add(index))
            .is_some_and(|slot| u8::try_from(slot).is_ok())
}

pub(super) fn wire_npc_id(id: ClientEntityId) -> bool {
    (1..usize::from(u16::MAX)).contains(&id.0)
}

pub(super) fn material_slot(slot: ItemSlot) -> bool {
    matches!(slot, ItemSlot::Inventory(InventoryPageType::Materials, index) if index < INVENTORY_PAGE_SIZE)
}

pub(super) fn target_equipment(slot: ItemSlot, item: &Item) -> Option<&EquipmentItem> {
    let equipment = item.as_equipment()?;
    (matches!(slot, ItemSlot::Inventory(InventoryPageType::Equipment, index) if index < INVENTORY_PAGE_SIZE)
        && equipment.item.item_type.is_equipment_item()
        && equipment.item.item_type != ItemType::Vehicle
        && equipment.item.item_number != 0)
        .then_some(equipment)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Staged {
    pub slot: ItemSlot,
    pub item: Item,
}

impl Staged {
    pub fn new(slot: ItemSlot, item: &Item) -> Self {
        Self {
            slot,
            item: item.clone(),
        }
    }

    pub fn current<'a>(&self, inventory: &'a Inventory) -> Option<&'a Item> {
        inventory
            .get_item(self.slot)
            .filter(|&item| item == &self.item)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Material {
    Class(ItemClass),
    Exact(ItemReference),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Requirement {
    pub material: Material,
    pub quantity: u32,
}

impl Requirement {
    pub fn matches(self, items: &ItemDatabase, item: &Item) -> bool {
        item.get_quantity() >= self.quantity
            && match self.material {
                Material::Class(class) => items
                    .get_base_item(item.get_item_reference())
                    .is_some_and(|data| data.class == class),
                Material::Exact(reference) => reference == item.get_item_reference(),
            }
    }
}

fn requirements(product: &ProductData) -> Option<Vec<Requirement>> {
    // Like refine_ingredient_quantities, ignore the make-only dungeon slot.
    let required: Vec<_> = product
        .raw_material
        .map(|(class, quantity)| Requirement {
            material: Material::Class(class),
            quantity,
        })
        .into_iter()
        .chain(
            product
                .ingredients
                .iter()
                .map(|&(item, quantity)| Requirement {
                    material: Material::Exact(item),
                    quantity,
                }),
        )
        .collect();
    (!required.is_empty()
        && required.len() <= MATERIAL_SLOTS
        && required.iter().all(|r| r.quantity > 0))
    .then_some(required)
}

fn product_row(kind: ItemType, grade: u8) -> usize {
    usize::from(grade) + if kind == ItemType::Weapon { 1 } else { 11 }
}

pub(super) fn recipe(
    items: &ItemDatabase,
    products: &ProductDatabase,
    equipment: &EquipmentItem,
) -> Option<(i32, Vec<Requirement>)> {
    if equipment.grade >= MAX_GRADE {
        return None;
    }
    items.get_item_grade(equipment.grade + 1)?;
    let quality = i32::try_from(items.get_base_item(equipment.item)?.quality).ok()?;
    let product = products.get_product(product_row(equipment.item.item_type, equipment.grade))?;
    Some((quality, requirements(product)?))
}

#[derive(Clone, Copy)]
pub(super) enum Refiner {
    Skill(SkillSlot),
    Npc(ClientEntityId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cost {
    Mana(i32),
    Zuly(i32),
}

impl Cost {
    pub fn can_pay(self, mp: i32, money: Money) -> bool {
        match self {
            Self::Mana(cost) => mp >= cost,
            Self::Zuly(cost) => money >= Money(i64::from(cost)),
        }
    }
}

impl Refiner {
    pub fn cost(self, grade: u8, quality: i32) -> Cost {
        // Match the server's single-precision CCal costs, not the skill's USE_VALUE.
        let g = i32::from(grade);
        match self {
            Self::Skill(_) => Cost::Mana(((g + 4) as f32 * (quality + 20) as f32 * 0.9) as i32),
            Self::Npc(_) => Cost::Zuly(
                (g as f32 * (g + 1) as f32 * quality as f32 * (quality + 20) as f32 * 0.2) as i32,
            ),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum InvalidAttempt {
    Source,
    Target,
    StaleTarget,
    Recipe,
    Materials,
    StaleMaterial,
    Cost,
}

pub(super) fn prepare_attempt(
    refiner: Refiner,
    inventory: &Inventory,
    mp: i32,
    items: &ItemDatabase,
    products: &ProductDatabase,
    target: &Staged,
    materials: &Materials,
) -> Result<ClientMessage, InvalidAttempt> {
    let equipment = target_equipment(target.slot, &target.item).ok_or(InvalidAttempt::Target)?;
    target
        .current(inventory)
        .ok_or(InvalidAttempt::StaleTarget)?;
    let (quality, required) = recipe(items, products, equipment).ok_or(InvalidAttempt::Recipe)?;
    let ingredients = ingredient_slots(inventory, items, target.slot, &required, materials)?;
    if !refiner
        .cost(equipment.grade, quality)
        .can_pay(mp, inventory.money)
    {
        return Err(InvalidAttempt::Cost);
    }
    let item_slot = target.slot;
    match refiner {
        Refiner::Skill(skill_slot) if wire_skill_slot(skill_slot) => {
            Ok(ClientMessage::CraftSkillUpgradeItem {
                skill_slot,
                item_slot,
                ingredients,
            })
        }
        Refiner::Npc(npc_entity_id) if wire_npc_id(npc_entity_id) => {
            Ok(ClientMessage::CraftNpcUpgradeItem {
                npc_entity_id,
                item_slot,
                ingredients,
            })
        }
        _ => Err(InvalidAttempt::Source),
    }
}

fn ingredient_slots(
    inventory: &Inventory,
    items: &ItemDatabase,
    target: ItemSlot,
    requirements: &[Requirement],
    materials: &Materials,
) -> Result<[Option<ItemSlot>; MATERIAL_SLOTS], InvalidAttempt> {
    if materials[requirements.len()..].iter().any(Option::is_some) {
        return Err(InvalidAttempt::Materials);
    }
    let mut slots = [None; MATERIAL_SLOTS];
    for (i, requirement) in requirements.iter().enumerate() {
        let stage = materials[i].as_ref().ok_or(InvalidAttempt::Materials)?;
        let slot = stage.slot;
        if !material_slot(slot) || slot == target || slots[..i].contains(&Some(slot)) {
            return Err(InvalidAttempt::Materials);
        }
        let current = stage
            .current(inventory)
            .ok_or(InvalidAttempt::StaleMaterial)?;
        if !requirement.matches(items, current) {
            return Err(InvalidAttempt::Materials);
        }
        slots[i] = Some(slot);
    }
    Ok(slots)
}

pub(super) fn displayed_percent(
    grade: u8,
    quality: i32,
    durability: u8,
    catalyst: u32,
    world_prod: i32,
) -> u32 {
    // RoseBrowser inherits the iROSE display formula; the server's roll is separate.
    let g = f64::from(grade);
    let divisor = (g + 2.0) * (g + 3.0) * (g * 5.0 + f64::from(quality) * 3.0 + 250.0);
    let dividend = 2.0
        * (f64::from(catalyst) * (f64::from(durability) + 180.0) * (f64::from(world_prod) + 10.0));
    ((dividend / divisor - 60.0) as u32).clamp(1, 99)
}

pub(crate) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    if packet.command != ServerPackets::CraftItem as u16
        || !matches!(packet.data.first(), Some(8 | 9))
    {
        return Ok(None);
    }
    Ok(match PacketServerCraftItem::try_from(packet)? {
        PacketServerCraftItem::UpgradeSuccess {
            success,
            items,
            money,
        } => Some(ServerMessage::CraftUpgradeItem {
            success,
            update_items: items,
            money,
        }),
        PacketServerCraftItem::UpgradeFailed { error } => {
            Some(ServerMessage::CraftUpgradeItemError { error })
        }
        _ => None,
    })
}

pub(crate) fn is_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::CraftUpgradeItem { .. } | ServerMessage::CraftUpgradeItemError { .. }
    )
}

pub(super) struct PendingAttempt {
    slot: ItemSlot,
    item: ItemReference,
    pub since: Instant,
}

impl PendingAttempt {
    pub fn new(target: &Staged, since: Instant) -> Self {
        Self {
            slot: target.slot,
            item: target.item.get_item_reference(),
            since,
        }
    }

    pub fn receive(pending: &mut Option<Self>, message: &ServerMessage) -> Option<Outcome> {
        let expected = pending.as_ref()?;
        let outcome = match message {
            ServerMessage::CraftUpgradeItem {
                success,
                update_items,
                ..
            } => {
                let item = update_items
                    .iter()
                    .find_map(|(slot, item)| (*slot == expected.slot).then_some(item))?;
                match item {
                    Some(Item::Equipment(equipment)) if equipment.item == expected.item => {
                        Outcome::Rolled {
                            success: *success,
                            grade: equipment.grade,
                            durability: equipment.durability,
                        }
                    }
                    None => Outcome::Dropped { success: *success },
                    Some(_) => return None,
                }
            }
            ServerMessage::CraftUpgradeItemError { error } => Outcome::Rejected(match error {
                CraftMakeError::InvalidItem => "The server refused this equipment.",
                CraftMakeError::InvalidIngredients => {
                    "The server refused the materials or the cost could not be paid."
                }
                CraftMakeError::NpcNotFound | CraftMakeError::ShopClosed => {
                    "The refining NPC is no longer available."
                }
                CraftMakeError::NpcTooFarAway => "The refining NPC is too far away.",
                CraftMakeError::NotEnoughSkill => "The refining skill is no longer available.",
                CraftMakeError::InventoryFull => "Your inventory is full.",
                CraftMakeError::NotEnoughMoney => "Not enough Zuly to refine this item.",
            }),
            _ => return None,
        };
        *pending = None;
        Some(outcome)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Rolled {
        success: bool,
        grade: u8,
        durability: u8,
    },
    Dropped {
        success: bool,
    },
    Rejected(&'static str),
}

impl Outcome {
    pub fn text(&self) -> String {
        match self {
            Self::Rolled {
                success: true,
                grade,
                durability,
            } => {
                format!("Refinement successful: +{grade} (durability {durability}).")
            }
            Self::Rolled {
                success: false,
                grade,
                durability,
            } => {
                format!("Refinement failed; materials were consumed. Equipment is +{grade} (durability {durability}).")
            }
            Self::Dropped { success } => {
                let result = if *success {
                    "Refinement successful."
                } else {
                    "Refinement failed and consumed the materials."
                };
                format!("{result} Your equipment was dropped on the ground and only you can pick it up.")
            }
            Self::Rejected(text) => (*text).to_owned(),
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
