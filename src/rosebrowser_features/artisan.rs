//! Artisan state and protocol shared by the RmlUi and egui panels. The panels
//! only read inventory; the game connection applies server snapshots before results.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bevy::{math::Vec3Swizzles, prelude::*};
use bevy_egui::EguiContexts;
use rose_data::{
    AbilityType, Item, ItemClass, ItemDatabase, ItemReference, ItemType, ProductData,
    ProductDatabase, SkillData, SkillId, SkillType, PRODUCT_MAKE_SLOTS,
};
use rose_data_irose::SKILL_PAGE_SIZE;
use rose_data_json::{
    full_catalog_to_product_database, FullProductCatalog, FULL_PRODUCT_CATALOG_FORMAT_VERSION,
};
use rose_game_common::{
    components::{
        HealthPoints, Inventory, InventoryPageType, ItemSlot, ManaPoints, Money, Npc, SkillList,
        SkillSlot, INVENTORY_PAGE_SIZE,
    },
    messages::{
        client::ClientMessage,
        server::{
            CraftDisassembleResult, CraftMakeError, CraftShopSettings, InscribeBuffScrollResult,
            OfflineVendingResult, ServerMessage,
        },
        ClientEntityId,
    },
};
use rose_network_common::{Packet, PacketError, PacketReader};
use rose_network_irose::{
    artisan_packets::PacketClientArtisan,
    common_packets::{PacketReadEntityId, PacketReadItemSlot},
    game_client_packets::{
        PacketClientCraftItem, PacketClientCraftSuccessRateRequest, PacketClientPersonalStoreClose,
    },
    game_server_packets::{
        PacketServerCraftItem, PacketServerCraftSuccessRateReply, PacketServerUpdateHpMp,
        ServerPackets,
    },
};

use super::RoseBrowserEvent;
use crate::{
    asset_source::AssetDirectory,
    components::{ClientEntity, ClientEntityName, Dead, PersonalStore, Position},
    events::{ChatboxEvent, PersonalStoreEvent},
    resources::{ClientEntityList, GameConnection, GameData, UiResources},
    ui::{ui_modal_open, UiStateDragAndDrop, UiStateWindows},
    Config,
};
#[cfg(feature = "rmlui")]
use crate::{rmlui::RmlUiPort, ui::native_ui_blocks_rml_pointer};

mod breakup_preview;
mod catalogue;
mod panel;

const CRAFT_VENDING: u16 = 2401;
const MAX_PRICE: i64 = 1_000_000_000;
const TITLE_LIMIT: usize = 40; // craftshopsetup.html's UTF-16 limit
const STORE_RANGE: f32 = 6000.0; // personal_store_system.rs / craft_system.rs
const STORE_TIMEOUT: Duration = Duration::from_secs(5);
const CRAFT_PREVIEW_TIMEOUT: Duration = Duration::from_secs(5);
type Ingredients = [Option<ItemSlot>; PRODUCT_MAKE_SLOTS];

fn wire_skill_slot(SkillSlot(page, index): SkillSlot) -> bool {
    index < SKILL_PAGE_SIZE
        && page
            .checked_mul(SKILL_PAGE_SIZE)
            .and_then(|offset| offset.checked_add(index))
            .is_some_and(|slot| u8::try_from(slot).is_ok())
}

fn inventory_slot(slot: ItemSlot) -> bool {
    matches!(slot, ItemSlot::Inventory(page, index)
        if page != InventoryPageType::ItemMall && index < INVENTORY_PAGE_SIZE)
}

fn valid_title(title: &str) -> bool {
    !title.contains('\0') && title.encode_utf16().count() <= TITLE_LIMIT
}

fn valid_make(item: ItemReference, ingredients: &Ingredients) -> bool {
    (1..=usize::from(u16::MAX)).contains(&item.item_number)
        && ingredients.iter().enumerate().all(|(i, slot)| {
            slot.is_none_or(|slot| inventory_slot(slot) && !ingredients[..i].contains(&Some(slot)))
        })
}

pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    Some(match message {
        ClientMessage::InscribeBuffScroll {
            item_slot,
            skill_slot,
        } if matches!(
            item_slot,
            ItemSlot::Inventory(InventoryPageType::Consumables, _)
        ) && inventory_slot(*item_slot)
            && wire_skill_slot(*skill_slot) =>
        {
            Packet::from(&PacketClientArtisan::InscribeBuffScroll {
                item_slot: *item_slot,
                skill_slot: *skill_slot,
            })
        }
        ClientMessage::CraftShopInstall {
            title,
            price,
            skill_slots,
        } if valid_title(title)
            && (1..=MAX_PRICE).contains(&price.0)
            && !skill_slots.is_empty()
            && u8::try_from(skill_slots.len()).is_ok()
            && skill_slots.iter().copied().all(wire_skill_slot) =>
        {
            Packet::from(&PacketClientArtisan::CraftShopInstall {
                title: title.clone(),
                price: *price,
                skill_slots: skill_slots.clone(),
            })
        }
        ClientMessage::OfflineVendingStart => {
            Packet::from(&PacketClientArtisan::OfflineVendingStart)
        }
        ClientMessage::PersonalStoreClose => Packet::from(&PacketClientPersonalStoreClose {}),
        ClientMessage::CraftShopMakeItem {
            store_entity_id,
            item,
            ingredients,
        } if valid_store_id(*store_entity_id) && valid_make(*item, ingredients) => {
            Packet::from(&PacketClientCraftItem::ShopMakeItem {
                store_entity_id: *store_entity_id,
                item: *item,
                ingredients: *ingredients,
            })
        }
        ClientMessage::CraftShopSuccessRateRequest {
            store_entity_id,
            item,
            ingredients,
        } if valid_store_id(*store_entity_id) && valid_make(*item, ingredients) => {
            Packet::from(&PacketClientCraftSuccessRateRequest::Shop {
                store_entity_id: *store_entity_id,
                item: *item,
                ingredients: *ingredients,
            })
        }
        ClientMessage::CraftSkillMakeItem {
            skill_slot,
            item,
            ingredients,
        } if wire_skill_slot(*skill_slot) && valid_make(*item, ingredients) => {
            Packet::from(&PacketClientCraftItem::SkillMakeItem {
                skill_slot: *skill_slot,
                item: *item,
                ingredients: *ingredients,
            })
        }
        ClientMessage::CraftSkillSuccessRateRequest {
            skill_slot,
            item,
            ingredients,
        } if wire_skill_slot(*skill_slot) && valid_make(*item, ingredients) => {
            Packet::from(&PacketClientCraftSuccessRateRequest::Skill {
                skill_slot: *skill_slot,
                item: *item,
                ingredients: *ingredients,
            })
        }
        _ => return None,
    })
}

fn valid_store_id(id: ClientEntityId) -> bool {
    // The local ClientEntityList reserves 0 and has no index at u16::MAX.
    (1..usize::from(u16::MAX)).contains(&id.0)
}

fn read_price(reader: &mut PacketReader<'_>) -> Result<Money, PacketError> {
    Ok(Money(
        i64::try_from(reader.read_u64()?).map_err(|_| PacketError::InvalidPacket)?,
    ))
}

fn read_skill_ids(reader: &mut PacketReader<'_>) -> Result<Vec<SkillId>, PacketError> {
    (0..reader.read_u8()?)
        .map(|_| SkillId::new(reader.read_u16()?).ok_or(PacketError::InvalidPacket))
        .collect()
}

// The fork has an encoder but no reader for PacketServerArtisan (0x72f).
fn read_artisan(packet: &Packet) -> Result<ServerMessage, PacketError> {
    use InscribeBuffScrollResult as Inscribe;
    use OfflineVendingResult as Offline;

    let mut reader = PacketReader::from(packet);
    let message = match reader.read_u8()? {
        0 => ServerMessage::InscribeBuffScrollResult {
            result: match reader.read_u8()? {
                0 => Inscribe::Success,
                1 => Inscribe::InvalidItem,
                2 => Inscribe::InvalidSkill,
                3 => Inscribe::NotEnoughMana,
                4 => Inscribe::InventoryFull,
                _ => return Err(PacketError::InvalidPacket),
            },
        },
        1 => ServerMessage::CraftShopInfo {
            store_entity_id: reader.read_entity_id()?,
            price: read_price(&mut reader)?,
            skill_ids: read_skill_ids(&mut reader)?,
        },
        2 => ServerMessage::OfflineVendingResult {
            result: match reader.read_u8()? {
                0 => Offline::Success,
                1 => Offline::NoStore,
                2 => Offline::ZoneNotAllowed,
                3 => Offline::Busy,
                _ => return Err(PacketError::InvalidPacket),
            },
        },
        3 => {
            let title = reader.read_null_terminated_utf8()?.to_owned();
            let sell_items = (0..reader.read_u8()?)
                .map(|_| -> Result<_, PacketError> {
                    Ok((
                        reader.read_item_slot_u8()?,
                        reader.read_u32()?,
                        Money(i64::from(reader.read_u32()?)),
                    ))
                })
                .collect::<Result<_, _>>()?;
            let craft_shop = match reader.read_u8()? {
                0 => None,
                1 => Some(CraftShopSettings {
                    price: read_price(&mut reader)?,
                    title: reader.read_null_terminated_utf8()?.to_owned(),
                    skill_ids: read_skill_ids(&mut reader)?,
                }),
                _ => return Err(PacketError::InvalidPacket),
            };
            ServerMessage::PersonalStoreSettings {
                title,
                sell_items,
                craft_shop,
            }
        }
        _ => return Err(PacketError::InvalidPacket),
    };
    if reader.read_u8().is_ok() {
        return Err(PacketError::InvalidPacket);
    }
    Ok(message)
}

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    Ok(Some(match packet.command {
        command if command == ServerPackets::Artisan as u16 => read_artisan(packet)?,
        command if command == ServerPackets::CraftSuccessRateReply as u16 => {
            let PacketServerCraftSuccessRateReply { success_rate } = packet.try_into()?;
            anyhow::ensure!(
                success_rate.is_none_or(|rate| rate <= 100),
                "invalid craft success rate"
            );
            ServerMessage::CraftSuccessRateReply { success_rate }
        }
        command if command == ServerPackets::CraftItem as u16 => {
            // Gem insertion and refining are handled outside the artisan UI.
            if !matches!(packet.data.first(), Some(4..=7)) {
                return Ok(None);
            }
            match PacketServerCraftItem::try_from(packet)? {
                PacketServerCraftItem::MakeSuccess { success, items } => {
                    ServerMessage::CraftMakeItem {
                        success,
                        update_items: items,
                        money: None, // shop payment arrives separately in UpdateMoney
                    }
                }
                PacketServerCraftItem::MakeFailed { error } => {
                    ServerMessage::CraftMakeItemError { error }
                }
                PacketServerCraftItem::DisassembleSuccess {
                    result,
                    items,
                    money,
                } => ServerMessage::CraftDisassembleItem {
                    result,
                    update_items: items,
                    money,
                },
                PacketServerCraftItem::DisassembleFailed { error } => {
                    ServerMessage::CraftDisassembleItemError { error }
                }
                _ => return Ok(None),
            }
        }
        // Inscription sends this normal status update separately, before the result.
        command if command == ServerPackets::UpdateHpMp as u16 => {
            let PacketServerUpdateHpMp {
                hp,
                mp,
                recovery_tick_hp,
                recovery_tick_mp,
                ..
            } = packet.try_into()?;
            ServerMessage::UpdateHpMp {
                health_points: HealthPoints { hp },
                mana_points: ManaPoints { mp },
                recovery_tick_hp,
                recovery_tick_mp,
            }
        }
        _ => return Ok(None),
    }))
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    // The connection system must apply the inventory deltas in CraftMakeItem and
    // CraftDisassembleItem in packet order, then forward the result to this UI.
    // Inscription already sends a normal UpdateInventory; never apply it here too.
    matches!(
        message,
        ServerMessage::CraftShopInfo { .. }
            | ServerMessage::PersonalStoreSettings { .. }
            | ServerMessage::OfflineVendingResult { .. }
            | ServerMessage::InscribeBuffScrollResult { .. }
            | ServerMessage::CraftMakeItem { .. }
            | ServerMessage::CraftMakeItemError { .. }
            | ServerMessage::CraftDisassembleItem { .. }
            | ServerMessage::CraftDisassembleItemError { .. }
            | ServerMessage::CraftSuccessRateReply { .. }
    )
}

pub(super) fn load_products(assets: AssetDirectory<'_>) -> anyhow::Result<ProductDatabase> {
    use anyhow::Context;

    const FILE: &str = "products.json";
    (|| {
        let catalog: FullProductCatalog = assets.read_json(FILE)?;
        anyhow::ensure!(
            catalog.format_version == FULL_PRODUCT_CATALOG_FORMAT_VERSION,
            "unsupported Products version {}",
            catalog.format_version
        );
        anyhow::ensure!(
            catalog
                .products
                .iter()
                .all(|row| row.ingredients.len() <= 4),
            "more than four base ingredients in Products"
        );
        Ok(full_catalog_to_product_database(catalog))
    })()
    .with_context(|| format!("Could not load {}", assets.describe(FILE)))
}

fn learned_skills<'a>(
    list: &'a SkillList,
    data: &'a GameData,
) -> impl Iterator<Item = (SkillSlot, &'a SkillData)> + 'a {
    list.pages.iter().flat_map(|page| {
        page.skills.iter().enumerate().filter_map(|(index, id)| {
            let slot = SkillSlot(page.page_type, index);
            let skill = data.skills.get_skill((*id)?)?;
            (wire_skill_slot(slot) && skill.page == page.page_type).then_some((slot, skill))
        })
    })
}

fn is_make_skill(skill: &SkillData) -> bool {
    skill.skill_type == SkillType::CreateWindow
        && matches!(skill.item_make_number, 11..=39 | 51..=60)
}

fn is_disassemble_skill(skill: &SkillData) -> bool {
    skill.skill_type == SkillType::CreateWindow
        && skill.item_make_number == 41
        && skill.base_skill_id != SkillId::new(CRAFT_VENDING)
        && skill.id.get() != CRAFT_VENDING
}

#[derive(Clone, Copy, Debug, Event)]
pub(crate) enum ArtisanRequest {
    Skill(SkillSlot),
    BlankScroll(ItemSlot),
    NpcDisassemble(Entity),
}

fn skill_dialog(skill: &SkillData) -> Option<ArtisanDialog> {
    if is_make_skill(skill) {
        Some(ArtisanDialog::Craft)
    } else if is_disassemble_skill(skill) {
        Some(ArtisanDialog::Disassemble)
    } else if skill.skill_type == SkillType::CreateWindow
        && (skill.id.get() == CRAFT_VENDING || skill.base_skill_id == SkillId::new(CRAFT_VENDING))
    {
        Some(ArtisanDialog::Workshop)
    } else {
        None
    }
}

pub(crate) fn supports_skill(skill: &SkillData) -> bool {
    skill_dialog(skill).is_some()
}

fn skill_at<'a>(slot: SkillSlot, skills: &SkillList, data: &'a GameData) -> Option<&'a SkillData> {
    let skill = data.skills.get_skill(skills.get_skill(slot)?)?;
    (wire_skill_slot(slot) && skill.page == slot.0).then_some(skill)
}

fn skill_label(skill: &SkillData) -> String {
    format!("{} (Lv {})", skill.name, skill.level)
}

fn base_mana(skill: &SkillData) -> i32 {
    skill
        .use_ability
        .iter()
        .filter(|(ability, _)| *ability == AbilityType::Mana)
        .map(|(_, amount)| *amount)
        .sum()
}

pub(super) fn item_label(items: &ItemDatabase, item: ItemReference) -> String {
    items
        .get_base_item(item)
        .filter(|data| !data.name.is_empty())
        .map_or_else(
            || format!("{:?} #{}", item.item_type, item.item_number),
            |data| data.name.clone(),
        )
}

fn inventory_items(inventory: &Inventory) -> impl Iterator<Item = (ItemSlot, &Item)> {
    [
        &inventory.equipment,
        &inventory.consumables,
        &inventory.materials,
        &inventory.vehicles,
    ]
    .into_iter()
    .flat_map(|page| {
        page.slots
            .iter()
            .enumerate()
            .filter_map(move |(index, item)| {
                Some((ItemSlot::Inventory(page.page_type, index), item.as_ref()?))
            })
    })
}

pub(super) fn inventory_label(items: &ItemDatabase, slot: ItemSlot, item: &Item) -> String {
    let ItemSlot::Inventory(page, index) = slot else {
        unreachable!("inventory picker")
    };
    format!(
        "{} ×{} ({page:?} #{})",
        item_label(items, item.get_item_reference()),
        item.get_quantity(),
        index + 1
    )
}

fn blank_scroll(items: &ItemDatabase, item: &Item) -> bool {
    item.get_item_type() == ItemType::Consumable
        && item.get_quantity() > 0
        && items
            .get_base_item(item.get_item_reference())
            .is_some_and(|data| data.class == ItemClass::BlankScroll)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Material {
    Class(ItemClass),
    Item(ItemReference),
}

fn requirements(product: &ProductData) -> Option<Vec<(Material, u32)>> {
    let required: Vec<_> = product
        .raw_material
        .map(|(class, qty)| (Material::Class(class), qty))
        .into_iter()
        .chain(
            product
                .ingredients
                .iter()
                .copied()
                .chain(product.dungeon_ingredient)
                .map(|(item, qty)| (Material::Item(item), qty)),
        )
        .collect();
    (!required.is_empty()
        && required.len() <= PRODUCT_MAKE_SLOTS
        && required.iter().all(|(_, qty)| *qty > 0))
    .then_some(required)
}

impl Material {
    fn matches(self, items: &ItemDatabase, item: &Item) -> bool {
        match self {
            Self::Class(class) => items
                .get_base_item(item.get_item_reference())
                .is_some_and(|data| data.class == class),
            Self::Item(reference) => reference == item.get_item_reference(),
        }
    }

    fn label(self, items: &ItemDatabase) -> String {
        match self {
            Self::Class(class) => format!("{class:?} (material class)"),
            Self::Item(item) => item_label(items, item),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ShopTarget {
    entity: Entity,
    id: ClientEntityId,
}

struct Offer {
    shop: ShopTarget,
    price: Money,
    skills: Vec<SkillId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArtisanDialog {
    Workshop,
    Craft,
    Inscribe,
    Disassemble,
}

impl ArtisanDialog {
    const ALL: [Self; 4] = [
        Self::Workshop,
        Self::Craft,
        Self::Inscribe,
        Self::Disassemble,
    ];

    fn flag(self, windows: &mut UiStateWindows) -> &mut bool {
        match self {
            Self::Workshop => &mut windows.craft_shop_open,
            Self::Craft => &mut windows.craft_open,
            Self::Inscribe => &mut windows.inscribe_scroll_open,
            Self::Disassemble => &mut windows.disassemble_open,
        }
    }
}

#[derive(Clone, Copy)]
enum DisassemblySource {
    Skill(SkillSlot, SkillId),
    Npc(ShopTarget),
}

impl DisassemblySource {
    fn request(self, item_slot: ItemSlot) -> ClientMessage {
        match self {
            Self::Skill(skill_slot, _) => ClientMessage::CraftSkillDisassemble {
                skill_slot,
                item_slot,
            },
            Self::Npc(npc) => ClientMessage::CraftNpcDisassemble {
                npc_entity_id: npc.id,
                item_slot,
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Install,
    Close,
    Offline,
    Leaving,
    Inscribe,
    Make,
    Disassemble,
}

impl Action {
    fn dialog(self) -> ArtisanDialog {
        match self {
            Self::Install | Self::Close | Self::Offline | Self::Leaving => ArtisanDialog::Workshop,
            Self::Make => ArtisanDialog::Craft,
            Self::Inscribe => ArtisanDialog::Inscribe,
            Self::Disassemble => ArtisanDialog::Disassemble,
        }
    }
}

#[derive(Default)]
struct Submission {
    pending: Option<(Action, Instant)>,
    status: Option<&'static str>,
}

struct Draft {
    title: String,
    price: String,
    offered: Vec<SkillId>,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            title: "Craft shop".into(),
            price: "1000".into(),
            offered: Vec::new(),
        }
    }
}

impl Draft {
    fn request(
        &self,
        learned: &[(SkillSlot, &SkillData)],
        max_offers: usize,
    ) -> Option<ClientMessage> {
        let price = self.price.trim().parse::<i64>().ok()?;
        let title = self.title.trim();
        if !valid_title(title)
            || !(1..=MAX_PRICE).contains(&price)
            || self.offered.is_empty()
            || self.offered.len() > max_offers
        {
            return None;
        }
        let mut kinds = Vec::new();
        let mut skill_slots = Vec::new();
        for id in &self.offered {
            let &(slot, skill) = learned
                .iter()
                .find(|(_, skill)| skill.id == *id && is_make_skill(skill))?;
            if kinds.contains(&skill.item_make_number) {
                return None;
            }
            kinds.push(skill.item_make_number);
            skill_slots.push(slot);
        }
        Some(ClientMessage::CraftShopInstall {
            title: title.to_owned(),
            price: Money(price),
            skill_slots,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Staged {
    slot: ItemSlot,
    item: ItemReference,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CraftSelection {
    shop: Option<ShopTarget>,
    skill: SkillId,
    item: ItemReference,
    materials: [Option<Staged>; PRODUCT_MAKE_SLOTS],
}

impl CraftSelection {
    fn request(self, slot: Option<SkillSlot>, preview: bool) -> Option<ClientMessage> {
        let item = self.item;
        let ingredients = self.materials.map(|entry| entry.map(|entry| entry.slot));
        Some(match (self.shop, preview) {
            (Some(shop), true) => ClientMessage::CraftShopSuccessRateRequest {
                store_entity_id: shop.id,
                item,
                ingredients,
            },
            (Some(shop), false) => ClientMessage::CraftShopMakeItem {
                store_entity_id: shop.id,
                item,
                ingredients,
            },
            (None, true) => ClientMessage::CraftSkillSuccessRateRequest {
                skill_slot: slot?,
                item,
                ingredients,
            },
            (None, false) => ClientMessage::CraftSkillMakeItem {
                skill_slot: slot?,
                item,
                ingredients,
            },
        })
    }
}

#[derive(Default)]
struct CraftForm {
    skill: Option<(SkillSlot, SkillId)>,
    category: usize,
    recipe: Option<ItemReference>,
    materials: [Option<Staged>; PRODUCT_MAKE_SLOTS],
    catalogue: Option<Arc<catalogue::Catalogue>>,
    pending_rate: Option<(CraftSelection, Instant)>,
    rate: Option<(CraftSelection, Option<u32>)>,
}

impl CraftForm {
    fn open(&mut self, skill: Option<(SkillSlot, SkillId)>) {
        self.skill = skill;
        self.category = 0;
        self.catalogue = None;
        self.reset_recipe();
        // Keep any outstanding rate request: the response has no dialog or request ID.
    }

    fn select_category(&mut self, category: usize) {
        if self.category != category {
            self.category = category;
            self.reset_recipe();
        }
    }

    fn select_recipe(&mut self, recipe: Option<ItemReference>) {
        self.recipe = recipe;
        self.materials.fill(None);
        self.rate = None;
    }

    fn reset_recipe(&mut self) {
        self.select_recipe(None);
    }

    fn request_rate(
        &mut self,
        selection: CraftSelection,
        skill_slot: Option<SkillSlot>,
        connection: &GameConnection,
        now: Instant,
    ) {
        // Replies are untagged. Wait for the outstanding reply before asking
        // for the latest selection, even if the display has timed out.
        if self.pending_rate.is_some() || self.rate.is_some_and(|(key, _)| key == selection) {
            return;
        }
        if let Some(request) = selection.request(skill_slot, true) {
            if connection.client_message_tx.send(request).is_ok() {
                self.pending_rate = Some((selection, now));
                self.rate = None;
            }
        }
    }

    fn rate_label(&self, selection: CraftSelection, now: Instant) -> String {
        if let Some((_, Some(rate))) = self.rate.filter(|(key, _)| *key == selection) {
            format!("Success: {rate}%")
        } else if self
            .pending_rate
            .is_some_and(|(_, since)| now.saturating_duration_since(since) < CRAFT_PREVIEW_TIMEOUT)
        {
            "Success: …".to_owned()
        } else {
            "Success: unavailable".to_owned()
        }
    }
}

#[derive(Default)]
pub(super) struct ArtisanUi {
    player: Option<Entity>,
    draft: Draft,
    restored_draft: bool,
    install_settings_received: bool,
    owns_workshop: bool,
    confirm_offline: bool,
    browse: Option<ShopTarget>,
    offer: Option<Offer>,
    craft: CraftForm,
    blank: Option<ItemSlot>,
    buff: Option<SkillId>,
    breakup_source: Option<DisassemblySource>,
    breakup_item: Option<(ItemSlot, Item)>,
    submissions: [Submission; 4],
}

impl ArtisanUi {
    fn open_craft(&mut self, skill: Option<(SkillSlot, SkillId)>, offer: Option<Offer>) {
        self.craft.open(skill);
        self.offer = offer;
        self.submissions[ArtisanDialog::Craft as usize].status = None;
    }

    fn open_inscription(&mut self, slot: ItemSlot) {
        self.blank = Some(slot);
        self.buff = None;
        self.submissions[ArtisanDialog::Inscribe as usize].status = None;
    }

    fn open_disassembly(&mut self, source: DisassemblySource) {
        self.breakup_source = Some(source);
        self.breakup_item = None;
        self.submissions[ArtisanDialog::Disassemble as usize].status = None;
    }

    fn busy(&self, dialog: ArtisanDialog) -> bool {
        self.submissions[dialog as usize].pending.is_some()
    }

    fn waiting_for(&self, action: Action) -> bool {
        self.submissions[action.dialog() as usize]
            .pending
            .is_some_and(|(pending, _)| pending == action)
    }

    fn request(
        &mut self,
        connection: &GameConnection,
        action: Action,
        request: ClientMessage,
        now: Instant,
    ) {
        let submission = &mut self.submissions[action.dialog() as usize];
        if submission.pending.is_none() {
            if connection.client_message_tx.send(request).is_ok() {
                submission.pending = Some((action, now));
                if action == Action::Install {
                    self.install_settings_received = false;
                }
                submission.status = None;
            } else {
                submission.status = Some("Not connected to the game server.");
            }
        }
    }

    fn update_own_store(&mut self, store: Option<&PersonalStore>, now: Instant) {
        if store.is_none() {
            self.owns_workshop = false;
            self.confirm_offline = false;
        }
        let workshop = &mut self.submissions[ArtisanDialog::Workshop as usize];
        match workshop.pending {
            Some((Action::Install, _))
                if self.install_settings_received
                    && store.is_some_and(|store| store.title == self.draft.title) =>
            {
                self.owns_workshop = true;
                workshop.pending = None;
                workshop.status = Some("Your craft shop is open.");
            }
            Some((Action::Close, _)) if store.is_none() => {
                workshop.pending = None;
                workshop.status = Some("Your store is closed.");
            }
            Some((Action::Install | Action::Close, since))
                if now.saturating_duration_since(since) >= STORE_TIMEOUT =>
            {
                workshop.pending = None;
                workshop.status =
                    Some("The server did not confirm the store change. Check the system chat.");
            }
            _ => {}
        }
    }

    fn receive(
        &mut self,
        message: &ServerMessage,
        connection: &GameConnection,
        now: Instant,
    ) -> Option<&'static str> {
        let (action, text) = match message {
            ServerMessage::PersonalStoreSettings { craft_shop, .. } => {
                let installing = self.waiting_for(Action::Install);
                if !self.restored_draft || installing {
                    self.restored_draft = true;
                    self.install_settings_received = installing && craft_shop.is_some();
                    if let Some(settings) = craft_shop {
                        self.draft.title.clone_from(&settings.title);
                        self.draft.price = settings.price.0.to_string();
                        self.draft.offered.clone_from(&settings.skill_ids);
                    }
                }
                return None;
            }
            ServerMessage::OfflineVendingResult { result } => {
                if !self.waiting_for(Action::Offline) {
                    return None;
                }
                if *result == OfflineVendingResult::Success {
                    // Do not close the store: the server keeps it when this client leaves.
                    if connection
                        .client_message_tx
                        .send(ClientMessage::ReturnToCharacterSelect)
                        .is_ok()
                    {
                        let workshop = &mut self.submissions[ArtisanDialog::Workshop as usize];
                        workshop.pending = Some((Action::Leaving, now));
                        let text = "Offline vending accepted. Returning to character selection…";
                        workshop.status = Some(text);
                        return Some(text);
                    }
                }
                (
                    Action::Offline,
                    match result {
                        OfflineVendingResult::Success => {
                            "Offline vending accepted; return to character selection to leave."
                        }
                        OfflineVendingResult::NoStore => "Open a shop before going offline.",
                        OfflineVendingResult::ZoneNotAllowed => {
                            "Offline vending is not allowed in this zone."
                        }
                        OfflineVendingResult::Busy => {
                            "You cannot leave the shop while dead or trading."
                        }
                    },
                )
            }
            ServerMessage::InscribeBuffScrollResult { result } => (
                Action::Inscribe,
                match result {
                    InscribeBuffScrollResult::Success => "You wrote the buff on the scroll.",
                    InscribeBuffScrollResult::InvalidItem => "That is no longer a blank scroll.",
                    InscribeBuffScrollResult::InvalidSkill => {
                        "That buff cannot be written on a scroll."
                    }
                    InscribeBuffScrollResult::NotEnoughMana => "Not enough MP to write this buff.",
                    InscribeBuffScrollResult::InventoryFull => "Your inventory is full.",
                },
            ),
            ServerMessage::CraftSuccessRateReply { success_rate } => {
                if let Some((selection, _)) = self.craft.pending_rate.take() {
                    self.craft.rate = Some((selection, *success_rate));
                }
                return None;
            }
            ServerMessage::CraftMakeItem { success, .. } => {
                self.craft.rate = None;
                (
                    Action::Make,
                    if *success {
                        "Crafting successful."
                    } else {
                        "Crafting failed; materials were consumed."
                    },
                )
            }
            ServerMessage::CraftMakeItemError { error } => {
                if matches!(
                    error,
                    CraftMakeError::ShopClosed | CraftMakeError::NpcTooFarAway
                ) && self.offer.is_some()
                {
                    self.open_craft(None, None);
                }
                (Action::Make, craft_error(error))
            }
            ServerMessage::CraftDisassembleItem { result, .. } => {
                self.breakup_item = None;
                (
                    Action::Disassemble,
                    match result {
                        CraftDisassembleResult::GemRecovered => "Gem extracted.",
                        CraftDisassembleResult::GemDegraded => {
                            "Gem extracted, but it lost a grade."
                        }
                        CraftDisassembleResult::GemLost => {
                            "The gem was destroyed. The equipment is intact."
                        }
                        CraftDisassembleResult::ItemBrokenDown => "Item disassembled.",
                    },
                )
            }
            ServerMessage::CraftDisassembleItemError { error } => {
                (Action::Disassemble, craft_error(error))
            }
            _ => return None,
        };
        let submission = &mut self.submissions[action.dialog() as usize];
        if submission
            .pending
            .is_some_and(|(pending, _)| pending == action)
        {
            submission.pending = None;
        }
        submission.status = Some(text);
        Some(text)
    }
}

fn craft_error(error: &CraftMakeError) -> &'static str {
    match error {
        CraftMakeError::InvalidItem => "This item is not valid for that operation.",
        CraftMakeError::InvalidIngredients => {
            "The server refused the materials or there is not enough MP."
        }
        CraftMakeError::InventoryFull => "Your inventory is full.",
        CraftMakeError::NpcNotFound => "The crafter is no longer available.",
        CraftMakeError::NpcTooFarAway => "The crafter is too far away.",
        CraftMakeError::NotEnoughSkill => {
            "The craft skill does not meet the recipe's requirements."
        }
        CraftMakeError::NotEnoughMoney => "Not enough Zuly to pay the artisan.",
        CraftMakeError::ShopClosed => "This craft shop is closed.",
    }
}

struct View<'a> {
    conn: &'a GameConnection,
    data: &'a GameData,
    inv: &'a Inventory,
    skill_list: &'a SkillList,
    known: Vec<(SkillSlot, &'a SkillData)>,
    own_store: Option<&'a PersonalStore>,
    alive: bool,
    now: Instant,
}

pub(super) fn ui_system(
    mut egui: EguiContexts,
    (mut requests, mut events, mut store_events, mut chat): (
        EventReader<ArtisanRequest>,
        EventReader<RoseBrowserEvent>,
        EventReader<PersonalStoreEvent>,
        EventWriter<ChatboxEvent>,
    ),
    mut windows: ResMut<UiStateWindows>,
    connection: Option<Res<GameConnection>>,
    entities: Res<ClientEntityList>,
    data: Res<GameData>,
    config: Res<Config>,
    (resources, mut dnd): (Res<UiResources>, ResMut<UiStateDragAndDrop>),
    #[cfg(feature = "rmlui")] mut rml_port: Option<ResMut<RmlUiPort>>,
    player: Query<(
        &Inventory,
        &SkillList,
        &Position,
        Option<&PersonalStore>,
        Option<&Dead>,
        Option<&ClientEntityName>,
    )>,
    stores: Query<(&ClientEntity, Ref<PersonalStore>, &Position)>,
    npcs: Query<(&ClientEntity, &Position), With<Npc>>,
    mut state: Local<ArtisanUi>,
    mut products: Local<Option<Result<ProductDatabase, String>>>,
) {
    let connection = connection
        .as_deref()
        .filter(|conn| !conn.client_message_tx.is_closed());
    let player_entity = connection.and(entities.player_entity);
    if state.player != player_entity {
        for dialog in ArtisanDialog::ALL {
            *dialog.flag(&mut windows) = false;
        }
        *state = ArtisanUi {
            player: player_entity,
            ..Default::default()
        };
    }
    let current = connection
        .zip(player_entity)
        .and_then(|(conn, entity)| Some((conn, entity, player.get(entity).ok()?)));
    let Some((conn, entity, (inventory, skills, position, own_store, dead, name))) = current else {
        requests.clear();
        events.clear();
        store_events.clear();
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            panel::rml::hide_all(&mut egui, port);
        }
        return;
    };
    let now = Instant::now();
    let in_range = |other: &Position| {
        position.position.xy().distance_squared(other.position.xy()) <= STORE_RANGE.powi(2)
    };
    let npc_at = |entity| {
        let (client, other) = npcs.get(entity).ok()?;
        (valid_store_id(client.id) && entities.get(client.id) == Some(entity) && in_range(other))
            .then_some(ShopTarget {
                entity,
                id: client.id,
            })
    };
    let shop_at = |other| {
        let (client, store, other_position) = stores.get(other).ok()?;
        (other != entity && valid_store_id(client.id) && in_range(other_position)).then_some((
            ShopTarget {
                entity: other,
                id: client.id,
            },
            store,
        ))
    };
    let unchanged = |shop: ShopTarget| {
        shop_at(shop.entity).is_some_and(|(live, store)| live == shop && !store.is_changed())
    };
    if state.browse.is_some_and(|shop| !unchanged(shop)) {
        state.browse = None;
    }
    if state
        .offer
        .as_ref()
        .is_some_and(|offer| !unchanged(offer.shop))
    {
        state.open_craft(None, None);
        windows.craft_open = false;
    }
    for event in store_events.iter() {
        if let PersonalStoreEvent::OpenEntityStore(entity) = *event {
            // The ordinary personal store UI sends PersonalStoreListItems for this event.
            state.browse = shop_at(entity).map(|(shop, _)| shop);
        }
    }
    let mut raised = [false; 4];
    for RoseBrowserEvent(message) in events.iter() {
        if let ServerMessage::CraftShopInfo {
            store_entity_id,
            price,
            skill_ids,
        } = message
        {
            if let Some(shop) = state.browse.filter(|shop| shop.id == *store_entity_id) {
                state.browse = None;
                state.open_craft(
                    None,
                    Some(Offer {
                        shop,
                        price: *price,
                        skills: skill_ids.clone(),
                    }),
                );
                windows.craft_open = true;
                raised[ArtisanDialog::Craft as usize] = true;
            }
        } else if let Some(text) = state.receive(message, conn, now) {
            chat.send(ChatboxEvent::System(text.into()));
        }
    }
    state.update_own_store(own_store, now);
    let personal_store_busy =
        windows.personal_store_busy || (own_store.is_some() && !state.owns_workshop);
    if personal_store_busy {
        windows.craft_shop_open = false;
    }
    let current_blank = |slot| {
        matches!(slot, ItemSlot::Inventory(InventoryPageType::Consumables, _))
            && inventory_slot(slot)
            && inventory
                .get_item(slot)
                .is_some_and(|item| blank_scroll(&data.items, item))
    };
    for &request in requests.iter() {
        let dialog = match request {
            ArtisanRequest::Skill(slot) => {
                let Some(skill) = skill_at(slot, skills, &data) else {
                    continue;
                };
                match skill_dialog(skill) {
                    Some(ArtisanDialog::Craft) => {
                        state.open_craft(Some((slot, skill.id)), None);
                        ArtisanDialog::Craft
                    }
                    Some(ArtisanDialog::Disassemble) => {
                        state.open_disassembly(DisassemblySource::Skill(slot, skill.id));
                        ArtisanDialog::Disassemble
                    }
                    Some(ArtisanDialog::Workshop) if !personal_store_busy => {
                        ArtisanDialog::Workshop
                    }
                    Some(ArtisanDialog::Workshop) => {
                        chat.send(ChatboxEvent::System(
                            "Close your personal store first.".into(),
                        ));
                        continue;
                    }
                    _ => continue,
                }
            }
            ArtisanRequest::BlankScroll(slot) if current_blank(slot) => {
                state.open_inscription(slot);
                ArtisanDialog::Inscribe
            }
            ArtisanRequest::NpcDisassemble(entity) => {
                let Some(npc) = npc_at(entity) else { continue };
                state.open_disassembly(DisassemblySource::Npc(npc));
                ArtisanDialog::Disassemble
            }
            _ => continue,
        };
        *dialog.flag(&mut windows) = true;
        raised[dialog as usize] = true;
    }
    let same_skill = |slot, id| skill_at(slot, skills, &data).is_some_and(|skill| skill.id == id);
    windows.inscribe_scroll_open &= state.blank.is_some_and(current_blank);
    windows.craft_open &= state.offer.is_some()
        || state
            .craft
            .skill
            .is_some_and(|(slot, id)| same_skill(slot, id));
    windows.disassemble_open &= state.breakup_source.is_some_and(|source| match source {
        DisassemblySource::Skill(slot, id) => same_skill(slot, id),
        DisassemblySource::Npc(npc) => npc_at(npc.entity) == Some(npc),
    });
    if windows.menu_open
        || !ArtisanDialog::ALL
            .into_iter()
            .any(|dialog| *dialog.flag(&mut windows))
    {
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            panel::rml::hide_all(&mut egui, port);
        }
        return;
    }
    let products = (windows.craft_open || windows.disassemble_open)
        .then(|| {
            products
                .get_or_insert_with(|| {
                    load_products(config.filesystem.shared_assets()).map_err(|err| {
                        let text = format!("{err:#}");
                        log::warn!("{text}");
                        text
                    })
                })
                .as_ref()
                .ok()
        })
        .flatten();
    let view = View {
        conn,
        data: &data,
        inv: inventory,
        skill_list: skills,
        known: learned_skills(skills, &data).collect(),
        own_store,
        alive: dead.is_none(),
        now,
    };
    let shop_title = state
        .offer
        .as_ref()
        .and_then(|offer| shop_at(offer.shop.entity))
        .map(|(_, store)| store.title.clone());
    let input = panel::Inputs {
        view: &view,
        products,
        shop_title: shop_title.as_deref(),
        owner: name.map(|name| name.name.as_str()),
        resources: &resources,
        theme: config.interface.ui_theme,
    };
    for dialog in ArtisanDialog::ALL {
        if !*dialog.flag(&mut windows) {
            #[cfg(feature = "rmlui")]
            if let Some(port) = rml_port.as_deref_mut() {
                let doc = dialog.document(port);
                panel::rml::hide(doc.visible.then(|| &*egui.ctx_mut()), doc, dialog);
            }
            continue;
        }
        let ctx = egui.ctx_mut();
        let enabled = !ui_modal_open(ctx, &windows)
            && !dnd.transfer_in_progress()
            && ctx.input(|i| i.raw.focused);
        let raised = raised[dialog as usize];
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            let interactive = enabled
                && !port.native_pointer_blocked()
                && !native_ui_blocks_rml_pointer(ctx, &windows, &dnd, port);
            let doc = dialog.document(port);
            if doc.ready {
                let interaction = panel::Interaction {
                    windows: &mut windows,
                    dnd: &mut dnd,
                    enabled: interactive,
                };
                panel::rml::draw(ctx, doc, &mut state, &input, interaction, dialog, raised);
                continue;
            }
            if doc.visible {
                panel::rml::hide(Some(ctx), doc, dialog);
            }
        }
        let interaction = panel::Interaction {
            windows: &mut windows,
            dnd: &mut dnd,
            enabled,
        };
        panel::fallback::draw(ctx, &mut state, &input, interaction, dialog, raised);
    }
}

fn recipe_for<'a>(
    items: &ItemDatabase,
    products: &'a ProductDatabase,
    skill: &SkillData,
    item: ItemReference,
) -> Option<&'a ProductData> {
    let data = items.get_base_item(item)?;
    if data.craft_skill_type != skill.item_make_number
        || data.craft_skill_level > skill.level
        || !valid_make(item, &[None; PRODUCT_MAKE_SLOTS])
    {
        return None;
    }
    products.get_product(data.craft_material as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_network_irose::artisan_packets::PacketServerArtisan;

    const BLANK: ItemSlot = ItemSlot::Inventory(InventoryPageType::Consumables, 4);
    const MATERIAL: ItemSlot = ItemSlot::Inventory(InventoryPageType::Materials, 2);

    fn packet(command: u16, bytes: &[u8]) -> Packet {
        Packet::with_data(command, bytes.into())
    }

    #[test]
    fn writes_artisan_wire_vectors() {
        let write = encode_client(&ClientMessage::InscribeBuffScroll {
            item_slot: BLANK,
            skill_slot: SkillSlot(0, 2),
        })
        .unwrap();
        assert_eq!(write.command, 0x72f);
        assert_eq!(&write.data[..], &[0, 46, 0, 2]);
        assert!(matches!(
            PacketClientArtisan::try_from(&write).unwrap(),
            PacketClientArtisan::InscribeBuffScroll {
                item_slot: BLANK,
                skill_slot: SkillSlot(0, 2)
            }
        ));

        let shop = encode_client(&ClientMessage::CraftShopInstall {
            title: "Ab".into(),
            price: Money(5000),
            skill_slots: vec![SkillSlot(1, 0), SkillSlot(1, 3)],
        })
        .unwrap();
        assert_eq!(shop.command, 0x72f);
        assert_eq!(
            &shop.data[..],
            &[1, 0x88, 0x13, 0, 0, 0, 0, 0, 0, b'A', b'b', 0, 2, 30, 33]
        );
        let offline = encode_client(&ClientMessage::OfflineVendingStart).unwrap();
        assert_eq!((offline.command, &offline.data[..]), (0x72f, &[2][..]));
        assert_eq!(
            encode_client(&ClientMessage::PersonalStoreClose)
                .unwrap()
                .command,
            0x7c3
        );
        assert!(encode_client(&ClientMessage::Logout).is_none());
    }

    #[test]
    fn rejects_request_fields_that_would_truncate_alias_or_panic() {
        let install = |title: &str, price, skill_slots| {
            encode_client(&ClientMessage::CraftShopInstall {
                title: title.into(),
                price: Money(price),
                skill_slots,
            })
        };
        assert!(install("atelier", MAX_PRICE, vec![SkillSlot(1, 0)]).is_some());
        assert!(install("atelier", 1, vec![SkillSlot(1, 0)]).is_some());
        for price in [i64::MIN, 0, MAX_PRICE + 1, i64::MAX] {
            assert!(install("atelier", price, vec![SkillSlot(1, 0)]).is_none());
        }
        assert!(install("a\0b", 1, vec![SkillSlot(1, 0)]).is_none());
        assert!(install(&"🌹".repeat(21), 1, vec![SkillSlot(1, 0)]).is_none());
        assert!(install("atelier", 1, vec![]).is_none());
        assert!(install("atelier", 1, vec![SkillSlot(1, 0); 256]).is_none());
        assert!(install("atelier", 1, vec![SkillSlot(0, SKILL_PAGE_SIZE)]).is_none());
        assert!(install("atelier", 1, vec![SkillSlot(usize::MAX, 0)]).is_none());
        for item_slot in [
            ItemSlot::Inventory(InventoryPageType::ItemMall, 0),
            ItemSlot::Inventory(InventoryPageType::Consumables, INVENTORY_PAGE_SIZE),
            MATERIAL,
        ] {
            assert!(encode_client(&ClientMessage::InscribeBuffScroll {
                item_slot,
                skill_slot: SkillSlot(0, 0)
            })
            .is_none());
        }
    }

    #[test]
    fn reads_all_inscription_and_offline_results() {
        use InscribeBuffScrollResult as Write;
        for (code, result) in [
            Write::Success,
            Write::InvalidItem,
            Write::InvalidSkill,
            Write::NotEnoughMana,
            Write::InventoryFull,
        ]
        .into_iter()
        .enumerate()
        {
            let msg = decode_server(&packet(0x72f, &[0, code as u8]))
                .unwrap()
                .unwrap();
            assert!(is_message(&msg));
            assert!(
                matches!(msg, ServerMessage::InscribeBuffScrollResult { result: got } if got == result)
            );
        }
        use OfflineVendingResult as Offline;
        for (code, result) in [
            Offline::Success,
            Offline::NoStore,
            Offline::ZoneNotAllowed,
            Offline::Busy,
        ]
        .into_iter()
        .enumerate()
        {
            let msg = decode_server(&packet(0x72f, &[2, code as u8]))
                .unwrap()
                .unwrap();
            assert!(is_message(&msg));
            assert!(
                matches!(msg, ServerMessage::OfflineVendingResult { result: got } if got == result)
            );
        }
    }

    #[test]
    fn reads_exact_prices_offers_and_saved_settings() {
        let skills = [SkillId::new(2435).unwrap(), SkillId::new(2611).unwrap()];
        let info = [1, 7, 0, 0x88, 0x13, 0, 0, 0, 0, 0, 0, 2, 0x83, 9, 0x33, 10];
        assert!(matches!(decode_server(&packet(0x72f, &info)).unwrap(),
            Some(ServerMessage::CraftShopInfo { store_entity_id: ClientEntityId(7), price: Money(5000), skill_ids }) if skill_ids == skills));

        let craft_shop = CraftShopSettings {
            title: "Établi".into(),
            price: Money((1 << 53) + 1),
            skill_ids: skills.into(),
        };
        let sell_items = [(MATERIAL, u32::MAX, Money(u32::MAX as i64))];
        let pkt = Packet::from(&PacketServerArtisan::StoreSettings {
            title: "Boutique",
            sell_items: &sell_items,
            craft_shop: Some(&craft_shop),
        });
        assert!(matches!(decode_server(&pkt).unwrap(),
            Some(ServerMessage::PersonalStoreSettings { title, sell_items: got, craft_shop: Some(shop) })
            if title == "Boutique" && got == sell_items && shop.title == craft_shop.title
                && shop.price == craft_shop.price && shop.skill_ids == skills));
        assert!(
            matches!(decode_server(&packet(0x72f, &[3, 0, 0, 0])).unwrap(),
            Some(ServerMessage::PersonalStoreSettings { title, sell_items, craft_shop: None })
            if title.is_empty() && sell_items.is_empty())
        );

        for prefix in 0..pkt.data.len() {
            assert!(
                decode_server(&packet(0x72f, &pkt.data[..prefix])).is_err(),
                "prefix {prefix}"
            );
        }
    }

    #[test]
    fn rejects_bad_artisan_payloads_but_ignores_unrelated_opcodes() {
        for malformed in [
            &[][..],
            &[4],
            &[0, 5],
            &[2, 4],
            &[2, 0, 0],
            &[3, 0, 0, 2],
            &[3, 0xff, 0, 0, 0],
            &[3, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &[1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0],
            &[1, 7, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0],
            &[1, 7, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0],
        ] {
            assert!(
                decode_server(&packet(0x72f, malformed)).is_err(),
                "{malformed:?}"
            );
        }
        assert!(decode_server(&packet(0x712, &[0])).unwrap().is_none());
        assert!(decode_server(&packet(0x7bc, &[2])).unwrap().is_none());
        assert!(decode_server(&packet(0x706, &[101])).is_err());
    }

    #[test]
    fn uses_normal_craft_packets_with_the_fifth_slot_and_preserves_deltas() {
        let shop = ShopTarget {
            id: ClientEntityId(7),
            entity: Entity::from_raw(1),
        };
        let mut materials = [None; PRODUCT_MAKE_SLOTS];
        materials[4] = Some(Staged {
            slot: MATERIAL,
            item: ItemReference::material(7005),
        });
        let selection = CraftSelection {
            shop: Some(shop),
            skill: SkillId::new(2435).unwrap(),
            item: ItemReference::weapon(300),
            materials,
        };
        for (preview, command, subtype) in [(false, 0x7bc, 8), (true, 0x705, 3)] {
            let request = selection.request(None, preview).unwrap();
            let pkt = encode_client(&request).unwrap();
            assert_eq!(pkt.command, command);
            assert_eq!(&pkt.data[..], &[subtype, 7, 0, 8, 0x2c, 1, 0, 0, 0, 0, 74]);
        }
        let items = vec![(MATERIAL, None)];
        let failed_roll = Packet::from(&PacketServerCraftItem::MakeSuccess {
            success: false,
            items: items.clone(),
        });
        let message = decode_server(&failed_roll).unwrap().unwrap();
        assert!(is_message(&message));
        assert!(
            matches!(message, ServerMessage::CraftMakeItem { success: false, update_items, money: None } if update_items == items)
        );
        let breakup = Packet::from(&PacketServerCraftItem::DisassembleSuccess {
            result: CraftDisassembleResult::ItemBrokenDown,
            items: items.clone(),
            money: Some(Money(450_000)),
        });
        assert!(
            matches!(decode_server(&breakup).unwrap(), Some(ServerMessage::CraftDisassembleItem {
            result: CraftDisassembleResult::ItemBrokenDown, update_items, money: Some(Money(450_000)),
        }) if update_items == items)
        );
        assert!(matches!(
            decode_server(&packet(0x706, &[0xff])).unwrap(),
            Some(ServerMessage::CraftSuccessRateReply { success_rate: None })
        ));
        let hp_mp = Packet::from(&PacketServerUpdateHpMp {
            hp: 100,
            mp: 7,
            recovery_tick_hp: 0,
            recovery_tick_mp: 0,
            force_update: true,
        });
        let message = decode_server(&hp_mp).unwrap().unwrap();
        assert!(!is_message(&message));
        assert!(matches!(
            message,
            ServerMessage::UpdateHpMp {
                mana_points: ManaPoints { mp: 7 },
                ..
            }
        ));
    }

    #[test]
    fn products_keep_the_raw_class_and_dungeon_component_without_inventing_slots() {
        let catalyst = ItemReference::material(2);
        let dungeon = ItemReference::material(7010);
        let mut product = ProductData {
            raw_material: Some((ItemClass::Metal, 11)),
            ingredients: [
                (catalyst, 5),
                (ItemReference::material(3), 2),
                (ItemReference::material(4), 4),
            ]
            .into_iter()
            .collect(),
            dungeon_ingredient: Some((dungeon, 1)),
        };
        let entries = requirements(&product).unwrap();
        assert_eq!(entries.len(), PRODUCT_MAKE_SLOTS);
        assert!(matches!(
            entries[0],
            (Material::Class(ItemClass::Metal), 11)
        ));
        assert!(matches!(entries[1], (Material::Item(item), 5) if item == catalyst));
        assert!(matches!(entries[4], (Material::Item(item), 1) if item == dungeon));
        product.ingredients.push((catalyst, 1));
        assert!(requirements(&product).is_none());
        product.raw_material = None;
        product.dungeon_ingredient = Some((dungeon, 0));
        assert!(requirements(&product).is_none());
    }

    #[test]
    fn loads_products_from_loose_and_packed_catalogs() {
        use crate::rosebrowser_features::test_pack;
        use std::path::Path;

        let content =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../rose-offline/rose-data-json/content");
        let vfs = test_pack::vfs(&[(
            "ROSEPORTAL/CATALOGS/SHARED/products.json",
            include_bytes!("../../../rose-offline/rose-data-json/content/products.json"),
        )]);
        for assets in [
            AssetDirectory::Loose(&content),
            AssetDirectory::Packed(&vfs, crate::asset_source::SHARED_CATALOGS_PREFIX),
        ] {
            let products = load_products(assets).unwrap();
            assert!(products.iter().any(|(_, product)| {
                product.dungeon_ingredient.is_some()
                    && requirements(product)
                        .is_some_and(|requirements| requirements.len() == PRODUCT_MAKE_SLOTS)
            }));
        }
    }

    #[test]
    fn inscription_inventory_packet_is_left_to_the_regular_game_client() {
        use rose_data::StackableItem;
        use rose_network_irose::game_server_packets::PacketServerUpdateInventory;

        let scroll = StackableItem::new(ItemReference::consumable(7101), 1).unwrap();
        let items = vec![(BLANK, Some(Item::Stackable(scroll)))];
        let update = Packet::from(&PacketServerUpdateInventory {
            items: items.clone(),
            with_money: None,
        });
        assert!(decode_server(&update).unwrap().is_none());
        let PacketServerUpdateInventory {
            items: decoded,
            with_money,
        } = (&update).try_into().unwrap();
        assert_eq!(decoded, items);
        assert!(!is_message(&ServerMessage::UpdateInventory {
            items: decoded,
            money: with_money
        }));
    }

    fn connection() -> (
        GameConnection,
        tokio::sync::mpsc::UnboundedReceiver<ClientMessage>,
    ) {
        let (client_message_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (
            GameConnection {
                client_message_tx,
                server_message_rx: crossbeam_channel::unbounded().1,
            },
            rx,
        )
    }

    #[test]
    fn craft_rate_follows_the_latest_staged_selection_without_blocking_on_unavailable() {
        let (conn, mut rx) = connection();
        let mut ui = ArtisanUi::default();
        let now = Instant::now();
        let skill_slot = Some(SkillSlot(1, 1));
        let empty = CraftSelection {
            shop: None,
            skill: SkillId::new(2435).unwrap(),
            item: ItemReference::weapon(300),
            materials: [None; PRODUCT_MAKE_SLOTS],
        };
        let mut staged = empty;
        staged.materials[0] = Some(Staged {
            slot: MATERIAL,
            item: ItemReference::material(7),
        });

        ui.craft.request_rate(empty, skill_slot, &conn, now);
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientMessage::CraftSkillSuccessRateRequest { ingredients, .. }
                if ingredients == [None; PRODUCT_MAKE_SLOTS]
        ));
        ui.craft.request_rate(staged, skill_slot, &conn, now);
        assert!(rx.try_recv().is_err());
        assert_eq!(ui.craft.rate_label(staged, now), "Success: …");
        let later = now + CRAFT_PREVIEW_TIMEOUT;
        assert_eq!(ui.craft.rate_label(staged, later), "Success: unavailable");

        ui.receive(
            &ServerMessage::CraftSuccessRateReply {
                success_rate: Some(1),
            },
            &conn,
            later,
        );
        assert_ne!(ui.craft.rate_label(staged, later), "Success: 1%");
        ui.craft.request_rate(staged, skill_slot, &conn, later);
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientMessage::CraftSkillSuccessRateRequest { ingredients, .. }
                if ingredients[0] == Some(MATERIAL)
        ));
        ui.receive(
            &ServerMessage::CraftSuccessRateReply {
                success_rate: Some(67),
            },
            &conn,
            later,
        );
        assert_eq!(ui.craft.rate_label(staged, later), "Success: 67%");

        ui.craft.request_rate(empty, skill_slot, &conn, later);
        rx.try_recv().unwrap();
        ui.receive(
            &ServerMessage::CraftSuccessRateReply { success_rate: None },
            &conn,
            later,
        );
        assert_eq!(ui.craft.rate_label(empty, later), "Success: unavailable");
        ui.craft.request_rate(empty, skill_slot, &conn, later);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn inscription_stays_pending_until_its_own_result() {
        let (conn, mut rx) = connection();
        let mut ui = ArtisanUi::default();
        let now = Instant::now();
        let write = || ClientMessage::InscribeBuffScroll {
            item_slot: BLANK,
            skill_slot: SkillSlot(1, 1),
        };
        ui.request(&conn, Action::Inscribe, write(), now);
        ui.request(&conn, Action::Inscribe, write(), now);
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientMessage::InscribeBuffScroll {
                item_slot: BLANK,
                skill_slot: SkillSlot(1, 1)
            }
        ));
        assert!(rx.try_recv().is_err());
        ui.request(
            &conn,
            Action::Make,
            ClientMessage::CraftSkillMakeItem {
                skill_slot: SkillSlot(1, 2),
                item: ItemReference::weapon(300),
                ingredients: [Some(MATERIAL), None, None, None, None],
            },
            now,
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientMessage::CraftSkillMakeItem { .. }
        ));
        assert!(ui.waiting_for(Action::Inscribe) && ui.waiting_for(Action::Make));
        ui.receive(
            &ServerMessage::CraftMakeItemError {
                error: CraftMakeError::InvalidIngredients,
            },
            &conn,
            now,
        );
        assert!(ui.waiting_for(Action::Inscribe));
        assert!(!ui.busy(ArtisanDialog::Craft));
        ui.receive(
            &ServerMessage::InscribeBuffScrollResult {
                result: InscribeBuffScrollResult::InventoryFull,
            },
            &conn,
            now,
        );
        assert!(!ui.busy(ArtisanDialog::Inscribe));
        assert_eq!(
            ui.submissions[ArtisanDialog::Inscribe as usize].status,
            Some("Your inventory is full.")
        );
    }

    #[test]
    fn saved_settings_do_not_open_a_store_without_live_confirmation() {
        let (conn, mut rx) = connection();
        let mut ui = ArtisanUi::default();
        let now = Instant::now();
        let price = Money(5000);
        let skill = SkillId::new(2435).unwrap();
        ui.request(
            &conn,
            Action::Install,
            ClientMessage::CraftShopInstall {
                title: "Ab".into(),
                price,
                skill_slots: vec![SkillSlot(1, 0)],
            },
            now,
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientMessage::CraftShopInstall { .. }
        ));
        ui.receive(
            &ServerMessage::PersonalStoreSettings {
                title: String::new(),
                sell_items: Vec::new(),
                craft_shop: Some(CraftShopSettings {
                    title: "Ab".into(),
                    price,
                    skill_ids: vec![skill],
                }),
            },
            &conn,
            now,
        );
        ui.update_own_store(None, now);
        assert!(ui.waiting_for(Action::Install));
        assert!(!ui.owns_workshop);
        let store = PersonalStore::new("Ab".into(), 0);
        ui.update_own_store(Some(&store), now);
        assert!(ui.owns_workshop);
        assert!(!ui.busy(ArtisanDialog::Workshop));
        assert_eq!(ui.draft.price, "5000");
        ui.update_own_store(None, now);
        assert!(!ui.owns_workshop);
    }

    #[test]
    fn offline_leaves_only_after_confirmation_without_closing_the_shop() {
        let (conn, mut rx) = connection();
        let mut ui = ArtisanUi::default();
        let now = Instant::now();
        let reply = |result| ServerMessage::OfflineVendingResult { result };
        ui.receive(&reply(OfflineVendingResult::Success), &conn, now);
        assert!(rx.try_recv().is_err());
        for result in [
            OfflineVendingResult::ZoneNotAllowed,
            OfflineVendingResult::Success,
        ] {
            ui.request(
                &conn,
                Action::Offline,
                ClientMessage::OfflineVendingStart,
                now,
            );
            assert!(matches!(
                rx.try_recv().unwrap(),
                ClientMessage::OfflineVendingStart
            ));
            ui.receive(&reply(result), &conn, now);
            if result == OfflineVendingResult::Success {
                assert!(matches!(
                    rx.try_recv().unwrap(),
                    ClientMessage::ReturnToCharacterSelect
                ));
                assert!(ui.waiting_for(Action::Leaving));
            } else {
                assert!(!ui.busy(ArtisanDialog::Workshop));
            }
            assert!(rx.try_recv().is_err());
        }
    }
}
