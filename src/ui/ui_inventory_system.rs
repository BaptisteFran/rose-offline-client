use bevy::{
    ecs::query::WorldQuery,
    prelude::{EventWriter, Local, Query, Res, ResMut, With},
};
use bevy_egui::{egui, EguiContexts};
use rose_data::{
    AmmoIndex, EquipmentIndex, Item, ItemClass, ItemType, VehiclePartIndex, VehicleType,
};
use rose_game_common::{
    components::{
        AbilityValues, Costume, EffectivePlayerStats, Equipment, Inventory, InventoryPageType,
        ItemSlot, INVENTORY_PAGE_SIZE,
    },
    messages::client::ClientMessage,
};

use crate::{
    components::{Cooldowns, PlayerCharacter},
    events::PlayerCommandEvent,
    resources::{GameConnection, GameData, UiResources},
    rmlui::{with_hit_ui, Panel, RmlUiPort},
    rosebrowser_features::character_preview::{
        preview_gesture, CharacterPreviewEvent, PreviewRequests, PreviewSource,
    },
    ui::{
        rose_style::{button, panel},
        tooltips::{PlayerTooltipQuery, PlayerTooltipQueryItem},
        ui_add_item_tooltip, DragAndDropId, DragAndDropSlot, UiStateDragAndDrop, UiStateWindows,
    },
};

use super::{
    ui_drag_and_drop_system::{
        plain_slot_gesture, slot_context_menu, ui_modal_open, whole_stack_click,
    },
    ui_npc_store_system::{SellShortcut, SellShortcutRequest},
};

const SLOT_SIZE: [f32; 2] = [40.0, 40.0];
const INVENTORY_COLUMNS: usize = 6;
const MAX_DROP_MONEY: i64 = 100_000;

const AVATAR_SLOTS: [[Option<(ItemSlot, &str)>; 5]; 3] = [
    [
        Some((ItemSlot::Equipment(EquipmentIndex::Ring), "Ring")),
        Some((ItemSlot::Equipment(EquipmentIndex::Face), "Face")),
        Some((ItemSlot::Equipment(EquipmentIndex::Head), "Head")),
        Some((ItemSlot::Equipment(EquipmentIndex::Back), "Back")),
        Some((ItemSlot::Ammo(AmmoIndex::Arrow), "Arrow")),
    ],
    [
        Some((ItemSlot::Equipment(EquipmentIndex::Necklace), "Neck")),
        Some((ItemSlot::Equipment(EquipmentIndex::Weapon), "Weapon")),
        Some((ItemSlot::Equipment(EquipmentIndex::Body), "Body")),
        Some((ItemSlot::Equipment(EquipmentIndex::SubWeapon), "Offhand")),
        Some((ItemSlot::Ammo(AmmoIndex::Bullet), "Bullet")),
    ],
    [
        Some((ItemSlot::Equipment(EquipmentIndex::Earring), "Ear")),
        Some((ItemSlot::Equipment(EquipmentIndex::Hands), "Hands")),
        Some((ItemSlot::Equipment(EquipmentIndex::Feet), "Feet")),
        None,
        Some((ItemSlot::Ammo(AmmoIndex::Throw), "Shell")),
    ],
];
const PAT_SLOTS: [(ItemSlot, &str); 4] = [
    (ItemSlot::Vehicle(VehiclePartIndex::Body), "Body"),
    (ItemSlot::Vehicle(VehiclePartIndex::Engine), "Engine"),
    (ItemSlot::Vehicle(VehiclePartIndex::Leg), "Legs"),
    (ItemSlot::Vehicle(VehiclePartIndex::Arms), "Arms"),
];

// Avatar and Costume share these bag pages in web slot order.
const RML_BAG_PAGES: [(InventoryPageType, &str, &str); 3] = [
    (
        InventoryPageType::Equipment,
        "equipment",
        "inventory-sort-0",
    ),
    (
        InventoryPageType::Consumables,
        "consume",
        "inventory-sort-1",
    ),
    (InventoryPageType::Materials, "material", "inventory-sort-2"),
];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum InventoryTab {
    Avatar,
    Costume,
    Pat,
}

impl InventoryTab {
    fn slot_id(self, slot: ItemSlot) -> DragAndDropId {
        match slot {
            ItemSlot::Equipment(index)
                if self == Self::Costume && Costume::is_valid_costume_slot(index) =>
            {
                DragAndDropId::Costume(index)
            }
            _ => DragAndDropId::Inventory(slot),
        }
    }
}

fn rml_slot_id(tab: InventoryTab, slot: ItemSlot) -> Option<String> {
    use InventoryTab::{Avatar, Costume as CostumeTab, Pat};

    let (prefix, number) = match slot {
        ItemSlot::Inventory(page, index) if index < INVENTORY_PAGE_SIZE => {
            let (prefix, page_index) = match (tab, page) {
                (Pat, InventoryPageType::Vehicles) => ("inventory-slot", RML_BAG_PAGES.len()),
                (Avatar | CostumeTab, page) => {
                    let page_index = RML_BAG_PAGES.iter().position(|(ty, _, _)| *ty == page)?;
                    let prefix = if tab == Avatar {
                        "inventory-slot"
                    } else {
                        "costume-inventory-slot"
                    };
                    (prefix, page_index)
                }
                _ => return None,
            };
            (prefix, page_index * INVENTORY_PAGE_SIZE + index + 1)
        }
        ItemSlot::Equipment(index) if tab != Pat => {
            let number = match index {
                EquipmentIndex::Face => 1,
                EquipmentIndex::Head => 2,
                EquipmentIndex::Body => 3,
                EquipmentIndex::Back => 4,
                EquipmentIndex::Hands => 5,
                EquipmentIndex::Feet => 6,
                EquipmentIndex::Weapon => 7,
                EquipmentIndex::SubWeapon => 8,
                EquipmentIndex::Necklace => 9,
                EquipmentIndex::Ring => 10,
                EquipmentIndex::Earring => 11,
            };
            let prefix = match tab.slot_id(slot) {
                DragAndDropId::Costume(_) => "costume-slot",
                _ if tab == CostumeTab => "costume-equip-slot",
                _ => "equip-slot",
            };
            (prefix, number)
        }
        ItemSlot::Ammo(index) if tab != Pat => (
            if tab == Avatar {
                "ammo-slot"
            } else {
                "costume-ammo-slot"
            },
            match index {
                AmmoIndex::Arrow => 0,
                AmmoIndex::Bullet => 1,
                AmmoIndex::Throw => 2,
            },
        ),
        ItemSlot::Vehicle(index) if tab == Pat => (
            "vehicle-slot",
            match index {
                VehiclePartIndex::Body => 0,
                VehiclePartIndex::Engine => 1,
                VehiclePartIndex::Leg => 2,
                VehiclePartIndex::Arms => 3,
            },
        ),
        _ => return None,
    };
    Some(format!("{prefix}-{number}"))
}

pub struct UiStateInventory {
    tab: InventoryTab,
    page: InventoryPageType,
    costume_page: InventoryPageType,
    rml_drag_offset: Option<egui::Vec2>,
}

impl Default for UiStateInventory {
    fn default() -> Self {
        Self {
            tab: InventoryTab::Avatar,
            page: InventoryPageType::Equipment,
            costume_page: InventoryPageType::Equipment,
            rml_drag_offset: None,
        }
    }
}

pub trait GetItem {
    fn get_item(&self, item_slot: ItemSlot) -> Option<Item>;
}

impl GetItem for (&Equipment, &Inventory) {
    fn get_item(&self, item_slot: ItemSlot) -> Option<Item> {
        match item_slot {
            ItemSlot::Inventory(_, _) => self.1.get_item(item_slot).cloned(),
            ItemSlot::Equipment(index) => self
                .0
                .get_equipment_item(index)
                .cloned()
                .map(Item::Equipment),
            ItemSlot::Ammo(index) => self.0.get_ammo_item(index).cloned().map(Item::Stackable),
            ItemSlot::Vehicle(index) => {
                self.0.get_vehicle_item(index).cloned().map(Item::Equipment)
            }
        }
    }
}

// Use the same equip/use routing for the inventory and for item shortcuts.
pub(super) fn item_activation(
    slot: ItemSlot,
    item: &Item,
    game_data: &GameData,
) -> Option<(&'static str, PlayerCommandEvent)> {
    use InventoryPageType as Page;
    use PlayerCommandEvent as Command;

    let class = || {
        game_data
            .items
            .get_base_item(item.get_item_reference())
            .map(|data| data.class)
    };
    Some(match slot {
        ItemSlot::Equipment(index) => ("Unequip", Command::UnequipEquipment(index)),
        ItemSlot::Ammo(index) => ("Unequip", Command::UnequipAmmo(index)),
        ItemSlot::Vehicle(index) => ("Unequip", Command::UnequipVehicle(index)),
        ItemSlot::Inventory(Page::Equipment, _) => match item.get_item_type() {
            ItemType::Face
            | ItemType::Head
            | ItemType::Body
            | ItemType::Hands
            | ItemType::Feet
            | ItemType::Back
            | ItemType::Weapon
            | ItemType::SubWeapon => ("Equip", Command::EquipEquipment(slot)),
            ItemType::Jewellery
                if matches!(
                    class()?,
                    ItemClass::Ring | ItemClass::Necklace | ItemClass::Earring
                ) =>
            {
                ("Equip", Command::EquipEquipment(slot))
            }
            _ => return None,
        },
        ItemSlot::Inventory(Page::Materials, _)
            if matches!(
                class()?,
                ItemClass::Arrow | ItemClass::Bullet | ItemClass::Shell
            ) =>
        {
            ("Equip", Command::EquipAmmo(slot))
        }
        ItemSlot::Inventory(Page::Vehicles, _)
            if matches!(
                class()?,
                ItemClass::CartBody
                    | ItemClass::CartEngine
                    | ItemClass::CartWheels
                    | ItemClass::CartAccessory
                    | ItemClass::CastleGearBody
                    | ItemClass::CastleGearEngine
                    | ItemClass::CastleGearLeg
                    | ItemClass::CastleGearWeapon
            ) =>
        {
            ("Equip", Command::EquipVehicle(slot))
        }
        ItemSlot::Inventory(Page::Consumables, _)
            if item.get_item_type() == ItemType::Consumable =>
        {
            match class()? {
                ItemClass::RepairTool
                | ItemClass::QuestScroll
                | ItemClass::WorldShout
                | ItemClass::TimeCoupon
                | ItemClass::BlankScroll
                | ItemClass::Mount
                | ItemClass::PetEgg
                | ItemClass::PetEmotionBook
                | ItemClass::PetFood
                | ItemClass::PetRename
                | ItemClass::PetSkillBook => return None,
                _ => ("Use", Command::UseItem(slot)),
            }
        }
        _ => return None,
    })
}

fn can_reorder_page(page: InventoryPageType) -> bool {
    matches!(
        page,
        InventoryPageType::Equipment
            | InventoryPageType::Consumables
            | InventoryPageType::Materials
    )
}

fn move_inventory_slot(source: ItemSlot, target: ItemSlot) -> Option<ClientMessage> {
    match (source, target) {
        (ItemSlot::Inventory(page_type, src_slot), ItemSlot::Inventory(target_page, dst_slot))
            if page_type == target_page
                && can_reorder_page(page_type)
                && src_slot != dst_slot
                && src_slot < INVENTORY_PAGE_SIZE
                && dst_slot < INVENTORY_PAGE_SIZE =>
        {
            Some(ClientMessage::InventoryMoveSlot {
                page_type,
                src_slot,
                dst_slot,
            })
        }
        _ => None,
    }
}

fn is_bag_slot(slot: ItemSlot) -> bool {
    matches!(slot, ItemSlot::Inventory(page, index) if page != InventoryPageType::ItemMall && index < INVENTORY_PAGE_SIZE)
}

fn equip_costume(
    slot: ItemSlot,
    item: &Item,
    target: Option<EquipmentIndex>,
) -> Option<ClientMessage> {
    if !matches!(slot, ItemSlot::Inventory(InventoryPageType::Equipment, index) if index < INVENTORY_PAGE_SIZE)
    {
        return None;
    }
    let costume_index = EquipmentIndex::try_from(item.as_equipment()?.item.item_type).ok()?;
    if !Costume::is_valid_costume_slot(costume_index)
        || target.is_some_and(|target| target != costume_index)
    {
        return None;
    }
    Some(ClientMessage::ChangeCostume {
        costume_index,
        item_slot: Some(slot),
    })
}

fn remove_costume(
    costume_index: EquipmentIndex,
    costume: Option<&Costume>,
) -> Option<ClientMessage> {
    if !Costume::is_valid_costume_slot(costume_index) {
        return None;
    }
    costume?.get_costume_item(costume_index)?;
    Some(ClientMessage::ChangeCostume {
        costume_index,
        item_slot: None,
    })
}

fn costume_drop(
    source: DragAndDropId,
    target: DragAndDropId,
    inventory: &Inventory,
    costume: Option<&Costume>,
) -> Option<ClientMessage> {
    match (source, target) {
        (DragAndDropId::Inventory(slot), DragAndDropId::Costume(index)) => {
            equip_costume(slot, inventory.get_item(slot)?, Some(index))
        }
        (DragAndDropId::Costume(index), DragAndDropId::Inventory(slot)) if is_bag_slot(slot) => {
            // The server returns the piece to the first free equipment slot in the bag.
            remove_costume(index, costume)
        }
        _ => None,
    }
}

enum SlotAction {
    Command(PlayerCommandEvent),
    Message(ClientMessage),
}

impl SlotAction {
    fn send(self, connection: &GameConnection, events: &mut EventWriter<PlayerCommandEvent>) {
        match self {
            Self::Command(command) => {
                events.send(command);
            }
            Self::Message(message) => {
                connection.client_message_tx.send(message).ok();
            }
        }
    }
}

#[derive(WorldQuery)]
pub struct PlayerQuery<'w> {
    equipment: &'w Equipment,
    costume: Option<&'w Costume>,
    inventory: &'w Inventory,
    cooldowns: &'w Cooldowns,
    ability_values: Option<&'w AbilityValues>,
    effective_stats: Option<&'w EffectivePlayerStats>,
}

fn max_weight(player: &PlayerQueryItem) -> Option<i32> {
    player
        .effective_stats
        .map(|stats| stats.max_weight)
        .or_else(|| player.ability_values.map(AbilityValues::max_weight))
}

fn carried_weight(player: &PlayerQueryItem, game_data: &GameData) -> f32 {
    player
        .inventory
        .iter()
        .flatten()
        .map(|item| (item.get_item_reference(), item.get_quantity()))
        .chain(
            player
                .equipment
                .iter_equipped_items()
                .chain(player.equipment.iter_equipped_vehicles())
                .map(|item| (item.item, 1)),
        )
        .chain(
            player
                .equipment
                .iter_equipped_ammo()
                .map(|item| (item.item, item.quantity)),
        )
        .filter_map(|(reference, quantity)| {
            game_data
                .items
                .get_base_item(reference)
                .map(|data| data.weight * quantity as f32)
        })
        .sum()
}

fn slot_drop(
    target: DragAndDropId,
    source: DragAndDropId,
    player: &PlayerQueryItem,
    game_data: &GameData,
    bank_open: bool,
) -> Option<SlotAction> {
    use InventoryPageType as Page;
    use PlayerCommandEvent as Command;

    let target = match (source, target) {
        (DragAndDropId::Costume(_), _) | (_, DragAndDropId::Costume(_)) => {
            return costume_drop(source, target, player.inventory, player.costume)
                .map(SlotAction::Message);
        }
        (_, DragAndDropId::Inventory(target)) => target,
        _ => return None,
    };
    let source = match source {
        DragAndDropId::Bank(index) if bank_open && is_bag_slot(target) => {
            return Some(SlotAction::Command(Command::BankWithdrawItem(index)));
        }
        DragAndDropId::Inventory(source) => source,
        _ => return None,
    };

    if is_bag_slot(source) && is_bag_slot(target) {
        if player.inventory.get_item(source).is_none() {
            return None;
        }
        return move_inventory_slot(source, target).map(SlotAction::Message);
    }

    let item = (player.equipment, player.inventory).get_item(source)?;
    let (_, command) = item_activation(source, &item, game_data)?;
    match (&command, target) {
        (Command::EquipEquipment(_), ItemSlot::Equipment(_))
        | (Command::EquipAmmo(_), ItemSlot::Ammo(_))
        | (Command::EquipVehicle(_), ItemSlot::Vehicle(_))
        | (Command::UnequipEquipment(_), ItemSlot::Inventory(Page::Equipment, _))
        | (Command::UnequipAmmo(_), ItemSlot::Inventory(Page::Materials, _))
        | (Command::UnequipVehicle(_), ItemSlot::Inventory(Page::Vehicles, _)) => {
            Some(SlotAction::Command(command))
        }
        _ => None,
    }
}

const NPC_SELL_AMOUNT_ID: &str = "npc_sell_amount";

enum TransferKind {
    Drop(ItemSlot, Item),
    Deposit(ItemSlot, Item),
    DropMoney,
    NpcSale {
        shortcut: SellShortcut,
        name: String,
        input: String,
        focus_on_show: bool,
    },
}

fn take_npc_quantity_keys(ctx: &egui::Context) -> (bool, bool, bool) {
    ctx.input_mut(|input| {
        let mut keys = (false, false, false);
        if input.raw.focused {
            input.events.retain(|event| {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    modifiers,
                } = event
                else {
                    return true;
                };
                if !plain_slot_gesture(*modifiers) {
                    return true;
                }
                let action = match key {
                    egui::Key::M => &mut keys.0,
                    egui::Key::Enter => &mut keys.1,
                    egui::Key::Escape => &mut keys.2,
                    _ => return true,
                };
                *action |= !repeat;
                false
            });
        }
        keys
    })
}

pub(super) struct InventoryTransfer {
    kind: TransferKind,
    amount: usize,
}

impl InventoryTransfer {
    fn new(kind: TransferKind) -> Self {
        Self { kind, amount: 1 }
    }

    pub(super) fn drop_item(slot: ItemSlot, item: &Item, game_data: &GameData) -> Option<Self> {
        can_drop_item(slot, item, game_data)
            .then(|| Self::new(TransferKind::Drop(slot, item.clone())))
    }

    pub(super) fn npc_sale(shortcut: SellShortcut, name: String) -> Self {
        Self::new(TransferKind::NpcSale {
            shortcut,
            name,
            input: String::new(),
            focus_on_show: true,
        })
    }

    pub(super) fn is_npc_sale(&self) -> bool {
        matches!(self.kind, TransferKind::NpcSale { .. })
    }

    fn max_amount(&self, inventory: &Inventory, bank_open: bool) -> Option<usize> {
        let max = match &self.kind {
            TransferKind::Deposit(..) if !bank_open => return None,
            TransferKind::Deposit(slot, item) | TransferKind::Drop(slot, item) => {
                // A server update may have replaced this slot while the dialog was open.
                let live_item = inventory.get_item(*slot).filter(|live| *live == item)?;
                live_item.get_quantity() as usize
            }
            TransferKind::DropMoney => inventory.money.0.clamp(0, MAX_DROP_MONEY) as usize,
            TransferKind::NpcSale { shortcut, .. } => return shortcut.max_amount(inventory),
        };
        (max > 0).then_some(max)
    }

    fn show(
        &mut self,
        ctx: &egui::Context,
        inventory: &Inventory,
        bank_open: bool,
        connection: &GameConnection,
        events: &mut EventWriter<PlayerCommandEvent>,
        npc_sell_request: &mut Option<SellShortcutRequest>,
    ) -> bool {
        let npc_sale = self.is_npc_sale();
        let npc_input_id = egui::Id::new(NPC_SELL_AMOUNT_ID);
        let Some(max_amount) = self.max_amount(inventory, bank_open) else {
            if npc_sale {
                ctx.memory_mut(|memory| memory.surrender_focus(npc_input_id));
            }
            return false;
        };
        self.amount = self.amount.clamp(1, max_amount);
        let (max_key, confirm_key, cancel_key) = if npc_sale {
            take_npc_quantity_keys(ctx)
        } else {
            (false, false, false)
        };
        let title = match &self.kind {
            TransferKind::Drop(..) => "Drop item?",
            TransferKind::Deposit(..) => "Store items",
            TransferKind::DropMoney => "Drop zulies?",
            TransferKind::NpcSale { shortcut, .. } => shortcut.title(),
        };
        let screen = ctx.screen_rect();
        let backdrop = egui::Area::new(egui::Id::new("inventory_transfer_backdrop"))
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(screen.size(), egui::Sense::click_and_drag());
                ui.painter()
                    .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(144));
            });
        ctx.move_to_top(backdrop.response.layer_id);
        let mut choose_max = max_key;
        let (confirm, cancel) = egui::Area::new(egui::Id::new("inventory_transfer"))
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                panel()
                    .show(ui, |ui| {
                        ui.heading(title);
                        if let TransferKind::NpcSale {
                            name,
                            input,
                            focus_on_show,
                            ..
                        } = &mut self.kind
                        {
                            ui.label(name.as_str());
                            ui.horizontal(|ui| {
                                ui.label(format!("Amount (1–{max_amount}):"));
                                let field = ui.add(
                                    egui::TextEdit::singleline(input)
                                        .id(npc_input_id)
                                        .hint_text("1")
                                        .char_limit(10)
                                        .desired_width(64.0),
                                );
                                if *focus_on_show {
                                    field.request_focus();
                                    *focus_on_show = false;
                                }
                                input.retain(|ch| ch.is_ascii_digit());
                                self.amount = input
                                    .parse::<u64>()
                                    .unwrap_or(1)
                                    .clamp(1, max_amount as u64)
                                    as usize;
                                choose_max |= ui.add(button("Max (M)")).clicked();
                            });
                        } else if max_amount > 1 {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::DragValue::new(&mut self.amount)
                                        .clamp_range(1..=max_amount)
                                        .prefix("Amount: "),
                                );
                                if ui.add(button("Max")).clicked() {
                                    self.amount = max_amount;
                                }
                            });
                        }
                        ui.horizontal(|ui| {
                            let confirm = ui.add(button("Confirm")).clicked();
                            let cancel = ui.add(button("Cancel")).clicked();
                            (confirm, cancel)
                        })
                        .inner
                    })
                    .inner
            })
            .inner;

        let confirm = confirm || confirm_key || choose_max;
        let cancel = cancel
            || if npc_sale {
                cancel_key
            } else {
                ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            };
        if npc_sale && (confirm || cancel) {
            ctx.memory_mut(|memory| memory.surrender_focus(npc_input_id));
        }
        if confirm && !cancel {
            let quantity = if choose_max {
                max_amount
            } else {
                self.amount.clamp(1, max_amount)
            };
            let message = match &self.kind {
                TransferKind::Drop(item_slot, _) => ClientMessage::DropItem {
                    item_slot: *item_slot,
                    quantity,
                },
                TransferKind::DropMoney => {
                    events.send(PlayerCommandEvent::DropMoney(quantity));
                    return false;
                }
                TransferKind::Deposit(item_slot, item) => {
                    let mut item = item.clone();
                    if let Item::Stackable(stack) = &mut item {
                        stack.quantity = quantity as u32;
                    }
                    bank_deposit_message(*item_slot, item)
                }
                TransferKind::NpcSale { shortcut, .. } => {
                    *npc_sell_request =
                        Some(SellShortcutRequest::Confirm(shortcut.clone(), quantity));
                    return false;
                }
            };
            connection.client_message_tx.send(message).ok();
        }
        !confirm && !cancel
    }
}

fn can_drop_item(slot: ItemSlot, item: &Item, game_data: &GameData) -> bool {
    is_bag_slot(slot)
        && game_data
            .items
            .get_use_restriction(item.get_item_reference())
            .can_drop_or_exchange()
}

pub(super) fn can_store_item(slot: ItemSlot, item: &Item, game_data: &GameData) -> bool {
    is_bag_slot(slot)
        && game_data
            .items
            .get_use_restriction(item.get_item_reference())
            .can_keep_in_bank()
}

pub(super) fn ctrl_clicked_slot(ui: &egui::Ui, response: &egui::Response) -> bool {
    response.clicked_by(egui::PointerButton::Primary)
        && ui.input(|input| {
            let modifiers = input.modifiers;
            modifiers.ctrl
                && !modifiers.alt
                && !modifiers.mac_cmd
                && input.pointer.primary_clicked()
        })
}

pub(super) fn request_deposit(
    slot: ItemSlot,
    item: &Item,
    state: &mut UiStateDragAndDrop,
    events: &mut EventWriter<PlayerCommandEvent>,
) {
    if item.get_quantity() > 1 {
        state.inventory_transfer = Some(InventoryTransfer::new(TransferKind::Deposit(
            slot,
            item.clone(),
        )));
    } else {
        events.send(PlayerCommandEvent::BankDepositItem(slot));
    }
}

fn bank_deposit_message(item_slot: ItemSlot, item: Item) -> ClientMessage {
    ClientMessage::BankDepositItem {
        item_slot,
        item,
        is_premium: false,
    }
}

enum InventorySlotLayout<'a> {
    Native(&'a str),
    Rml { size: egui::Vec2, hovered: bool },
}

fn inventory_slot_item(
    player: &PlayerQueryItem,
    tab: InventoryTab,
    slot: ItemSlot,
) -> Option<Item> {
    match tab.slot_id(slot) {
        DragAndDropId::Costume(index) => player
            .costume
            .and_then(|costume| costume.get_costume_item(index))
            .cloned()
            .map(Item::Equipment),
        _ => (player.equipment, player.inventory).get_item(slot),
    }
}

fn ui_add_inventory_slot(
    ui: &mut egui::Ui,
    slot: ItemSlot,
    layout: InventorySlotLayout<'_>,
    tab: InventoryTab,
    player: &PlayerQueryItem,
    player_tooltip: Option<&PlayerTooltipQueryItem>,
    game_data: &GameData,
    ui_resources: &UiResources,
    bank_open: bool,
    connection: Option<&GameConnection>,
    state: &mut UiStateDragAndDrop,
    events: &mut EventWriter<PlayerCommandEvent>,
    preview: &mut PreviewRequests,
) {
    let id = tab.slot_id(slot);
    let item = inventory_slot_item(player, tab, slot);
    let connection = connection.filter(|_| ui.is_enabled() && state.inventory_transfer.is_none());
    let modifiers = ui.input(|input| input.modifiers);
    let drag_enabled = connection.is_some() && plain_slot_gesture(modifiers);
    let size = match &layout {
        InventorySlotLayout::Native(_) => SLOT_SIZE.into(),
        InventorySlotLayout::Rml { size, .. } => *size,
    };
    let mut dropped_item = None;
    let widget = DragAndDropSlot::with_item(
        id,
        item.as_ref(),
        Some(player.cooldowns),
        game_data,
        ui_resources,
        |_| true,
        &mut state.dragged_item,
        &mut dropped_item,
        size,
    );
    let (widget, empty_label) = match layout {
        InventorySlotLayout::Native(label) => (widget.native(drag_enabled), label),
        InventorySlotLayout::Rml { hovered, .. } => {
            (widget.rml_hit_only(drag_enabled, hovered), "")
        }
    };
    let response = widget.show_filtered(ui, |source| {
        slot_drop(id, *source, player, game_data, bank_open).is_some()
    });

    if let Some(item) = item.as_ref().filter(|_| preview_gesture(&response)) {
        preview.send(CharacterPreviewEvent::TryOn(
            item.clone(),
            PreviewSource::Inventory,
        ));
        return;
    }
    if let (Some(connection), Some(action)) = (
        connection,
        dropped_item.and_then(|source| slot_drop(id, source, player, game_data, bank_open)),
    ) {
        action.send(connection, events);
    }

    let Some(item) = item.as_ref() else {
        if !empty_label.is_empty() {
            ui.painter().text(
                response.rect.center(),
                egui::Align2::CENTER_CENTER,
                empty_label,
                egui::FontId::proportional(9.0),
                ui.visuals().weak_text_color(),
            );
        }
        return;
    };
    if let Some(connection) = connection {
        if is_bag_slot(slot)
            && item.get_quantity() > 0
            && state.dragged_item.is_none()
            && (state.trade_open || bank_open || state.npc_store_open)
            && whole_stack_click(&response)
        {
            // Never fall through to a sale while trade or storage is open.
            if state.trade_open {
                state.trade_stack_request = Some(slot);
            } else if bank_open {
                if can_store_item(slot, item, game_data) {
                    connection
                        .client_message_tx
                        .send(bank_deposit_message(slot, item.clone()))
                        .ok();
                }
            } else {
                state.npc_sell_request = Some(SellShortcutRequest::full_stack(slot, item));
            }
            return;
        }
        if state.npc_store_open && state.dragged_item.is_none() && is_bag_slot(slot) {
            if let Some(shortcut) = SellShortcut::from_click(&response, slot, item) {
                state.npc_sell_request = Some(SellShortcutRequest::Click(shortcut));
                return;
            }
        }
        let can_try_on = preview.can_preview(item, &game_data.items);
        let activation = match id {
            DragAndDropId::Costume(index) => remove_costume(index, player.costume)
                .map(|message| ("Unequip", SlotAction::Message(message))),
            DragAndDropId::Inventory(ItemSlot::Inventory(InventoryPageType::Equipment, _))
                if tab == InventoryTab::Costume =>
            {
                equip_costume(slot, item, None)
                    .map(|message| ("Equip as costume", SlotAction::Message(message)))
            }
            _ => item_activation(slot, item, game_data)
                .map(|(label, command)| (label, SlotAction::Command(command))),
        };
        let can_store = bank_open && can_store_item(slot, item, game_data);
        let can_drop = can_drop_item(slot, item, game_data);
        if can_store && ctrl_clicked_slot(ui, &response) {
            request_deposit(slot, item, state, events);
        } else if plain_slot_gesture(modifiers) && response.double_clicked() {
            if let Some((_, action)) = activation {
                action.send(connection, events);
            }
        } else if (activation.is_some() || can_store || can_drop || can_try_on)
            && slot_context_menu(&response)
        {
            response.clone().context_menu(|ui| {
                state.slot_menu_drawn = true;
                if let Some((label, action)) = activation {
                    if ui.add(button(label)).clicked() {
                        action.send(connection, events);
                        ui.close_menu();
                    }
                }
                if can_try_on && ui.add(button("Try on")).clicked() {
                    preview.send(CharacterPreviewEvent::TryOn(
                        item.clone(),
                        PreviewSource::Inventory,
                    ));
                    ui.close_menu();
                }
                if can_store && ui.add(button("Store")).clicked() {
                    request_deposit(slot, item, state, events);
                    ui.close_menu();
                }
                if can_drop && ui.add(button("Drop")).clicked() {
                    state.inventory_transfer = InventoryTransfer::drop_item(slot, item, game_data);
                    ui.close_menu();
                }
            });
        }
    }
    response.on_hover_ui(|ui| ui_add_item_tooltip(ui, game_data, player_tooltip, item));
}

pub(crate) fn format_zulies(amount: i64) -> String {
    let raw = amount.to_string();
    let digits = raw.trim_start_matches('-');
    let mut formatted = String::new();
    if amount < 0 {
        formatted.push('-');
    }
    for (index, digit) in digits.bytes().enumerate() {
        if index != 0 && (digits.len() - index) % 3 == 0 {
            formatted.push(',');
        }
        formatted.push(char::from(digit));
    }
    formatted
}

fn rml_stat(value: Option<impl ToString>) -> String {
    value.map_or_else(|| "—".to_owned(), |value| value.to_string())
}

fn set_rml_inventory_stats(panel: &mut Panel, player: &PlayerQueryItem, game_data: &GameData) {
    let weight = format!(
        "{:.1} / {}",
        carried_weight(player, game_data),
        rml_stat(max_weight(player)),
    );
    let zulies = format_zulies(player.inventory.money.0);
    panel.set_text("inventory-weight", weight.clone());
    panel.set_text("inventory-costume-weight", weight);
    panel.set_text("inventory-zulies", zulies.clone());
    panel.set_text("inventory-costume-zulies", zulies);

    let live_part = |index| {
        player
            .equipment
            .get_vehicle_item(index)
            .filter(|item| !item.is_broken())
            .and_then(|item| game_data.items.get_vehicle_item(item.item.item_number))
    };
    let vehicle_type = live_part(VehiclePartIndex::Body).map(|part| part.vehicle_type);
    let combat_stats = player.ability_values.filter(|_| {
        matches!(
            vehicle_type,
            Some(VehicleType::Cart | VehicleType::CastleGear)
        )
    });
    let move_speed = vehicle_type.and_then(|_| {
        player
            .effective_stats
            .map(|stats| stats.vehicle_move_speed)
            .or_else(|| {
                player
                    .ability_values
                    .map(AbilityValues::get_vehicle_move_speed)
            })
            .map(|speed| speed as i32)
    });
    let fuel_capacity = live_part(VehiclePartIndex::Engine)
        .filter(|part| part.vehicle_type != VehicleType::Ride)
        .map(|part| part.max_fuel);
    panel.set_text(
        "inventory-pat-type",
        rml_stat(vehicle_type.map(|ty| match ty {
            VehicleType::Cart => "Cart",
            VehicleType::CastleGear => "Castle Gear",
            VehicleType::Ride => "Ride",
        })),
    );
    panel.set_text(
        "inventory-pat-attack",
        rml_stat(combat_stats.map(|v| v.vehicle_attack_power)),
    );
    panel.set_text(
        "inventory-pat-defense",
        rml_stat(combat_stats.map(|v| v.vehicle_defence)),
    );
    panel.set_text("inventory-pat-move-speed", rml_stat(move_speed));
    panel.set_text("inventory-pat-fuel", rml_stat(fuel_capacity));
    // The client has no separate vehicle resistance stat.
    panel.set_text("inventory-pat-magic-defense", "—");
    panel.set_text(
        "inventory-pat-attack-speed",
        rml_stat(combat_stats.map(|v| v.vehicle_attack_speed)),
    );
}

fn set_rml_inventory_slots(
    panel: &mut Panel,
    player: &PlayerQueryItem,
    game_data: &GameData,
    ui_resources: &UiResources,
) {
    // Publish even clipped and inactive slots: RmlUi scrolls and switches tabs
    // between UI ticks. Its next frame must already have the new page's icons.
    let mut publish = |tab, slot| {
        if let Some(id) = rml_slot_id(tab, slot) {
            let item = inventory_slot_item(player, tab, slot);
            panel.set_slot(
                id,
                DragAndDropSlot::item_visual(
                    item.as_ref(),
                    Some(player.cooldowns),
                    game_data,
                    ui_resources,
                ),
            );
        }
    };
    for tab in [InventoryTab::Avatar, InventoryTab::Costume] {
        for (slot, _) in AVATAR_SLOTS.into_iter().flatten().flatten() {
            publish(tab, slot);
        }
        for (page, _, _) in RML_BAG_PAGES {
            for index in 0..INVENTORY_PAGE_SIZE {
                publish(tab, ItemSlot::Inventory(page, index));
            }
        }
    }
    for (slot, _) in PAT_SLOTS {
        publish(InventoryTab::Pat, slot);
    }
    for index in 0..INVENTORY_PAGE_SIZE {
        publish(
            InventoryTab::Pat,
            ItemSlot::Inventory(InventoryPageType::Vehicles, index),
        );
    }
}

fn set_rml_inventory_visible(panel: &mut Panel, visible: bool) {
    panel.visible = visible;
    panel.set_class("inventory-window", "inv-hidden", !visible);
}

fn rml_hit_rect(rect: egui::Rect, viewport: egui::Rect) -> Option<egui::Rect> {
    let clipped = rect.intersect(viewport);
    clipped.is_positive().then_some(clipped)
}

fn drag_rml_inventory_titlebar(
    ui: &egui::Ui,
    panel: &mut Panel,
    window: egui::Rect,
    offset: &mut Option<egui::Vec2>,
) {
    if let Some(mut titlebar) = panel.rect("inventory-titlebar") {
        if let Some(close) = panel.rect("inventory-close") {
            titlebar.max.x = titlebar.max.x.min(close.left());
        }
        let response = ui.interact_with_hovered(
            titlebar,
            panel.hovered() == Some("inventory-titlebar") && ui.rect_contains_pointer(titlebar),
            ui.id().with("titlebar"),
            egui::Sense::drag(),
        );
        if response.drag_started_by(egui::PointerButton::Primary) {
            *offset = response.interact_pointer_pos().map(|pos| pos - window.min);
        }
        if response.dragged_by(egui::PointerButton::Primary) {
            if let (Some(offset), Some(pointer)) = (*offset, response.interact_pointer_pos()) {
                let requested = pointer - offset;
                if requested != window.min {
                    let screen = ui.ctx().screen_rect();
                    let left = requested.x.clamp(
                        screen.left(),
                        (screen.right() - window.width() - 6.0).max(screen.left()),
                    );
                    let top = requested.y.clamp(
                        screen.top(),
                        (screen.bottom() - window.height() - 6.0).max(screen.top()),
                    );
                    panel.set_property(
                        "inventory-placement",
                        "left",
                        format!("{}dp", left - screen.left()),
                    );
                    panel.set_property(
                        "inventory-placement",
                        "top",
                        format!("{}dp", top - screen.top()),
                    );
                    panel.set_property("inventory-placement", "margin-top", "0");
                }
            }
            return;
        }
    }
    *offset = None;
}

fn ui_rml_inventory(
    ctx: &egui::Context,
    panel: &mut Panel,
    open: &mut bool,
    modal_open: bool,
    button_input_blocked: bool,
    state: &mut UiStateInventory,
    player: &PlayerQueryItem,
    player_tooltip: Option<&PlayerTooltipQueryItem>,
    game_data: &GameData,
    ui_resources: &UiResources,
    bank_open: bool,
    connection: Option<&GameConnection>,
    dnd: &mut UiStateDragAndDrop,
    events: &mut EventWriter<PlayerCommandEvent>,
    preview: &mut PreviewRequests,
) {
    for id in panel.take_clicks() {
        if !*open || button_input_blocked || dnd.inventory_transfer.is_some() {
            break;
        }
        match (id.as_str(), connection) {
            ("inventory-close", _) => *open = false,
            ("inventory-preview", _) => preview.send(CharacterPreviewEvent::Open),
            ("inventory-drop-zulies", Some(_)) if player.inventory.money.0 > 0 => {
                dnd.inventory_transfer = Some(InventoryTransfer::new(TransferKind::DropMoney));
            }
            (id, Some(connection)) => {
                if let Some((page, _, _)) = RML_BAG_PAGES
                    .into_iter()
                    .find(|(page, _, button)| *button == id && can_reorder_page(*page))
                {
                    connection
                        .client_message_tx
                        .send(ClientMessage::SortInventory { page_type: page })
                        .ok();
                }
            }
            _ => {}
        }
    }
    set_rml_inventory_visible(panel, *open);
    if !*open {
        state.rml_drag_offset = None;
        return;
    }

    let enabled = !modal_open && dnd.inventory_transfer.is_none();
    for (page, _, id) in RML_BAG_PAGES {
        panel.set_class(
            id,
            "inv-disabled",
            !enabled || connection.is_none() || !can_reorder_page(page),
        );
    }
    set_rml_inventory_stats(panel, player, game_data);
    set_rml_inventory_slots(panel, player, game_data, ui_resources);

    let Some(window) = panel.rect("inventory-window") else {
        state.rml_drag_offset = None;
        return;
    };
    let Some(window_clip) = rml_hit_rect(window, ctx.screen_rect()) else {
        state.rml_drag_offset = None;
        return;
    };
    with_hit_ui(ctx, "inventory-window", window_clip, enabled, |ui| {
        drag_rml_inventory_titlebar(ui, panel, window, &mut state.rml_drag_offset);
        let Some(viewport) = panel.rect("inventory-scroll") else {
            return;
        };
        let clip = viewport.intersect(window_clip).intersect(ui.clip_rect());
        // Tabsets are owned by RmlUi. Only the displayed panels have geometry.
        let Some((tab, name)) = [
            (InventoryTab::Avatar, "avatar"),
            (InventoryTab::Costume, "costume"),
            (InventoryTab::Pat, "pat"),
        ]
        .into_iter()
        .find(|(_, name)| {
            panel
                .rect(&format!("inventory-{name}"))
                .is_some_and(|rect| rect.is_positive())
        }) else {
            return;
        };
        state.tab = tab;
        let page = if tab == InventoryTab::Pat {
            Some(InventoryPageType::Vehicles)
        } else {
            RML_BAG_PAGES.into_iter().find_map(|(page, suffix, _)| {
                panel
                    .rect(&format!("inventory-{name}-{suffix}"))
                    .filter(|rect| rect.is_positive())
                    .map(|_| page)
            })
        };
        if let Some(page) = page {
            match tab {
                InventoryTab::Avatar => state.page = page,
                InventoryTab::Costume => state.costume_page = page,
                InventoryTab::Pat => (),
            }
        }

        let mut draw_slot = |slot| {
            let Some(id) = rml_slot_id(tab, slot) else {
                return;
            };
            let Some(rect) = panel.rect(&id) else { return };
            let Some(hit_rect) = rml_hit_rect(rect, clip) else {
                return;
            };
            // Use an ID derived from the element, not its order among the currently clipped slots.
            let mut slot_ui = egui::Ui::new(
                ui.ctx().clone(),
                ui.layer_id(),
                ui.id().with(&id),
                rect,
                hit_rect,
            );
            slot_ui.set_enabled(ui.is_enabled());
            ui_add_inventory_slot(
                &mut slot_ui,
                slot,
                InventorySlotLayout::Rml {
                    size: rect.size(),
                    hovered: panel.hovered() == Some(id.as_str()),
                },
                tab,
                player,
                player_tooltip,
                game_data,
                ui_resources,
                bank_open,
                connection,
                dnd,
                events,
                preview,
            );
        };
        if tab == InventoryTab::Pat {
            for (slot, _) in PAT_SLOTS {
                draw_slot(slot);
            }
        } else {
            for (slot, _) in AVATAR_SLOTS.into_iter().flatten().flatten() {
                draw_slot(slot);
            }
        }
        if let Some(page) = page {
            for index in 0..INVENTORY_PAGE_SIZE {
                draw_slot(ItemSlot::Inventory(page, index));
            }
        }
    });
}

pub fn ui_inventory_system(
    mut egui_context: EguiContexts,
    mut state: Local<UiStateInventory>,
    mut dnd: ResMut<UiStateDragAndDrop>,
    mut windows: ResMut<UiStateWindows>,
    query_player: Query<PlayerQuery, With<PlayerCharacter>>,
    query_player_tooltip: Query<PlayerTooltipQuery, With<PlayerCharacter>>,
    game_data: Res<GameData>,
    ui_resources: Res<UiResources>,
    game_connection: Option<Res<GameConnection>>,
    mut events: EventWriter<PlayerCommandEvent>,
    mut preview: PreviewRequests,
    mut rml_port: Option<ResMut<RmlUiPort>>,
) {
    let native_pointer_blocked = rml_port
        .as_deref()
        .is_some_and(RmlUiPort::native_pointer_blocked);
    let rml_panel = rml_port.as_deref_mut().and_then(|port| {
        let panel = &mut port.inventory;
        if panel.ready {
            Some(panel)
        } else {
            panel.visible = false;
            panel.take_clicks();
            None
        }
    });
    let Ok(player) = query_player.get_single() else {
        if let Some(panel) = rml_panel {
            set_rml_inventory_visible(panel, false);
            panel.take_clicks();
        }
        state.rml_drag_offset = None;
        return;
    };
    let connection = game_connection
        .as_deref()
        .filter(|conn| !conn.client_message_tx.is_closed());
    let ctx = egui_context.ctx_mut();
    let bank_open = windows.bank_open;
    let modal_open = ui_modal_open(ctx, &windows);

    if let Some(panel) = rml_panel {
        let tooltip = query_player_tooltip.get_single().ok();
        ui_rml_inventory(
            ctx,
            panel,
            &mut windows.inventory_open,
            modal_open,
            modal_open || native_pointer_blocked,
            &mut state,
            &player,
            tooltip.as_ref(),
            &game_data,
            &ui_resources,
            bank_open,
            connection,
            &mut dnd,
            &mut events,
            &mut preview,
        );
    } else if windows.inventory_open {
        let tooltip = query_player_tooltip.get_single().ok();
        egui::Window::new("Inventory")
            .frame(panel())
            .open(&mut windows.inventory_open)
            .enabled(!modal_open && dnd.inventory_transfer.is_none())
            .resizable(false)
            .collapsible(false)
            .default_width((SLOT_SIZE[0] + 4.0) * INVENTORY_COLUMNS as f32 - 4.0)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut state.tab, InventoryTab::Avatar, "Avatar");
                    ui.selectable_value(&mut state.tab, InventoryTab::Costume, "Costume");
                    ui.selectable_value(&mut state.tab, InventoryTab::Pat, "PAT");
                    if ui
                        .add(button("Preview"))
                        .on_hover_text(
                            "Character Preview · Shift + right-click an item to try it on",
                        )
                        .clicked()
                    {
                        preview.send(CharacterPreviewEvent::Open);
                    }
                });
                ui.separator();

                let tab = state.tab;
                let mut draw_slot = |ui: &mut egui::Ui, slot, label| {
                    ui.push_id((tab, slot), |ui| {
                        ui_add_inventory_slot(
                            ui,
                            slot,
                            InventorySlotLayout::Native(label),
                            tab,
                            &player,
                            tooltip.as_ref(),
                            &game_data,
                            &ui_resources,
                            bank_open,
                            connection,
                            &mut dnd,
                            &mut events,
                            &mut preview,
                        );
                    });
                };
                if tab == InventoryTab::Pat {
                    ui.horizontal(|ui| {
                        for (slot, label) in PAT_SLOTS {
                            draw_slot(ui, slot, label);
                        }
                    });
                } else {
                    egui::Grid::new(("equipped_slots", tab))
                        .spacing([4.0, 4.0])
                        .show(ui, |ui| {
                            for row in AVATAR_SLOTS {
                                for cell in row {
                                    if let Some((slot, label)) = cell {
                                        draw_slot(ui, slot, label);
                                    } else {
                                        ui.allocate_space(SLOT_SIZE.into());
                                    }
                                }
                                ui.end_row();
                            }
                        });
                }
                ui.separator();
                let page = if tab == InventoryTab::Pat {
                    ui.label("Vehicle parts");
                    InventoryPageType::Vehicles
                } else {
                    let page = if tab == InventoryTab::Costume {
                        &mut state.costume_page
                    } else {
                        &mut state.page
                    };
                    ui.horizontal(|ui| {
                        ui.selectable_value(page, InventoryPageType::Equipment, "Equipment");
                        ui.selectable_value(page, InventoryPageType::Consumables, "Consume");
                        ui.selectable_value(page, InventoryPageType::Materials, "Material");
                    });
                    *page
                };
                egui::Grid::new(("inventory_slots", tab))
                    .spacing([4.0, 4.0])
                    .show(ui, |ui| {
                        for index in 0..INVENTORY_PAGE_SIZE {
                            draw_slot(ui, ItemSlot::Inventory(page, index), "");
                            if (index + 1) % INVENTORY_COLUMNS == 0 {
                                ui.end_row();
                            }
                        }
                    });
                ui.horizontal(|ui| {
                    if let Some(connection) = connection.filter(|_| tab != InventoryTab::Costume) {
                        if can_reorder_page(page) && ui.add(button("Sort")).clicked() {
                            connection
                                .client_message_tx
                                .send(ClientMessage::SortInventory { page_type: page })
                                .ok();
                        }
                        if player.inventory.money.0 > 0 && ui.add(button("Drop zulies")).clicked() {
                            dnd.inventory_transfer =
                                Some(InventoryTransfer::new(TransferKind::DropMoney));
                        }
                    }
                    ui.label(format!("{} zulies", player.inventory.money.0));
                });
                if let Some(max_weight) = max_weight(&player) {
                    ui.label(format!(
                        "Weight: {:.1} / {max_weight}",
                        carried_weight(&player, &game_data),
                    ));
                }
            });
    }

    if let Some(mut transfer) = dnd.inventory_transfer.take() {
        if let Some(connection) = connection {
            if modal_open
                || transfer.show(
                    ctx,
                    player.inventory,
                    bank_open,
                    connection,
                    &mut events,
                    &mut dnd.npc_sell_request,
                )
            {
                dnd.inventory_transfer = Some(transfer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_data::{EquipmentItem, ItemReference, StackableItem};
    use rose_network_irose::game_client_packets::PacketClientChangeCostume;

    fn click_inventory_for_sale(
        modifiers: egui::Modifiers,
        slot: ItemSlot,
        item: &Item,
    ) -> Option<SellShortcut> {
        let ctx = egui::Context::default();
        let draw = |ctx: &egui::Context| {
            egui::CentralPanel::default()
                .show(ctx, |ui| {
                    ui.allocate_exact_size(egui::Vec2::splat(40.0), egui::Sense::click())
                        .1
                })
                .inner
        };
        let mut pos = egui::Pos2::ZERO;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            pos = draw(ctx).rect.center()
        });
        let mut shortcut = None;
        for pressed in [true, false] {
            let events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers,
                },
            ];
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    modifiers,
                    ..Default::default()
                },
                |ctx| {
                    let response = draw(ctx);
                    if !pressed {
                        assert!(response.clicked_by(egui::PointerButton::Primary));
                    }
                    shortcut = SellShortcut::from_click(&response, slot, item);
                },
            );
        }
        shortcut
    }

    #[test]
    fn npc_sale_quantity_supports_m_enter_and_escape_in_the_actual_dialog() {
        use bevy::ecs::system::SystemState;
        use bevy::prelude::{Events, World};

        let slot = ItemSlot::Inventory(InventoryPageType::Materials, 0);
        let item: Item = StackableItem::new(ItemReference::material(1), 8)
            .unwrap()
            .into();
        assert!(click_inventory_for_sale(egui::Modifiers::NONE, slot, &item).is_none());
        assert!(click_inventory_for_sale(
            egui::Modifiers::CTRL | egui::Modifiers::ALT,
            slot,
            &item
        )
        .is_none());
        let cart = click_inventory_for_sale(egui::Modifiers::CTRL, slot, &item).unwrap();
        assert_eq!(cart.title(), "Add to sell cart");
        let direct = click_inventory_for_sale(egui::Modifiers::ALT, slot, &item).unwrap();
        assert_eq!(direct.title(), "Sell items now");
        let mut inventory = Inventory::default();
        inventory.materials.slots[0] = Some(item);
        let mut world = World::new();
        world.init_resource::<Events<PlayerCommandEvent>>();
        let mut writer = SystemState::<EventWriter<PlayerCommandEvent>>::new(&mut world);
        let (client_message_tx, mut packets) = tokio::sync::mpsc::unbounded_channel();
        let connection = GameConnection {
            client_message_tx,
            server_message_rx: crossbeam_channel::never(),
        };
        let key = |key| egui::Event::Key {
            key,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        for (events, expected) in [
            (vec![key(egui::Key::M)], Some(8)),
            (
                vec![egui::Event::Text("3".into()), key(egui::Key::Enter)],
                Some(3),
            ),
            (vec![key(egui::Key::M), key(egui::Key::Escape)], None),
        ] {
            let ctx = egui::Context::default();
            let mut transfer = InventoryTransfer::npc_sale(direct.clone(), "Ore".into());
            let mut request = None;
            let mut frame = |events| {
                let mut open = false;
                let mut writer = writer.get_mut(&mut world);
                let _ = ctx.run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        open = transfer.show(
                            ctx,
                            &inventory,
                            false,
                            &connection,
                            &mut writer,
                            &mut request,
                        );
                    },
                );
                open
            };
            assert!(frame(Vec::new()));
            assert!(!frame(events));
            assert_eq!(
                request.map(|request| match request {
                    SellShortcutRequest::Confirm(_, quantity) => quantity,
                    _ => panic!("expected confirmed quantity"),
                }),
                expected
            );
        }
        assert!(
            packets.try_recv().is_err(),
            "only the store system submits sales"
        );
    }

    fn assert_rml_slot(tab: InventoryTab, slot: ItemSlot, expected: &str) {
        let document = include_str!("../rmlui/documents/inventory.rml");
        assert_eq!(
            rml_slot_id(tab, slot).as_deref(),
            Some(expected),
            "{slot:?}"
        );
        assert_eq!(document.matches(&format!("id=\"{expected}\"")).count(), 1);
    }

    #[test]
    fn rml_bag_slots_use_the_web_page_offsets_and_costume_mirrors() {
        use InventoryPageType::*;
        use InventoryTab::*;

        assert_eq!(INVENTORY_PAGE_SIZE, 30);
        for (page, start, tab) in [
            (Equipment, 1, Avatar),
            (Consumables, 31, Avatar),
            (Materials, 61, Avatar),
            (Vehicles, 91, Pat),
        ] {
            for index in 0..INVENTORY_PAGE_SIZE {
                let slot = ItemSlot::Inventory(page, index);
                assert_rml_slot(tab, slot, &format!("inventory-slot-{}", start + index));
                if tab == Avatar {
                    assert_rml_slot(
                        Costume,
                        slot,
                        &format!("costume-inventory-slot-{}", start + index),
                    );
                    assert!(
                        matches!(Costume.slot_id(slot), DragAndDropId::Inventory(actual) if actual == slot)
                    );
                    assert!(rml_slot_id(Pat, slot).is_none());
                } else {
                    assert!(rml_slot_id(Avatar, slot).is_none());
                    assert!(rml_slot_id(Costume, slot).is_none());
                }
            }
            assert!(rml_slot_id(tab, ItemSlot::Inventory(page, INVENTORY_PAGE_SIZE)).is_none());
        }
        for tab in [Avatar, Costume, Pat] {
            assert!(rml_slot_id(tab, ItemSlot::Inventory(ItemMall, 0)).is_none());
        }
    }

    #[test]
    fn rml_equipped_slots_use_the_web_equipment_ammo_and_pat_indices() {
        use InventoryTab::*;

        for (index, avatar, costume) in [
            (EquipmentIndex::Face, "equip-slot-1", "costume-slot-1"),
            (EquipmentIndex::Head, "equip-slot-2", "costume-slot-2"),
            (EquipmentIndex::Body, "equip-slot-3", "costume-slot-3"),
            (EquipmentIndex::Back, "equip-slot-4", "costume-slot-4"),
            (EquipmentIndex::Hands, "equip-slot-5", "costume-slot-5"),
            (EquipmentIndex::Feet, "equip-slot-6", "costume-slot-6"),
            (EquipmentIndex::Weapon, "equip-slot-7", "costume-slot-7"),
            (EquipmentIndex::SubWeapon, "equip-slot-8", "costume-slot-8"),
            (
                EquipmentIndex::Necklace,
                "equip-slot-9",
                "costume-equip-slot-9",
            ),
            (
                EquipmentIndex::Ring,
                "equip-slot-10",
                "costume-equip-slot-10",
            ),
            (
                EquipmentIndex::Earring,
                "equip-slot-11",
                "costume-equip-slot-11",
            ),
        ] {
            let slot = ItemSlot::Equipment(index);
            assert_rml_slot(Avatar, slot, avatar);
            assert_rml_slot(Costume, slot, costume);
            assert!(rml_slot_id(Pat, slot).is_none());
        }
        for (number, index) in [AmmoIndex::Arrow, AmmoIndex::Bullet, AmmoIndex::Throw]
            .into_iter()
            .enumerate()
        {
            let slot = ItemSlot::Ammo(index);
            assert_rml_slot(Avatar, slot, &format!("ammo-slot-{number}"));
            assert_rml_slot(Costume, slot, &format!("costume-ammo-slot-{number}"));
            assert!(rml_slot_id(Pat, slot).is_none());
        }
        for (number, index) in [
            VehiclePartIndex::Body,
            VehiclePartIndex::Engine,
            VehiclePartIndex::Leg,
            VehiclePartIndex::Arms,
        ]
        .into_iter()
        .enumerate()
        {
            let slot = ItemSlot::Vehicle(index);
            assert_rml_slot(Pat, slot, &format!("vehicle-slot-{number}"));
            assert!(rml_slot_id(Avatar, slot).is_none());
            assert!(rml_slot_id(Costume, slot).is_none());
        }
    }

    #[test]
    fn rml_slot_hit_rect_excludes_scrolled_out_space() {
        let rect =
            |x1, y1, x2, y2| egui::Rect::from_min_max(egui::pos2(x1, y1), egui::pos2(x2, y2));
        let viewport = rect(10.0, 100.0, 200.0, 140.0);
        assert_eq!(
            rml_hit_rect(rect(0.0, 90.0, 40.0, 130.0), viewport),
            Some(rect(10.0, 100.0, 40.0, 130.0))
        );
        assert_eq!(
            rml_hit_rect(rect(175.0, 120.0, 215.0, 160.0), viewport),
            Some(rect(175.0, 120.0, 200.0, 140.0))
        );
        assert_eq!(rml_hit_rect(rect(10.0, 60.0, 50.0, 100.0), viewport), None);
        assert_eq!(rml_hit_rect(rect(10.0, 150.0, 50.0, 190.0), viewport), None);
    }

    fn piece(item_type: ItemType) -> EquipmentItem {
        EquipmentItem::new(
            ItemReference {
                item_type,
                item_number: 1,
            },
            20,
        )
        .unwrap()
    }

    fn assert_costume_packet(
        request: Option<ClientMessage>,
        index: EquipmentIndex,
        slot: Option<ItemSlot>,
    ) {
        let packet = crate::rosebrowser_features::encode_client(&request.unwrap()).unwrap();
        let decoded = PacketClientChangeCostume::try_from(&packet).unwrap();
        assert_eq!(decoded.costume_index, index);
        assert_eq!(decoded.item_slot, slot);
    }

    #[test]
    fn costume_tab_replaces_only_the_eight_visible_slots() {
        let mut visible_slots = Vec::new();
        for (slot, _) in AVATAR_SLOTS.into_iter().flatten().flatten() {
            assert!(matches!(
                InventoryTab::Avatar.slot_id(slot),
                DragAndDropId::Inventory(actual) if actual == slot
            ));
            match InventoryTab::Costume.slot_id(slot) {
                DragAndDropId::Costume(index) => visible_slots.push(index),
                DragAndDropId::Inventory(actual) if actual == slot => assert!(matches!(
                    actual,
                    ItemSlot::Ammo(_)
                        | ItemSlot::Equipment(
                            EquipmentIndex::Ring
                                | EquipmentIndex::Necklace
                                | EquipmentIndex::Earring
                        )
                )),
                other => panic!("Unexpected Costume tab slot: {other:?}"),
            }
        }
        assert_eq!(visible_slots.len(), Costume::VISIBLE_SLOTS.len());
        for index in Costume::VISIBLE_SLOTS {
            assert!(visible_slots.contains(&index));
        }
    }

    #[test]
    fn costume_equip_resolves_only_visible_pieces_from_the_equipment_page() {
        let slot = ItemSlot::Inventory(InventoryPageType::Equipment, 29);
        for index in Costume::VISIBLE_SLOTS {
            let item = Item::Equipment(piece(index.into()));
            assert_costume_packet(equip_costume(slot, &item, None), index, Some(slot));
        }
        assert!(equip_costume(slot, &Item::Equipment(piece(ItemType::Jewellery)), None).is_none());
        assert!(equip_costume(slot, &Item::Equipment(piece(ItemType::Vehicle)), None).is_none());
        let head = Item::Equipment(piece(ItemType::Head));
        for slot in [
            ItemSlot::Equipment(EquipmentIndex::Head),
            ItemSlot::Inventory(InventoryPageType::ItemMall, 0),
            ItemSlot::Inventory(InventoryPageType::Equipment, INVENTORY_PAGE_SIZE),
        ] {
            assert!(equip_costume(slot, &head, None).is_none());
        }
    }

    #[test]
    fn costume_drag_equip_uses_the_matching_target_and_live_bag_slot() {
        let index = EquipmentIndex::Head;
        let slot = ItemSlot::Inventory(InventoryPageType::Equipment, 2);
        let mut inventory = Inventory::default();
        let mut costume = Costume::default();
        let source = DragAndDropId::Inventory(slot);
        let target = DragAndDropId::Costume(index);
        assert!(costume_drop(source, target, &inventory, None).is_none());

        inventory.equipment.slots[2] = Some(Item::Equipment(piece(ItemType::Head)));
        *costume.get_costume_slot_mut(index) = Some(piece(ItemType::Head));
        assert_costume_packet(
            costume_drop(source, target, &inventory, Some(&costume)),
            index,
            Some(slot),
        );
        assert!(costume_drop(
            source,
            DragAndDropId::Costume(EquipmentIndex::Body),
            &inventory,
            Some(&costume),
        )
        .is_none());
        for source in [
            DragAndDropId::Inventory(ItemSlot::Equipment(index)),
            DragAndDropId::Bank(2),
            DragAndDropId::Costume(index),
        ] {
            assert!(costume_drop(source, target, &inventory, Some(&costume)).is_none());
        }
    }

    #[test]
    fn costume_drag_remove_only_targets_the_bag_and_lets_the_server_place_the_item() {
        let index = EquipmentIndex::Head;
        let source = DragAndDropId::Costume(index);
        let inventory = Inventory::default();
        let mut costume = Costume::default();
        assert!(remove_costume(index, None).is_none());
        assert!(remove_costume(index, Some(&costume)).is_none());
        *costume.get_costume_slot_mut(index) = Some(piece(ItemType::Head));
        assert_costume_packet(remove_costume(index, Some(&costume)), index, None);

        for page in [
            InventoryPageType::Equipment,
            InventoryPageType::Consumables,
            InventoryPageType::Materials,
        ] {
            let target = DragAndDropId::Inventory(ItemSlot::Inventory(page, 5));
            assert_costume_packet(
                costume_drop(source, target, &inventory, Some(&costume)),
                index,
                None,
            );
        }
        for target in [
            DragAndDropId::Inventory(ItemSlot::Equipment(index)),
            DragAndDropId::Inventory(ItemSlot::Inventory(InventoryPageType::ItemMall, 0)),
            DragAndDropId::Hotbar(0, 0),
            DragAndDropId::Bank(0),
            DragAndDropId::Costume(EquipmentIndex::Body),
        ] {
            assert!(costume_drop(source, target, &inventory, Some(&costume)).is_none());
        }
    }

    #[test]
    fn inventory_move_uses_page_relative_source_and_destination() {
        let page = InventoryPageType::Materials;
        assert!(matches!(
            move_inventory_slot(ItemSlot::Inventory(page, 29), ItemSlot::Inventory(page, 0)),
            Some(ClientMessage::InventoryMoveSlot {
                page_type: InventoryPageType::Materials,
                src_slot: 29,
                dst_slot: 0
            })
        ));
    }

    #[test]
    fn inventory_move_rejects_non_wire_destinations() {
        use InventoryPageType::*;
        for (page, from, other, to) in [
            (Equipment, 0, Equipment, 0),
            (Equipment, 0, Equipment, INVENTORY_PAGE_SIZE),
            (Consumables, 0, Equipment, 1),
            (Vehicles, 0, Vehicles, 1),
            (ItemMall, 0, ItemMall, 1),
        ] {
            assert!(move_inventory_slot(
                ItemSlot::Inventory(page, from),
                ItemSlot::Inventory(other, to)
            )
            .is_none());
        }
    }
}
