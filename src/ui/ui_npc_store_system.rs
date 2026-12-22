use std::{collections::HashMap, hash::Hash};

use bevy::{
    math::Vec3Swizzles,
    prelude::{Entity, EventReader, Local, Query, Res, ResMut, With},
};
use bevy_egui::{egui, EguiContexts};
use rose_data::{AbilityType, Item, ItemDatabase, NpcData, NpcId, MAX_STACKABLE_ITEM_QUANTITY};
use rose_data_irose::{encode_item_class, encode_item_type};
use rose_game_common::{
    components::{AbilityValues, Inventory, InventoryPageType, ItemSlot, Npc, UnionMembership},
    messages::{
        client::{ClientMessage, NpcStoreBuyItem, NpcStoreBuyPriceQuery},
        server::ServerMessage,
        ClientEntityId,
    },
};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

use crate::{
    components::{PlayerCharacter, Position},
    events::NpcStoreEvent,
    resources::{ClientEntityList, GameConnection, GameData, UiResources, UiSpriteSheetType},
    rosebrowser_features::RoseBrowserEvent,
    ui::{
        rose_style::{button, panel},
        tooltips::{PlayerTooltipQuery, PlayerTooltipQueryItem},
        ui_add_item_tooltip, DragAndDropId, DragAndDropSlot, UiStateDragAndDrop, UiStateWindows,
    },
};

use super::{
    ui_drag_and_drop_system::{plain_slot_gesture, ui_modal_open},
    ui_inventory_system::InventoryTransfer,
};

#[cfg(feature = "rmlui")]
use crate::{rmlui::RmlUiPort, ui::native_ui_blocks_rml_pointer};

#[cfg(feature = "rmlui")]
mod rml;

const CART_SLOTS: usize = 12;
const CART_COLUMNS: usize = 6;
const STOCK_COLUMNS: usize = 8;
const SLOT_SIZE: [f32; 2] = [40.0, 40.0];
// Replies have a one-byte count and ten bytes per entry, under the 11-bit packet size.
const BUY_QUOTES_PER_PACKET: usize = 192;

type BuySlot = (usize, usize);
type SellSnapshot = Vec<(ItemSlot, Item)>;
type SellQuoteKey = (u64, i32, SellSnapshot);
type Prices<S> = HashMap<S, i64>;

// The price replies carry neither a request id nor an NPC id. Finish draining one
// batch before sending another of the same kind; only show prices for its exact key.
struct Quotes<K, S> {
    key: Option<K>,
    waiting: usize,
    prices: Prices<S>,
}

impl<K, S> Default for Quotes<K, S> {
    fn default() -> Self {
        Self {
            key: None,
            waiting: 0,
            prices: HashMap::new(),
        }
    }
}

impl<K: PartialEq, S: Eq + Hash> Quotes<K, S> {
    fn can_request(&self, key: &K) -> bool {
        self.waiting == 0 && self.key.as_ref() != Some(key)
    }

    fn begin(&mut self, key: K, waiting: usize) {
        self.key = Some(key);
        self.waiting = waiting;
        self.prices.clear();
    }

    fn receive(&mut self, prices: impl IntoIterator<Item = (S, i64)>) {
        if self.waiting > 0 {
            self.waiting -= 1;
            self.prices
                .extend(prices.into_iter().filter(|(_, price)| *price >= 0));
        }
    }

    fn get(&self, key: &K) -> Option<&Prices<S>> {
        (self.key.as_ref() == Some(key)).then_some(&self.prices)
    }

    fn complete(&self, key: &K) -> Option<&Prices<S>> {
        self.get(key).filter(|_| self.waiting == 0)
    }

    fn invalidate(&mut self) {
        // Untagged replies for an outstanding request must still be drained.
        self.key = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SellShortcutKind {
    Cart,
    Direct,
}

#[derive(Clone)]
pub(super) struct SellShortcut {
    kind: SellShortcutKind,
    slot: ItemSlot,
    item: Item,
}

impl SellShortcut {
    pub(super) fn from_click(
        response: &egui::Response,
        slot: ItemSlot,
        item: &Item,
    ) -> Option<Self> {
        if !response.clicked_by(egui::PointerButton::Primary) {
            return None;
        }
        let kind = response.ctx.input(|input| {
            if !input.raw.focused {
                return None;
            }
            let modifiers = input.events.iter().rev().find_map(|event| match event {
                egui::Event::PointerButton {
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers,
                    ..
                } => Some(*modifiers),
                _ => None,
            })?;
            // Reject Ctrl+Alt (including AltGr) and Command combinations.
            match (modifiers.ctrl, modifiers.alt, modifiers.mac_cmd) {
                (true, false, false) => Some(SellShortcutKind::Cart),
                (false, true, false) => Some(SellShortcutKind::Direct),
                _ => None,
            }
        })?;
        Some(Self {
            kind,
            slot,
            item: item.clone(),
        })
    }

    pub(super) fn max_amount(&self, inventory: &Inventory) -> Option<usize> {
        inventory
            .get_item(self.slot)
            .filter(|item| *item == &self.item)
            .map(|item| item.get_quantity() as usize)
            .filter(|&quantity| quantity > 0)
    }

    pub(super) fn item_name<'a>(&self, items: &'a ItemDatabase) -> &'a str {
        items
            .get_base_item(self.item.get_item_reference())
            .map_or("Item", |data| data.name.as_str())
    }

    pub(super) fn title(&self) -> &'static str {
        match self.kind {
            SellShortcutKind::Cart => "Add to sell cart",
            SellShortcutKind::Direct => "Sell items now",
        }
    }
}

pub(super) enum SellShortcutRequest {
    Click(SellShortcut),
    Confirm(SellShortcut, usize),
}

impl SellShortcutRequest {
    pub(super) fn full_stack(slot: ItemSlot, item: &Item) -> Self {
        Self::Confirm(
            SellShortcut {
                kind: SellShortcutKind::Direct,
                slot,
                item: item.clone(),
            },
            item.get_quantity() as usize,
        )
    }
}

struct StoreTab {
    name: &'static str,
    items: Vec<(usize, Item)>,
}

impl StoreTab {
    fn label(&self, index: usize) -> String {
        if self.name.is_empty() {
            format!("Tab {}", index + 1)
        } else {
            self.name.to_owned()
        }
    }
}

struct PendingSellItem {
    slot: ItemSlot,
    item: Item,
    quantity: usize,
}

struct DirectSale {
    entry: PendingSellItem,
    submitted: bool,
}

struct Store {
    entity: Entity,
    client_entity_id: ClientEntityId,
    npc_id: NpcId,
    union_index: Option<usize>,
    tab: usize,
    tabs: [Option<StoreTab>; 4],
    buy_list: [Option<NpcStoreBuyItem>; CART_SLOTS],
    sell_list: [Option<PendingSellItem>; CART_SLOTS],
    direct_sale: Option<DirectSale>,
    sell_notice: Option<&'static str>,
}

impl Store {
    fn new(
        entity: Entity,
        client_entity_id: ClientEntityId,
        npc: &NpcData,
        game_data: &GameData,
    ) -> Option<Self> {
        let tabs = npc.store_tabs.map(|id| {
            let data = game_data.npcs.get_store_tab(id?)?;
            let mut items: Vec<_> = data
                .items
                .iter()
                .filter_map(|(&slot, &reference)| {
                    let slot = usize::from(u8::try_from(slot).ok()?);
                    let data = game_data.items.get_base_item(reference)?;
                    let level =
                        data.equip_ability_requirement
                            .iter()
                            .find_map(|&(ability, value)| {
                                (ability == AbilityType::Level).then_some(value)
                            });
                    // Match the catalogue's display order without changing its wire coordinates.
                    let sort_key = (
                        encode_item_type(reference.item_type).unwrap_or(0),
                        encode_item_class(data.class).unwrap_or(0),
                        level.unwrap_or(0),
                        data.quality,
                        data.rare_type,
                        data.base_price,
                        slot,
                    );
                    Some((sort_key, (slot, Item::from_item_data(data, 1)?)))
                })
                .collect();
            items.sort_unstable_by_key(|(key, _)| *key);
            (!items.is_empty()).then(|| StoreTab {
                name: data.name,
                items: items.into_iter().map(|(_, item)| item).collect(),
            })
        });
        let tab = tabs.iter().position(Option::is_some)?;
        Some(Self {
            entity,
            client_entity_id,
            npc_id: npc.id,
            union_index: npc
                .store_union_number
                .map(|number| number.get())
                .filter(|number| (1..=10).contains(number))
                .map(|number| number - 1),
            tab,
            tabs,
            buy_list: Default::default(),
            sell_list: Default::default(),
            direct_sale: None,
            sell_notice: None,
        })
    }

    fn buy_item(
        &self,
        (tab_index, item_index): BuySlot,
        quantity: usize,
    ) -> Option<NpcStoreBuyItem> {
        let item = stock_item(&self.tabs, (tab_index, item_index))?;
        (quantity > 0).then(|| NpcStoreBuyItem {
            tab_index,
            item_index,
            quantity: quantity.min(buy_limit(item)),
        })
    }

    fn stage_buy(&mut self, key: BuySlot, quantity: usize) {
        if let Some(entry) = self.buy_item(key, quantity) {
            if let Some(slot) = self.buy_list.iter_mut().find(|slot| slot.is_none()) {
                *slot = Some(entry);
            }
        }
    }

    fn eligible_sell_item<'a>(
        &self,
        slot: ItemSlot,
        inventory: &'a Inventory,
        items: &ItemDatabase,
    ) -> Option<&'a Item> {
        if !matches!(slot, ItemSlot::Inventory(page, _) if page != InventoryPageType::ItemMall)
            || self
                .direct_sale
                .as_ref()
                .is_some_and(|sale| sale.entry.slot == slot)
            || self
                .sell_list
                .iter()
                .flatten()
                .any(|entry| entry.slot == slot)
        {
            return None;
        }
        inventory.get_item(slot).filter(|item| {
            item.get_quantity() > 0
                && items
                    .get_use_restriction(item.get_item_reference())
                    .can_sell()
        })
    }

    fn apply_sell_shortcut(
        &mut self,
        request: SellShortcutRequest,
        inventory: &Inventory,
        items: &ItemDatabase,
    ) -> Option<SellShortcut> {
        let (shortcut, quantity) = match request {
            SellShortcutRequest::Click(shortcut) => (shortcut, None),
            SellShortcutRequest::Confirm(shortcut, quantity) => (shortcut, Some(quantity)),
        };
        self.sell_notice = None;
        let Some(item) = self
            .eligible_sell_item(shortcut.slot, inventory, items)
            .filter(|item| *item == &shortcut.item)
        else {
            self.sell_notice = Some("This item cannot be sold or is already in the sell cart.");
            return None;
        };
        let target = match shortcut.kind {
            SellShortcutKind::Cart => match self.sell_list.iter().position(Option::is_none) {
                Some(index) => Some(index),
                None => {
                    self.sell_notice = Some("The sell cart is full.");
                    return None;
                }
            },
            SellShortcutKind::Direct if self.direct_sale.is_some() => return None,
            SellShortcutKind::Direct => None,
        };
        let max = item.get_quantity() as usize;
        let quantity = match quantity {
            Some(quantity) => quantity.clamp(1, max),
            None if max > 1 => return Some(shortcut),
            None => 1,
        };
        let entry = PendingSellItem {
            slot: shortcut.slot,
            item: shortcut.item,
            quantity,
        };
        if let Some(index) = target {
            self.sell_list[index] = Some(entry);
        } else {
            self.direct_sale = Some(DirectSale {
                entry,
                submitted: false,
            });
        }
        None
    }

    fn submit_direct_sale(
        &mut self,
        prices: Option<&Prices<ItemSlot>>,
        sender: &UnboundedSender<ClientMessage>,
    ) -> bool {
        let (Some(prices), Some(sale)) = (
            prices,
            self.direct_sale.as_mut().filter(|sale| !sale.submitted),
        ) else {
            return false;
        };
        let entry = &sale.entry;
        if prices
            .get(&entry.slot)
            .and_then(|price| sell_unit_price(*price, &entry.item))
            .is_none()
        {
            self.direct_sale = None;
            self.sell_notice = Some("The server did not quote a sell price for this item.");
            return false;
        }
        let sent = sender
            .send(ClientMessage::NpcStoreTransaction {
                npc_entity_id: self.client_entity_id,
                buy_items: Vec::new(),
                sell_items: vec![(entry.slot, entry.quantity)],
            })
            .is_ok();
        sale.submitted = sent;
        sent
    }

    fn refresh_sell_list(&mut self, inventory: &Inventory) {
        for entry in &mut self.sell_list {
            let Some(staged) = entry.as_mut() else {
                continue;
            };
            if let Some(item) = inventory
                .get_item(staged.slot)
                .filter(|item| item.get_quantity() > 0 && item.is_same_item(&staged.item))
            {
                staged.quantity = staged.quantity.min(item.get_quantity() as usize);
                staged.item = item.clone();
            } else {
                *entry = None;
            }
        }
        if let Some(sale) = self
            .direct_sale
            .as_ref()
            .filter(|sale| inventory.get_item(sale.entry.slot) != Some(&sale.entry.item))
        {
            if !sale.submitted {
                self.sell_notice = Some("The item changed before it could be sold.");
            }
            self.direct_sale = None;
        }
    }

    fn sell_snapshot(&self) -> SellSnapshot {
        self.sell_list
            .iter()
            .flatten()
            .chain(
                self.direct_sale
                    .iter()
                    .filter(|sale| !sale.submitted)
                    .map(|sale| &sale.entry),
            )
            .map(|entry| (entry.slot, entry.item.clone()))
            .collect()
    }

    fn buy_queries(&self) -> Vec<NpcStoreBuyPriceQuery> {
        self.tabs
            .iter()
            .enumerate()
            .flat_map(|(tab_index, tab)| {
                tab.iter().flat_map(move |tab| {
                    tab.items
                        .iter()
                        .map(move |(item_index, _)| NpcStoreBuyPriceQuery {
                            tab_index,
                            item_index: *item_index,
                        })
                })
            })
            .collect()
    }
}

fn stock_item(tabs: &[Option<StoreTab>; 4], (tab, slot): BuySlot) -> Option<&Item> {
    tabs.get(tab)?
        .as_ref()?
        .items
        .iter()
        .find_map(|(index, item)| (*index == slot).then_some(item))
}

fn buy_limit(item: &Item) -> usize {
    if item.is_stackable_item() {
        MAX_STACKABLE_ITEM_QUANTITY as usize
    } else {
        1
    }
}

fn sell_unit_price(stack_price: i64, item: &Item) -> Option<i64> {
    // The server quotes the entire live stack: unit price times its quantity.
    let stack_quantity = i64::from(item.get_quantity());
    (stack_price.checked_rem(stack_quantity)? == 0).then(|| stack_price / stack_quantity)
}

fn buy_total(entries: &[Option<NpcStoreBuyItem>], prices: Option<&Prices<BuySlot>>) -> Option<i64> {
    entries.iter().flatten().try_fold(0i64, |total, entry| {
        let price = prices?.get(&(entry.tab_index, entry.item_index))?;
        total.checked_add(price.checked_mul(entry.quantity as i64)?)
    })
}

fn sell_total(
    entries: &[Option<PendingSellItem>],
    prices: Option<&Prices<ItemSlot>>,
) -> Option<i64> {
    entries.iter().flatten().try_fold(0i64, |total, entry| {
        let unit_price = sell_unit_price(*prices?.get(&entry.slot)?, &entry.item)?;
        total.checked_add(unit_price.checked_mul(entry.quantity as i64)?)
    })
}

#[derive(Default)]
pub struct UiNpcStoreState {
    connection: Option<WeakUnboundedSender<ClientMessage>>,
    generation: u64,
    store: Option<Store>,
    buy_quotes: Quotes<(u64, i32), BuySlot>,
    sell_quotes: Quotes<SellQuoteKey, ItemSlot>,
    #[cfg(feature = "rmlui")]
    rml: rml::Presentation,
}

impl UiNpcStoreState {
    fn close(&mut self, dnd: &mut UiStateDragAndDrop) {
        self.store = None;
        dnd.npc_store_open = false;
        dnd.npc_sell_request = None;
        if dnd
            .inventory_transfer
            .as_ref()
            .is_some_and(InventoryTransfer::is_npc_sale)
        {
            dnd.inventory_transfer = None;
        }
        if matches!(
            dnd.dragged_item,
            Some(
                DragAndDropId::NpcStore(..)
                    | DragAndDropId::NpcStoreBuyList(_)
                    | DragAndDropId::NpcStoreSellList(_)
            )
        ) {
            dnd.dragged_item = None;
        }
    }

    fn set_connection(
        &mut self,
        sender: Option<&UnboundedSender<ClientMessage>>,
        dnd: &mut UiStateDragAndDrop,
    ) {
        let same = match (&self.connection, sender) {
            (Some(old), Some(new)) => old.upgrade().is_some_and(|old| old.same_channel(new)),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.close(dnd);
            *self = Self {
                connection: sender.map(UnboundedSender::downgrade),
                ..Default::default()
            };
        }
    }
}

#[derive(Clone, Copy)]
enum CartAction {
    Buy,
    ClearBuy,
    Sell,
    ClearSell,
}

struct CartStatus {
    total: Option<i64>,
    count: usize,
    can_submit: bool,
}

struct TradeView<'a> {
    generation: u64,
    sell_rate: i32,
    buy_currency: &'static str,
    balance: Option<i64>,
    can_trade: bool,
    buy_prices: Option<&'a Prices<BuySlot>>,
    sell_quotes: &'a Quotes<SellQuoteKey, ItemSlot>,
}

impl TradeView<'_> {
    fn sell_prices(&self, store: &Store) -> Option<&Prices<ItemSlot>> {
        self.sell_quotes
            .get(&(self.generation, self.sell_rate, store.sell_snapshot()))
    }

    fn buy_status(&self, store: &Store) -> CartStatus {
        let total = buy_total(&store.buy_list, self.buy_prices);
        let count = store.buy_list.iter().flatten().count();
        let can_afford =
            total.is_some_and(|cost| self.balance.map_or(true, |balance| balance >= cost));
        CartStatus {
            total,
            count,
            can_submit: count > 0 && self.can_trade && can_afford && store.direct_sale.is_none(),
        }
    }

    fn sell_status(&self, store: &Store) -> CartStatus {
        let total = sell_total(&store.sell_list, self.sell_prices(store));
        let count = store.sell_list.iter().flatten().count();
        CartStatus {
            total,
            count,
            can_submit: count > 0
                && self.can_trade
                && total.is_some()
                && store.direct_sale.is_none(),
        }
    }

    /// Returns whether a sale was sent and the inventory quotes must be invalidated.
    fn apply(
        &self,
        store: &mut Store,
        action: CartAction,
        sender: &UnboundedSender<ClientMessage>,
    ) -> bool {
        match action {
            CartAction::Buy if self.buy_status(store).can_submit => {
                let request = ClientMessage::NpcStoreTransaction {
                    npc_entity_id: store.client_entity_id,
                    buy_items: store.buy_list.iter().flatten().cloned().collect(),
                    sell_items: Vec::new(),
                };
                if sender.send(request).is_ok() {
                    store.buy_list.fill(None);
                }
            }
            CartAction::Sell if self.sell_status(store).can_submit => {
                let request = ClientMessage::NpcStoreTransaction {
                    npc_entity_id: store.client_entity_id,
                    buy_items: Vec::new(),
                    sell_items: store
                        .sell_list
                        .iter()
                        .flatten()
                        .map(|entry| (entry.slot, entry.quantity))
                        .collect(),
                };
                if sender.send(request).is_ok() {
                    store.sell_list.fill_with(|| None);
                    return true;
                }
            }
            CartAction::ClearBuy => store.buy_list.fill(None),
            CartAction::ClearSell => store.sell_list.fill_with(|| None),
            _ => {}
        }
        false
    }
}

fn sale_status(store: &Store) -> Option<&'static str> {
    match &store.direct_sale {
        Some(sale) if sale.submitted => Some("Selling…"),
        Some(_) => Some("Checking sell price…"),
        None => store.sell_notice,
    }
}

fn quantity_widget(quantity: &mut usize, max: usize) -> egui::DragValue<'_> {
    egui::DragValue::new(quantity).clamp_range(1..=max)
}

enum SlotUi<'a> {
    Egui(&'a mut egui::Ui),
    #[cfg(feature = "rmlui")]
    Rml(rml::SlotUi<'a>),
}

impl SlotUi<'_> {
    fn size(&self) -> egui::Vec2 {
        match self {
            Self::Egui(_) => SLOT_SIZE.into(),
            #[cfg(feature = "rmlui")]
            Self::Rml(slot) => slot.size(),
        }
    }

    fn icon(
        &mut self,
        widget: DragAndDropSlot<'_>,
        drag_enabled: bool,
        dragged: Option<DragAndDropId>,
        accepts: impl Fn(&DragAndDropId) -> bool,
    ) -> Option<egui::Response> {
        match self {
            Self::Egui(ui) => {
                let _ = dragged;
                Some(widget.native(drag_enabled).show_filtered(ui, accepts))
            }
            #[cfg(feature = "rmlui")]
            Self::Rml(slot) => slot.icon(widget, drag_enabled, dragged, accepts),
        }
    }

    fn quantity(&mut self, entry: Option<(&mut usize, usize)>) {
        match self {
            Self::Egui(ui) => {
                if let Some((quantity, max)) = entry {
                    ui.add(quantity_widget(quantity, max));
                }
            }
            #[cfg(feature = "rmlui")]
            Self::Rml(slot) => slot.quantity(entry),
        }
    }
}

struct StoreUi<'a, 'p, 'w> {
    game_data: &'a GameData,
    ui_resources: &'a UiResources,
    tooltip: Option<&'a PlayerTooltipQueryItem<'p, 'w>>,
    dnd: &'a mut UiStateDragAndDrop,
    drag_enabled: bool,
}

impl StoreUi<'_, '_, '_> {
    fn item_tooltip(
        &self,
        response: egui::Response,
        item: &Item,
        price: Option<i64>,
        currency: &str,
    ) {
        response.on_hover_ui(|ui| {
            ui_add_item_tooltip(ui, self.game_data, self.tooltip, item);
            if let Some(price) = price {
                ui.label(format!("Unit price: {price} {currency}"));
            } else {
                ui.weak("Server price unavailable");
            }
        });
    }

    fn stock_slot(
        &mut self,
        mut slot: SlotUi<'_>,
        key: BuySlot,
        item: &Item,
        price: Option<i64>,
        currency: &str,
    ) -> bool {
        let sprite = self
            .game_data
            .items
            .get_base_item(item.get_item_reference())
            .and_then(|data| {
                self.ui_resources
                    .get_sprite_by_index(UiSpriteSheetType::Item, data.icon_index as usize)
            });
        let mut dropped = None;
        let widget = DragAndDropSlot::new(
            DragAndDropId::NpcStore(key.0, key.1),
            sprite,
            None,
            false,
            None,
            None,
            |_| false,
            &mut self.dnd.dragged_item,
            &mut dropped,
            slot.size(),
        );
        slot.icon(widget, self.drag_enabled, None, |_| false)
            .is_some_and(|response| {
                let add = response.double_clicked();
                self.item_tooltip(response, item, price, currency);
                add
            })
    }

    fn cart_slot(
        &mut self,
        mut slot: SlotUi<'_>,
        id: DragAndDropId,
        entry: Option<(&Item, &mut usize, usize, Option<i64>)>,
        currency: &str,
        accepts: impl Fn(&DragAndDropId) -> bool,
    ) -> (bool, Option<DragAndDropId>) {
        let mut dropped = None;
        let icon = entry.as_ref().map(|(item, quantity, _, _)| {
            let mut icon = (*item).clone();
            if let Some(stack) = icon.as_stackable_mut() {
                stack.quantity = **quantity as u32;
            }
            icon
        });
        let dragged = self.dnd.dragged_item;
        let widget = DragAndDropSlot::with_item(
            id,
            icon.as_ref(),
            None,
            self.game_data,
            self.ui_resources,
            |_| true,
            &mut self.dnd.dragged_item,
            &mut dropped,
            slot.size(),
        );
        let response = slot.icon(widget, self.drag_enabled, dragged, accepts);
        let remove = response
            .as_ref()
            .is_some_and(egui::Response::double_clicked);
        slot.quantity(entry.and_then(|(item, quantity, max, price)| {
            if let Some(response) = response {
                self.item_tooltip(response, item, price, currency);
            }
            (max > 1).then_some((quantity, max))
        }));
        (remove, dropped)
    }

    fn buy_cart_slot(
        &mut self,
        slot: SlotUi<'_>,
        store: &mut Store,
        index: usize,
        trade: &TradeView<'_>,
    ) {
        let entry = store.buy_list[index].as_mut().and_then(|entry| {
            let key = (entry.tab_index, entry.item_index);
            let item = stock_item(&store.tabs, key)?;
            let price = trade
                .buy_prices
                .and_then(|prices| prices.get(&key))
                .copied();
            Some((item, &mut entry.quantity, buy_limit(item), price))
        });
        let (remove, dropped) = self.cart_slot(
            slot,
            DragAndDropId::NpcStoreBuyList(index),
            entry,
            trade.buy_currency,
            |source| matches!(source, DragAndDropId::NpcStore(..)),
        );
        if remove {
            store.buy_list[index] = None;
        }
        if let Some(DragAndDropId::NpcStore(tab, slot)) = dropped {
            if let Some(entry) = store.buy_item((tab, slot), 1) {
                store.buy_list[index] = Some(entry);
            }
        }
    }

    fn sell_cart_slot(
        &mut self,
        slot: SlotUi<'_>,
        store: &mut Store,
        index: usize,
        prices: Option<&Prices<ItemSlot>>,
        inventory: &Inventory,
    ) {
        let eligible_source = match self.dnd.dragged_item {
            Some(DragAndDropId::Inventory(slot)) => {
                store.eligible_sell_item(slot, inventory, &self.game_data.items)
            }
            _ => None,
        };
        let entry = store.sell_list[index].as_mut().map(|entry| {
            let price = prices
                .and_then(|prices| prices.get(&entry.slot))
                .and_then(|price| sell_unit_price(*price, &entry.item));
            (
                &entry.item,
                &mut entry.quantity,
                entry.item.get_quantity() as usize,
                price,
            )
        });
        let (remove, dropped) = self.cart_slot(
            slot,
            DragAndDropId::NpcStoreSellList(index),
            entry,
            "Zuly",
            |source| matches!(source, DragAndDropId::Inventory(_)) && eligible_source.is_some(),
        );
        if remove {
            store.sell_list[index] = None;
        }
        if let (Some(DragAndDropId::Inventory(slot)), Some(item)) = (dropped, eligible_source) {
            store.sell_list[index] = Some(PendingSellItem {
                slot,
                item: item.clone(),
                quantity: 1,
            });
        }
    }

    fn stock_egui(&mut self, ui: &mut egui::Ui, store: &mut Store, trade: &TradeView<'_>) {
        ui.horizontal_wrapped(|ui| {
            for (index, tab) in store.tabs.iter().enumerate() {
                if let Some(tab) = tab {
                    if ui
                        .selectable_label(store.tab == index, tab.label(index))
                        .clicked()
                    {
                        store.tab = index;
                    }
                }
            }
        });
        let Some(tab) = &store.tabs[store.tab] else {
            return;
        };
        let mut add = None;
        egui::ScrollArea::vertical()
            .id_source(store.tab)
            .max_height(190.0)
            .drag_to_scroll(false)
            .show(ui, |ui| {
                egui::Grid::new("npc_store_stock").show(ui, |ui| {
                    for (column, (slot, item)) in tab.items.iter().enumerate() {
                        let key = (store.tab, *slot);
                        let price = trade
                            .buy_prices
                            .and_then(|prices| prices.get(&key))
                            .copied();
                        ui.vertical(|ui| {
                            if self.stock_slot(
                                SlotUi::Egui(ui),
                                key,
                                item,
                                price,
                                trade.buy_currency,
                            ) {
                                add = Some(key);
                            }
                            ui.small(
                                price.map_or_else(|| "—".to_owned(), |price| price.to_string()),
                            );
                        });
                        if (column + 1) % STOCK_COLUMNS == 0 {
                            ui.end_row();
                        }
                    }
                });
            });
        if let Some(key) = add {
            store.stage_buy(key, 1);
        }
    }

    fn egui(
        &mut self,
        ctx: &egui::Context,
        store: &mut Store,
        trade: &TradeView<'_>,
        inventory: &Inventory,
        title: &str,
        interactive: bool,
        sender: &UnboundedSender<ClientMessage>,
    ) -> (bool, bool) {
        let mut open = true;
        let mut sold = false;
        egui::Window::new(title)
            .id(egui::Id::new("native_npc_store"))
            .resizable(false)
            .collapsible(false)
            .vscroll(true)
            .frame(panel())
            .default_pos(egui::pos2(32.0, 80.0))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_enabled(interactive);
                ui.label(format!("Wallet: {} Zuly", inventory.money.0));
                if store.union_index.is_some() {
                    ui.label(trade.balance.map_or_else(
                        || "Union points unavailable".to_owned(),
                        |amount| format!("Balance: {amount} Union Points"),
                    ));
                    if !trade.can_trade {
                        ui.weak("You must belong to this union to trade here.");
                    }
                }
                ui.weak(format!(
                    "Catalogue · Unit prices in {} · Double-click or drag to add.",
                    trade.buy_currency
                ));
                self.stock_egui(ui, store, trade);
                ui.separator();
                ui.heading("Buy cart");
                egui::Grid::new("npc_buy_cart").show(ui, |ui| {
                    for index in 0..CART_SLOTS {
                        ui.vertical(|ui| self.buy_cart_slot(SlotUi::Egui(ui), store, index, trade));
                        if (index + 1) % CART_COLUMNS == 0 {
                            ui.end_row();
                        }
                    }
                });
                let buy = trade.buy_status(store);
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "Buy total: {}",
                        amount_label(buy.total, trade.buy_currency)
                    ));
                    if ui.add_enabled(buy.can_submit, button("Buy")).clicked() {
                        trade.apply(store, CartAction::Buy, sender);
                    }
                    if ui.add_enabled(buy.count > 0, button("Clear")).clicked() {
                        trade.apply(store, CartAction::ClearBuy, sender);
                    }
                });
                if buy
                    .total
                    .zip(trade.balance)
                    .is_some_and(|(cost, balance)| cost > balance)
                {
                    ui.weak(format!("Not enough {}.", trade.buy_currency));
                }
                ui.separator();
                ui.heading("Sell cart");
                ui.weak(
                    "Inventory: Ctrl+click to add · Alt+click to sell now. You can also drag here.",
                );
                if let Some(status) = sale_status(store) {
                    ui.weak(status);
                }
                let prices = trade.sell_prices(store);
                egui::Grid::new("npc_sell_cart").show(ui, |ui| {
                    for index in 0..CART_SLOTS {
                        ui.vertical(|ui| {
                            self.sell_cart_slot(SlotUi::Egui(ui), store, index, prices, inventory)
                        });
                        if (index + 1) % CART_COLUMNS == 0 {
                            ui.end_row();
                        }
                    }
                });
                let sell = trade.sell_status(store);
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("Sell total: {}", amount_label(sell.total, "Zuly")));
                    if ui.add_enabled(sell.can_submit, button("Sell")).clicked() {
                        sold = trade.apply(store, CartAction::Sell, sender);
                    }
                    if ui.add_enabled(sell.count > 0, button("Clear")).clicked() {
                        trade.apply(store, CartAction::ClearSell, sender);
                    }
                });
            });
        (open, sold)
    }
}

fn amount_label(amount: Option<i64>, currency: &str) -> String {
    amount.map_or_else(
        || "— (server price unavailable)".to_owned(),
        |amount| format!("{amount} {currency}"),
    )
}

pub fn ui_npc_store_system(
    mut egui_context: EguiContexts,
    mut state: Local<UiNpcStoreState>,
    mut dnd: ResMut<UiStateDragAndDrop>,
    mut windows: ResMut<UiStateWindows>,
    mut npc_store_events: EventReader<NpcStoreEvent>,
    mut server_events: EventReader<RoseBrowserEvent>,
    query_player: Query<
        (
            &Inventory,
            &Position,
            &AbilityValues,
            Option<&UnionMembership>,
        ),
        With<PlayerCharacter>,
    >,
    query_player_tooltip: Query<PlayerTooltipQuery, With<PlayerCharacter>>,
    query_npc: Query<(&Npc, &Position)>,
    client_entity_list: Res<ClientEntityList>,
    game_connection: Option<Res<GameConnection>>,
    game_data: Res<GameData>,
    ui_resources: Res<UiResources>,
    #[cfg(feature = "rmlui")] mut rml_port: Option<ResMut<RmlUiPort>>,
) {
    // Any early return must hide the old vendor and discard its queued activations.
    #[cfg(feature = "rmlui")]
    let rml_input = rml_port.as_deref_mut().map(|port| {
        let panel = &mut port.npc_store;
        (std::mem::take(&mut panel.visible), panel.take_clicks())
    });
    let state = &mut *state;
    let sender = game_connection
        .as_deref()
        .map(|connection| &connection.client_message_tx)
        .filter(|sender| !sender.is_closed());
    state.set_connection(sender, &mut dnd);

    for RoseBrowserEvent(message) in server_events.iter() {
        match message {
            ServerMessage::NpcStoreBuyPricesReply { prices } => state.buy_quotes.receive(
                prices
                    .iter()
                    .map(|&(tab, slot, price)| ((tab, slot), price)),
            ),
            ServerMessage::NpcStoreSellPricesReply { prices } => {
                state.sell_quotes.receive(prices.iter().copied())
            }
            ServerMessage::NpcStoreTransactionError { .. } => {
                if let Some(store) = state.store.as_mut() {
                    if store
                        .direct_sale
                        .as_ref()
                        .is_some_and(|sale| sale.submitted)
                    {
                        store.direct_sale = None;
                    }
                }
            }
            _ => {}
        }
    }
    let Some(sender) = sender else {
        npc_store_events.clear();
        return;
    };

    for event in npc_store_events.iter() {
        match *event {
            NpcStoreEvent::OpenClientEntityStore(client_entity_id) => {
                state.close(&mut dnd);
                state.generation = state.generation.wrapping_add(1);
                state.store = client_entity_list.get(client_entity_id).and_then(|entity| {
                    let (npc, _) = query_npc.get(entity).ok()?;
                    let npc = game_data.npcs.get_npc(npc.id)?;
                    Store::new(entity, client_entity_id, npc, &game_data)
                });
                if state.store.is_some() {
                    windows.inventory_open = true;
                }
            }
            NpcStoreEvent::AddToBuyList {
                store_tab_index,
                store_tab_slot,
                quantity,
            } => {
                if let Some(store) = state.store.as_mut() {
                    store.stage_buy((store_tab_index, store_tab_slot), quantity);
                }
            }
            NpcStoreEvent::RemoveFromBuyList(index) => {
                if let Some(entry) = state
                    .store
                    .as_mut()
                    .and_then(|store| store.buy_list.get_mut(index))
                {
                    *entry = None;
                }
            }
            NpcStoreEvent::RemoveFromSellList(index) => {
                if let Some(entry) = state
                    .store
                    .as_mut()
                    .and_then(|store| store.sell_list.get_mut(index))
                {
                    *entry = None;
                }
            }
        }
    }

    let Some(store) = state.store.as_mut() else {
        return;
    };
    let (Ok((inventory, position, ability_values, membership)), Ok((npc, npc_position))) =
        (query_player.get_single(), query_npc.get(store.entity))
    else {
        state.close(&mut dnd);
        return;
    };
    if client_entity_list.get(store.client_entity_id) != Some(store.entity)
        || npc.id != store.npc_id
        || position.position.xy().distance(npc_position.position.xy()) > 600.0
    {
        state.close(&mut dnd);
        return;
    }
    let Some(npc_data) = game_data.npcs.get_npc(npc.id) else {
        state.close(&mut dnd);
        return;
    };
    store.refresh_sell_list(inventory);

    let (buy_currency, balance, can_trade) = match store.union_index {
        Some(index) => (
            "Union Points",
            membership.map(|member| i64::from(member.points[index])),
            membership.map_or(true, |member| {
                member
                    .current_union
                    .is_some_and(|union| union.get() == index + 1)
            }),
        ),
        None => ("Zuly", Some(inventory.money.0), true),
    };
    if !can_trade
        && store
            .direct_sale
            .as_ref()
            .is_some_and(|sale| !sale.submitted)
    {
        store.direct_sale = None;
    }
    let ctx = egui_context.ctx_mut();
    dnd.npc_store_open = true;
    if let Some(request) = dnd.npc_sell_request.take() {
        if can_trade
            && windows.inventory_open
            && !ui_modal_open(ctx, &windows)
            && dnd.inventory_transfer.is_none()
            && ctx.input(|input| input.raw.focused)
        {
            if let Some(shortcut) = store.apply_sell_shortcut(request, inventory, &game_data.items)
            {
                let name = shortcut.item_name(&game_data.items).to_owned();
                dnd.inventory_transfer = Some(InventoryTransfer::npc_sale(shortcut, name));
            }
        }
    }
    let buy_key = (state.generation, ability_values.get_npc_store_buy_rate());
    if state.buy_quotes.can_request(&buy_key) {
        let mut waiting = 0;
        for items in store.buy_queries().chunks(BUY_QUOTES_PER_PACKET) {
            if sender
                .send(ClientMessage::NpcStoreBuyPricesRequest {
                    npc_entity_id: store.client_entity_id,
                    items: items.to_vec(),
                })
                .is_ok()
            {
                waiting += 1;
            }
        }
        state.buy_quotes.begin(buy_key, waiting);
    }
    let sell_rate = ability_values.get_npc_store_sell_rate();
    let trade = TradeView {
        generation: state.generation,
        sell_rate,
        buy_currency,
        balance,
        can_trade,
        buy_prices: state.buy_quotes.get(&buy_key),
        sell_quotes: &state.sell_quotes,
    };
    let interactive = !ui_modal_open(ctx, &windows) && dnd.inventory_transfer.is_none();
    #[cfg(feature = "rmlui")]
    let rml_interactive = rml_port.as_deref().is_some_and(|port| {
        interactive
            && !port.native_pointer_blocked()
            && !native_ui_blocks_rml_pointer(ctx, &windows, &dnd, port)
    });
    let tooltip = query_player_tooltip.get_single().ok();
    let mut store_ui = StoreUi {
        game_data: &game_data,
        ui_resources: &ui_resources,
        tooltip: tooltip.as_ref(),
        dnd: &mut dnd,
        drag_enabled: interactive && ctx.input(|input| plain_slot_gesture(input.modifiers)),
    };
    let title = format!("NPC Store — {}", npc_data.name);
    #[cfg(feature = "rmlui")]
    let rml_result = rml_port
        .as_deref_mut()
        .zip(rml_input)
        .filter(|(port, _)| port.npc_store.ready)
        .map(|(port, input)| {
            state.rml.show(
                ctx,
                &mut port.npc_store,
                input,
                rml_interactive,
                store,
                &mut store_ui,
                &trade,
                inventory,
                &title,
                sender,
            )
        });
    #[cfg(not(feature = "rmlui"))]
    let rml_result: Option<(bool, bool)> = None;
    let (open, sold) = rml_result.unwrap_or_else(|| {
        store_ui.egui(ctx, store, &trade, inventory, &title, interactive, sender)
    });
    if !open {
        state.close(&mut dnd);
        return;
    }

    let sell_key = (state.generation, sell_rate, store.sell_snapshot());
    if sold
        || (can_trade && store.submit_direct_sale(state.sell_quotes.complete(&sell_key), sender))
    {
        // Pre-sale quotes refer to inventory slots that the server is about to replace.
        state.sell_quotes.invalidate();
    }
    let sell_key = (state.generation, sell_rate, store.sell_snapshot());
    if !sell_key.2.is_empty() && state.sell_quotes.can_request(&sell_key) {
        let item_slots = sell_key.2.iter().map(|(slot, _)| *slot).collect();
        if sender
            .send(ClientMessage::NpcStoreSellPricesRequest { item_slots })
            .is_ok()
        {
            state.sell_quotes.begin(sell_key, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_data::{ItemReference, StackableItem, StringDatabase};
    use rose_data_json::full_catalog_to_item_database;
    use rose_file_readers::{StlFile, StlType};

    fn fixture_items() -> ItemDatabase {
        let empty = || StlFile::from_entries(StlType::Normal, Vec::new(), 1);
        let strings = StringDatabase {
            language: 0,
            encode_ability_type: |_| None,
            encode_clan_member_position: |_| None,
            encode_item_class: |_| None,
            encode_skill_target_filter: |_| None,
            encode_skill_type: |_| None,
            ability: empty(),
            clan: empty(),
            client_strings: empty(),
            item: enum_map::EnumMap::from_fn(|_| empty()),
            item_prefix: empty(),
            item_class: empty(),
            job: empty(),
            job_class: empty(),
            npc: empty(),
            npc_store_tabs: empty(),
            planet: empty(),
            quest: empty(),
            skill: empty(),
            skill_target: empty(),
            skill_type: empty(),
            status_effect: empty(),
            union: empty(),
            zone: empty(),
        };
        let catalog = serde_json::from_str(
            r#"{
            "format_version": 1,
            "items": [{
                "type": "material", "id": {"item_type": "Material", "item_number": 2},
                "name": "Protected ore", "class": "metal", "use_restriction": 1
            }]
        }"#,
        )
        .unwrap();
        full_catalog_to_item_database(catalog, std::sync::Arc::new(strings))
    }

    fn fixture_store() -> Store {
        Store {
            entity: Entity::from_raw(1),
            client_entity_id: ClientEntityId(2),
            npc_id: NpcId::new(1).unwrap(),
            union_index: None,
            tab: 0,
            tabs: Default::default(),
            buy_list: Default::default(),
            sell_list: Default::default(),
            direct_sale: None,
            sell_notice: None,
        }
    }

    fn material(item_number: usize, quantity: u32) -> Item {
        StackableItem::new(ItemReference::material(item_number), quantity)
            .unwrap()
            .into()
    }

    #[test]
    fn shortcuts_stage_a_partial_stack_or_sell_directly_once_at_a_server_price() {
        let items = fixture_items();
        let mut inventory = Inventory::default();
        let staged = ItemSlot::Inventory(InventoryPageType::Materials, 2);
        let direct = ItemSlot::Inventory(InventoryPageType::Materials, 3);
        let item = material(1, 8);
        inventory.materials.slots[2] = Some(item.clone());
        inventory.materials.slots[3] = Some(item.clone());
        let mut store = fixture_store();
        let cart_click = SellShortcut {
            kind: SellShortcutKind::Cart,
            slot: staged,
            item: item.clone(),
        };
        let cart = store
            .apply_sell_shortcut(SellShortcutRequest::Click(cart_click), &inventory, &items)
            .unwrap();
        assert!(store.sell_list.iter().all(Option::is_none));
        assert!(store
            .apply_sell_shortcut(SellShortcutRequest::Confirm(cart, 3), &inventory, &items)
            .is_none());
        assert_eq!(store.sell_list[0].as_ref().unwrap().quantity, 3);

        let mut shortcut = SellShortcut {
            kind: SellShortcutKind::Direct,
            slot: staged,
            item,
        };
        assert!(store
            .apply_sell_shortcut(
                SellShortcutRequest::Click(shortcut.clone()),
                &inventory,
                &items
            )
            .is_none());
        assert!(
            store.direct_sale.is_none(),
            "do not sell a cart entry out from under the cart"
        );
        shortcut.slot = direct;
        let quantity_dialog = store
            .apply_sell_shortcut(SellShortcutRequest::Click(shortcut), &inventory, &items)
            .unwrap();
        assert!(store.direct_sale.is_none());
        store.apply_sell_shortcut(
            SellShortcutRequest::Confirm(quantity_dialog, 5),
            &inventory,
            &items,
        );

        let (sender, mut packets) = tokio::sync::mpsc::unbounded_channel();
        let key = (1, 0, store.sell_snapshot());
        assert_eq!(
            key.2.iter().map(|(slot, _)| *slot).collect::<Vec<_>>(),
            [staged, direct]
        );
        let mut quotes = Quotes::default();
        quotes.begin((0, 0, key.2.clone()), 1);
        quotes.receive([(direct, 8 * 19)]);
        assert!(!store.submit_direct_sale(quotes.complete(&key), &sender));
        quotes.begin(key.clone(), 1);
        assert!(!store.submit_direct_sale(quotes.complete(&key), &sender));
        assert!(packets.try_recv().is_err());
        quotes.receive([(direct, 8 * 19)]);
        assert!(store.submit_direct_sale(quotes.complete(&key), &sender));
        let ClientMessage::NpcStoreTransaction {
            npc_entity_id,
            buy_items,
            sell_items,
        } = packets.try_recv().unwrap()
        else {
            panic!("expected a direct transaction");
        };
        assert_eq!(npc_entity_id, store.client_entity_id);
        assert!(buy_items.is_empty());
        assert_eq!(sell_items, [(direct, 5)]);
        assert!(!store.submit_direct_sale(quotes.complete(&key), &sender));
        assert!(packets.try_recv().is_err());
        assert_eq!(store.sell_list[0].as_ref().unwrap().quantity, 3);
        assert_eq!(store.sell_snapshot().len(), 1);

        inventory.materials.slots[3] = Some(material(1, 3));
        store.refresh_sell_list(&inventory);
        assert!(store.direct_sale.is_none());

        let single = material(1, 1);
        inventory.materials.slots[3] = Some(single.clone());
        let request = SellShortcut {
            kind: SellShortcutKind::Direct,
            slot: direct,
            item: single,
        };
        assert!(store
            .apply_sell_shortcut(SellShortcutRequest::Click(request), &inventory, &items)
            .is_none());
        assert_eq!(store.direct_sale.as_ref().unwrap().entry.quantity, 1);
    }

    #[test]
    fn whole_stack_sale_requests_the_full_live_quantity_without_a_prompt() {
        let items = fixture_items();
        let mut store = fixture_store();
        let mut inventory = Inventory::default();
        let slot = ItemSlot::Inventory(InventoryPageType::Materials, 2);
        let item = material(1, 42);
        inventory.materials.slots[2] = Some(item.clone());
        assert!(store
            .apply_sell_shortcut(
                SellShortcutRequest::full_stack(slot, &item),
                &inventory,
                &items
            )
            .is_none());
        assert!(store.sell_list.iter().all(Option::is_none));
        let (sender, mut packets) = tokio::sync::mpsc::unbounded_channel();
        let quotes = [(slot, 42 * 5)].into_iter().collect();
        assert!(store.submit_direct_sale(Some(&quotes), &sender));
        assert!(matches!(
            packets.try_recv().unwrap(),
            ClientMessage::NpcStoreTransaction { buy_items, sell_items, .. }
                if buy_items.is_empty() && sell_items == [(slot, 42)]
        ));
        assert!(!store.submit_direct_sale(Some(&quotes), &sender));
    }

    #[test]
    fn shortcuts_reject_protected_items_and_cancel_when_a_saved_stack_changes() {
        let items = fixture_items();
        let mut inventory = Inventory::default();
        let slot = ItemSlot::Inventory(InventoryPageType::Materials, 2);
        let mut store = fixture_store();
        let protected = material(2, 1);
        inventory.materials.slots[2] = Some(protected.clone());
        let request = SellShortcut {
            kind: SellShortcutKind::Direct,
            slot,
            item: protected,
        };
        assert!(store
            .apply_sell_shortcut(SellShortcutRequest::Click(request), &inventory, &items)
            .is_none());
        assert!(store.direct_sale.is_none());

        let item = material(1, 8);
        inventory.materials.slots[2] = Some(item.clone());
        let request = SellShortcut {
            kind: SellShortcutKind::Direct,
            slot,
            item,
        };
        let dialog = store
            .apply_sell_shortcut(
                SellShortcutRequest::Click(request.clone()),
                &inventory,
                &items,
            )
            .unwrap();
        inventory.materials.slots[2] = Some(material(1, 4));
        assert!(store
            .apply_sell_shortcut(SellShortcutRequest::Confirm(dialog, 2), &inventory, &items)
            .is_none());
        assert!(store.direct_sale.is_none());

        inventory.materials.slots[2] = Some(request.item.clone());
        store.apply_sell_shortcut(SellShortcutRequest::Confirm(request, 2), &inventory, &items);
        let (sender, mut packets) = tokio::sync::mpsc::unbounded_channel();
        assert!(!store.submit_direct_sale(Some(&Prices::new()), &sender));
        assert!(store.direct_sale.is_none());
        assert!(packets.try_recv().is_err());
    }

    #[test]
    fn untagged_late_quotes_are_not_reused_for_another_store_or_stack() {
        let mut quotes = Quotes::default();
        quotes.begin(1, 2);
        quotes.receive([((0, 9), 4)]);
        assert!(!quotes.can_request(&2));
        assert!(quotes.get(&2).is_none());
        quotes.invalidate();
        assert!(!quotes.can_request(&2));
        quotes.receive([((2, 9), 5)]);
        assert!(quotes.can_request(&2));
        quotes.begin(2, 1);
        quotes.receive([((2, 9), 10)]);
        assert_eq!(quotes.get(&2).unwrap().get(&(2, 9)), Some(&10));
        assert!(!quotes.get(&2).unwrap().contains_key(&(0, 9)));
    }

    #[test]
    fn buy_cart_requires_exact_quotes_including_free_items() {
        let entries = [Some(NpcStoreBuyItem {
            tab_index: 3,
            item_index: 41,
            quantity: 7,
        })];
        assert_eq!(buy_total(&entries, None), None);
        assert_eq!(
            buy_total(&entries, Some(&HashMap::from([((3, 0), 5)]))),
            None
        );
        assert_eq!(
            buy_total(&entries, Some(&HashMap::from([((3, 41), 0)]))),
            Some(0)
        );
        assert_eq!(
            buy_total(&entries, Some(&HashMap::from([((3, 41), 17)]))),
            Some(119)
        );
    }

    #[test]
    fn partial_sale_scales_the_server_stack_price_with_integer_math() {
        let slot = ItemSlot::Inventory(InventoryPageType::Materials, 2);
        let item = Item::Stackable(StackableItem::new(ItemReference::material(1), 8).unwrap());
        let entries = [Some(PendingSellItem {
            slot,
            item,
            quantity: 3,
        })];
        assert_eq!(
            sell_total(&entries, Some(&HashMap::from([(slot, 8 * 19)]))),
            Some(3 * 19)
        );
        assert_eq!(
            sell_total(&entries, Some(&HashMap::from([(slot, 8 * 19 + 1)]))),
            None
        );
        assert_eq!(sell_total(&entries, None), None);
    }
}
