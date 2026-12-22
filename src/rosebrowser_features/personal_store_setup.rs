use std::time::{Duration, Instant};

use bevy::{
    ecs::component::Tick,
    prelude::{DetectChanges, Entity, EventReader, Local, Query, Ref, Res, ResMut, State, With},
};
use bevy_egui::EguiContexts;
use rose_data::{Item, ItemDatabase, ItemReference, StackableItem, MAX_STACKABLE_ITEM_QUANTITY};
use rose_game_common::{
    components::{Inventory, InventoryPageType, ItemSlot, Money, INVENTORY_PAGE_SIZE},
    messages::{
        client::ClientMessage,
        server::{OfflineVendingResult, ServerMessage},
        ClientEntityId,
    },
};
use rose_network_common::{Packet, PacketError};
use rose_network_irose::{
    common_packets::ITEM_FULL_SIZE,
    game_client_packets::{PacketClientPersonalStoreInstall, PacketClientSetWishlistItem},
    game_server_packets::{PacketServerWishlistData, ServerPackets},
};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

use super::RoseBrowserEvent;
use crate::{
    components::{ClientEntity, ClientEntityName, Dead, PersonalStore, PlayerCharacter},
    events::PersonalStoreEvent,
    resources::{AppState, ClientEntityList, GameConnection, GameData, UiResources},
    ui::{ui_modal_open, UiStateDragAndDrop, UiStateWindows},
};
#[cfg(feature = "rmlui")]
use crate::{rmlui::RmlUiPort, ui::native_ui_blocks_rml_pointer};

mod panel;
#[cfg(test)]
mod tests;

// The common server's PERSONAL_STORE_ITEM_SLOTS and WISHLIST_SLOTS.
const STORE_SLOTS: usize = 30;
const TITLE_BYTES: usize = 50; // iROSE's MAX_USER_TITLE, measured on the wire.
const DEFAULT_TITLE: &str = "Store";
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
type SaleSlot = (ItemSlot, u32, Money);
type Order = (Item, Money);
type Wishlist = [Option<Order>; STORE_SLOTS];
type Sales = [Option<Sale>; STORE_SLOTS];
type Sender = UnboundedSender<ClientMessage>;

fn valid_title(title: &str) -> bool {
    !title.trim().is_empty() && title.len() <= TITLE_BYTES && !title.chars().any(char::is_control)
}

fn inventory_slot(slot: ItemSlot) -> bool {
    matches!(slot, ItemSlot::Inventory(page, index)
        if page != InventoryPageType::ItemMall && index < INVENTORY_PAGE_SIZE)
}

fn valid_price(price: Money) -> bool {
    (1..=i64::from(u32::MAX)).contains(&price.0)
}

fn unit_price(text: &str) -> Option<Money> {
    let text = text.trim();
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let price = Money(i64::from(text.parse::<u32>().ok()?));
    valid_price(price).then_some(price)
}

fn valid_wish_item(item: &Item) -> bool {
    let reference = item.get_item_reference();
    (1..=usize::from(u16::MAX)).contains(&reference.item_number)
        && match item {
            Item::Stackable(stack) => {
                reference.item_type.is_stackable_item()
                    && (1..=MAX_STACKABLE_ITEM_QUANTITY).contains(&stack.quantity)
            }
            Item::Equipment(equipment) => {
                reference.item_type.is_equipment_item()
                    && equipment.durability <= 127
                    && equipment.life <= 1023
                    && equipment.grade <= 15
            }
        }
}

fn can_list(items: &ItemDatabase, item: &Item) -> bool {
    items
        .get_base_item(item.get_item_reference())
        .is_some_and(|base| {
            base.use_restriction.can_sell() && base.use_restriction.can_drop_or_exchange()
        })
}

pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    match message {
        ClientMessage::PersonalStoreInstall { title, sell_items }
            if valid_title(title) && sell_items.len() <= STORE_SLOTS =>
        {
            let mut wire_items = Vec::with_capacity(sell_items.len());
            for (index, &(source, quantity, price)) in sell_items.iter().enumerate() {
                if !inventory_slot(source)
                    || !valid_price(price)
                    || !(1..=MAX_STACKABLE_ITEM_QUANTITY).contains(&quantity)
                    || sell_items[..index]
                        .iter()
                        .any(|&(slot, _, _)| slot == source)
                {
                    return None;
                }
                // The shared ClientMessage carries only a quantity. The common server's
                // decoder discards the wire item's identity and installs from the live slot.
                let quantity_field = StackableItem::new(ItemReference::material(1), quantity)?;
                wire_items.push((source, Item::Stackable(quantity_field), price));
            }
            Some(Packet::from(&PacketClientPersonalStoreInstall {
                title: title.clone(),
                sell_items: wire_items,
            }))
        }
        ClientMessage::SetWishlistItem {
            slot_index,
            item_and_price,
        } if *slot_index < STORE_SLOTS
            && item_and_price
                .as_ref()
                .is_none_or(|(item, price)| valid_wish_item(item) && valid_price(*price)) =>
        {
            Some(Packet::from(&PacketClientSetWishlistItem {
                slot_index: *slot_index as u8,
                item_and_price: item_and_price.clone(),
            }))
        }
        // Close and OfflineVendingStart use the shared artisan encoder.
        _ => None,
    }
}

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    if packet.command != ServerPackets::WishlistData as u16 {
        // Store settings and offline results already belong to artisan's 0x72f decoder.
        return Ok(None);
    }
    let count = usize::from(*packet.data.first().ok_or(PacketError::InvalidPacket)?);
    let entry_size = 1 + ITEM_FULL_SIZE + 4;
    anyhow::ensure!(
        count <= STORE_SLOTS && packet.data.len() == 1 + count * entry_size,
        "invalid wishlist snapshot length"
    );
    let PacketServerWishlistData { slots } = packet.try_into()?;
    let mut used = [false; STORE_SLOTS];
    anyhow::ensure!(
        slots.len() == count
            && slots.iter().all(|(index, _, _)| {
                used.get_mut(usize::from(*index))
                    .is_some_and(|used| !std::mem::replace(used, true))
            }),
        "invalid or duplicate wishlist slot"
    );
    Ok(Some(ServerMessage::WishlistData { slots }))
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::WishlistData { .. }
            | ServerMessage::PersonalStoreSettings { .. }
            | ServerMessage::OfflineVendingResult { .. }
    )
}

#[derive(Clone, Debug)]
struct Sale {
    slot: ItemSlot,
    item: Item,
    quantity: u32,
    price: Money,
}

fn same_sale_item(expected: &Item, current: &Item) -> bool {
    match (expected, current) {
        (Item::Stackable(expected), Item::Stackable(current)) => expected.item == current.item,
        _ => expected == current,
    }
}

impl Sale {
    fn current<'a>(&self, inventory: &'a Inventory) -> Option<&'a Item> {
        inventory_slot(self.slot)
            .then(|| inventory.get_item(self.slot))
            .flatten()
            .filter(|item| same_sale_item(&self.item, item))
    }

    fn valid(&self, inventory: &Inventory, items: &ItemDatabase) -> bool {
        valid_price(self.price)
            && (1..=MAX_STACKABLE_ITEM_QUANTITY).contains(&self.quantity)
            && self
                .current(inventory)
                .is_some_and(|item| can_list(items, item) && self.quantity <= item.get_quantity())
    }

    fn wire(&self) -> SaleSlot {
        (self.slot, self.quantity, self.price)
    }
}

fn restore_sales(saved: &[SaleSlot], inventory: &Inventory, items: &ItemDatabase) -> Vec<Sale> {
    let mut sales = Vec::<Sale>::new();
    for &(slot, quantity, price) in saved.iter().take(STORE_SLOTS) {
        if !inventory_slot(slot)
            || !valid_price(price)
            || sales.iter().any(|sale| sale.slot == slot)
        {
            continue;
        }
        if let Some(item) = inventory
            .get_item(slot)
            .filter(|item| can_list(items, item))
        {
            let quantity = quantity
                .min(item.get_quantity())
                .min(MAX_STACKABLE_ITEM_QUANTITY);
            if quantity > 0 {
                sales.push(Sale {
                    slot,
                    item: item.clone(),
                    quantity,
                    price,
                });
            }
        }
    }
    sales
}

fn accepted_sales(requested: &[Sale], saved: &[SaleSlot]) -> Option<Vec<Sale>> {
    // The server compacts accepted listings; its indices, not the draft's rows,
    // identify later transactions. Don't bind a different offer to a draft slot.
    let mut remaining = requested.iter();
    saved
        .iter()
        .map(|&(slot, quantity, price)| {
            let proposed = remaining.find(|sale| sale.slot == slot)?;
            (price == proposed.price && (1..=proposed.quantity).contains(&quantity)).then(|| Sale {
                quantity,
                ..proposed.clone()
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StoreStamp(ClientEntityId, Tick);

#[derive(Clone, Copy)]
struct LiveStore<'a> {
    stamp: StoreStamp,
    title: &'a str,
}

struct Session {
    player: Entity,
    sender: WeakUnboundedSender<ClientMessage>,
}

struct WishChange {
    slot: usize,
    order: Option<Order>,
}

struct Install {
    title: String,
    sales: Vec<Sale>,
    wishlist_revision: u64,
    buy_count: usize,
}

enum Confirm {
    Open(Install),
    Close(StoreStamp),
    Offline(StoreStamp),
}

enum WaitingFor {
    Wish(WishChange),
    Open {
        request: Install,
        accepted: Option<Vec<Sale>>,
    },
    Close,
    Offline(StoreStamp),
    Leave,
}

struct Pending {
    sent: Instant,
    reply: WaitingFor,
}

impl Pending {
    fn timed_out(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.sent) >= REPLY_TIMEOUT
    }

    fn blocks(&self, now: Instant) -> bool {
        match &self.reply {
            // Install/close have no rejection packet. A user can revisit those
            // actions after a timeout, still subject to the live store state.
            WaitingFor::Open { accepted: None, .. } | WaitingFor::Close => !self.timed_out(now),
            // No request id for wishlist/offline replies. Do not reuse the waiter.
            _ => true,
        }
    }

    fn message(&self, now: Instant) -> &'static str {
        let late = self.timed_out(now);
        match (&self.reply, late) {
            (WaitingFor::Wish(_), false) => "Waiting for the server's wishlist…",
            (WaitingFor::Wish(_), true) => "Wishlist change unconfirmed. Wait for the reply or reconnect before editing again.",
            (WaitingFor::Open { .. }, false) => "Waiting for the server to open your store…",
            (WaitingFor::Open { accepted: None, .. }, true) => "Open not confirmed. Check your character's state before trying again.",
            (WaitingFor::Open { accepted: Some(_), .. }, true) => "Settings received, but the store is not open yet. Wait for the server or reconnect.",
            (WaitingFor::Close, false) => "Waiting for the server to close your store…",
            (WaitingFor::Close, true) => "Close not confirmed. Your store is still open.",
            (WaitingFor::Offline(_), false) => "Waiting for the server to allow offline vending…",
            (WaitingFor::Offline(_), true) => "Offline reply overdue. A late reply will not take you out of the game automatically.",
            (WaitingFor::Leave, false) => "Offline vending accepted. Returning to character selection…",
            (WaitingFor::Leave, true) => "Offline vending accepted, but character selection has not opened. Check your connection.",
        }
    }
}

#[derive(Default)]
pub(super) struct SetupUi {
    session: Option<Session>,
    title: String,
    sales: Sales,
    wishlist: Option<Wishlist>,
    wishlist_revision: u64,
    saw_settings: bool,
    saved_sales: Option<Vec<SaleSlot>>,
    workshop_title: Option<String>,
    owned: Option<StoreStamp>,
    pending: Option<Pending>,
    confirm: Option<Confirm>,
    notice: Option<&'static str>,
    panel: panel::Panel,
}

impl SetupUi {
    // Both systems can otherwise issue the same untagged offline request for this store.
    fn sync_craft_shop_access(&self, windows: &mut UiStateWindows, in_game: bool, now: Instant) {
        windows.personal_store_busy = in_game
            && (self.owned.is_some()
                || self.pending.as_ref().is_some_and(|pending| {
                    pending.blocks(now)
                        && matches!(
                            &pending.reply,
                            WaitingFor::Open { .. } | WaitingFor::Offline(_) | WaitingFor::Leave
                        )
                }));
        if windows.personal_store_busy {
            windows.craft_shop_open = false;
        }
    }

    fn sync_session(&mut self, current: Option<(Entity, &Sender)>) -> bool {
        let same = match (&self.session, current) {
            (Some(old), Some((player, sender))) => {
                old.player == player
                    && old
                        .sender
                        .upgrade()
                        .is_some_and(|old| old.same_channel(sender))
            }
            (None, None) => true,
            _ => false,
        };
        if !same {
            *self = Self {
                session: current.map(|(player, sender)| Session {
                    player,
                    sender: sender.downgrade(),
                }),
                ..Default::default()
            };
        }
        !same
    }

    fn receive_settings(&mut self, title: &str, sales: &[SaleSlot], workshop_title: Option<&str>) {
        self.workshop_title = workshop_title.map(str::to_owned);
        if !self.saw_settings {
            self.title = title.to_owned();
            self.saved_sales = Some(sales.to_vec());
            self.saw_settings = true;
        }
        if let Some(Pending {
            reply: WaitingFor::Open { request, accepted },
            ..
        }) = &mut self.pending
        {
            if title == request.title && workshop_title != Some(title) {
                *accepted = accepted_sales(&request.sales, sales);
            }
        }
    }

    fn receive_wishlist(&mut self, slots: &[(u8, Item, Money)]) {
        let mut wishlist = Wishlist::default();
        for (index, item, price) in slots {
            if let Some(slot) = wishlist.get_mut(usize::from(*index)) {
                *slot = Some((item.clone(), *price));
            }
        }
        if let Some(Pending {
            reply: WaitingFor::Wish(change),
            ..
        }) = &self.pending
        {
            if wishlist.get(change.slot) == Some(&change.order) {
                self.pending = None;
                self.notice = Some("Buy orders updated.");
            }
        }
        if self.wishlist.as_ref() != Some(&wishlist) {
            self.wishlist = Some(wishlist);
            self.wishlist_revision = self.wishlist_revision.wrapping_add(1);
        }
    }

    fn observe_store(&mut self, live: Option<LiveStore<'_>>) {
        if self.owned.is_some() && self.owned != live.map(|store| store.stamp) {
            self.owned = None;
            self.confirm = None;
            if matches!(
                self.pending.as_ref().map(|pending| &pending.reply),
                Some(WaitingFor::Close)
            ) {
                self.pending = None;
            }
            self.notice = Some("Your store is no longer open.");
        }
        let Some(live) = live else { return };
        let Some(Pending {
            reply: WaitingFor::Open { request, accepted },
            ..
        }) = &mut self.pending
        else {
            return;
        };
        if request.title != live.title || self.workshop_title.as_deref() == Some(live.title) {
            self.pending = None;
            self.confirm = None;
            self.notice = Some("The open store could not be matched to your request.");
            return;
        }
        if let Some(sales) = accepted.take() {
            self.title = live.title.to_owned();
            self.owned = Some(live.stamp);
            self.replace_sales(sales);
            self.pending = None;
            self.confirm = None;
            self.panel.cancel_edit();
            self.notice = Some("Your personal store is open.");
        }
    }

    fn replace_sales(&mut self, sales: Vec<Sale>) {
        self.sales.fill(None);
        for (slot, sale) in self.sales.iter_mut().zip(sales) {
            *slot = Some(sale);
        }
    }

    fn update_sales(&mut self, updates: &[(usize, Option<Item>)]) {
        for (index, item) in updates {
            if let Some(slot) = self.sales.get_mut(*index) {
                match (item, slot.as_mut()) {
                    (None, _) => *slot = None,
                    (Some(item), Some(sale)) if same_sale_item(&sale.item, item) => {
                        sale.quantity = sale.quantity.min(item.get_quantity());
                    }
                    _ => {}
                }
            }
        }
    }

    fn receive_offline(
        &mut self,
        result: OfflineVendingResult,
        live: Option<LiveStore<'_>>,
        tx: &Sender,
        now: Instant,
    ) {
        let Some(pending) = &self.pending else { return };
        let WaitingFor::Offline(stamp) = &pending.reply else {
            return;
        };
        let can_leave = !pending.timed_out(now)
            && Some(*stamp) == self.owned
            && live.is_some_and(|store| store.stamp == *stamp);
        self.pending = None;
        self.notice = match result {
            OfflineVendingResult::Success if can_leave => {
                if tx.send(ClientMessage::ReturnToCharacterSelect).is_ok() {
                    self.pending = Some(Pending { sent: now, reply: WaitingFor::Leave });
                    None
                } else {
                    Some("Offline vending accepted, but the connection closed before returning to character selection.")
                }
            }
            OfflineVendingResult::Success => Some("Offline vending accepted late or after your store changed. No automatic exit; close the store to cancel offline vending."),
            OfflineVendingResult::NoStore => Some("The server no longer has an open store for you."),
            OfflineVendingResult::ZoneNotAllowed => Some("Offline vending is not allowed in this zone."),
            OfflineVendingResult::Busy => Some("The server refused offline vending while you were busy."),
        };
    }

    fn queue(&mut self, view: &View<'_>, message: ClientMessage, reply: WaitingFor) {
        if !view.can_send(self) {
            return;
        }
        if view.tx.send(message).is_ok() {
            self.pending = Some(Pending {
                sent: view.now,
                reply,
            });
            self.notice = None;
        } else {
            self.notice = Some("Not connected to the game server.");
        }
    }

    fn submit_wish(
        &mut self,
        view: &View<'_>,
        slot: usize,
        before: Option<&Order>,
        order: Option<Order>,
    ) {
        if !view.can_configure(self) {
            return;
        }
        let Some(wishlist) = &self.wishlist else {
            return;
        };
        let Some(current) = wishlist.get(slot) else {
            return;
        };
        if current.as_ref() != before {
            self.notice = Some("This buy order changed. Select it again before editing.");
            return;
        }
        if order == *current {
            return;
        }
        if let Some((item, price)) = &order {
            if !valid_wish_item(item) || !can_list(&view.data.items, item) || !valid_price(*price) {
                self.notice =
                    Some("That item, quantity or unit price cannot be used for a buy order.");
                return;
            }
            if current.is_none()
                && wishlist
                    .iter()
                    .flatten()
                    .any(|(other, _)| other.get_item_reference() == item.get_item_reference())
            {
                self.notice = Some("Edit the existing buy order for this item instead.");
                return;
            }
        }
        let message = ClientMessage::SetWishlistItem {
            slot_index: slot,
            item_and_price: order.clone(),
        };
        self.queue(view, message, WaitingFor::Wish(WishChange { slot, order }));
    }

    fn prepare_install(&self, view: &View<'_>) -> Result<Install, &'static str> {
        let wishlist = self
            .wishlist
            .as_ref()
            .ok_or("Waiting for the server's wishlist.")?;
        let title = if self.title.trim().is_empty() {
            DEFAULT_TITLE
        } else {
            self.title.trim()
        };
        if !valid_title(title) || self.title.chars().any(char::is_control) {
            return Err("The store title must fit in 50 UTF-8 bytes and be on one line.");
        }
        if self.workshop_title.as_deref() == Some(title) {
            return Err("Choose a different title from your saved craft shop.");
        }
        let sales: Vec<_> = self.sales.iter().flatten().cloned().collect();
        if sales
            .iter()
            .any(|sale| !sale.valid(view.inventory, &view.data.items))
        {
            return Err(
                "An item or quantity changed. Update or remove the affected sale before opening.",
            );
        }
        if wishlist.iter().flatten().any(|(item, price)| {
            !valid_wish_item(item) || !valid_price(*price) || !can_list(&view.data.items, item)
        }) {
            return Err("Update or remove invalid buy orders before opening.");
        }
        let buy_count = wishlist.iter().flatten().count();
        if sales.is_empty() && buy_count == 0 {
            return Err("Add an item for sale or a buy order first.");
        }
        Ok(Install {
            title: title.to_owned(),
            sales,
            wishlist_revision: self.wishlist_revision,
            buy_count,
        })
    }

    fn commit(&mut self, confirmation: Confirm, view: &View<'_>) {
        if !view.can_send(self) {
            return;
        }
        match confirmation {
            Confirm::Open(request) => {
                if !view.can_configure(self)
                    || self.wishlist_revision != request.wishlist_revision
                    || request
                        .sales
                        .iter()
                        .any(|sale| !sale.valid(view.inventory, &view.data.items))
                    || self.workshop_title.as_deref() == Some(request.title.as_str())
                {
                    self.notice = Some("Your store draft changed. Review it before opening.");
                    return;
                }
                let message = ClientMessage::PersonalStoreInstall {
                    title: request.title.clone(),
                    sell_items: request.sales.iter().map(Sale::wire).collect(),
                };
                self.queue(
                    view,
                    message,
                    WaitingFor::Open {
                        request,
                        accepted: None,
                    },
                );
            }
            Confirm::Close(stamp) | Confirm::Offline(stamp) => {
                if self.owned != Some(stamp) || view.live.is_none_or(|store| store.stamp != stamp) {
                    self.notice = Some("Your store changed before confirmation.");
                    return;
                }
                let (message, reply) = match confirmation {
                    Confirm::Close(_) => (ClientMessage::PersonalStoreClose, WaitingFor::Close),
                    _ if view.alive => (
                        ClientMessage::OfflineVendingStart,
                        WaitingFor::Offline(stamp),
                    ),
                    _ => return,
                };
                self.queue(view, message, reply);
            }
        }
    }
}

struct View<'a> {
    data: &'a GameData,
    inventory: &'a Inventory,
    live: Option<LiveStore<'a>>,
    tx: &'a Sender,
    now: Instant,
    alive: bool,
    craft_shop_open: bool,
}

impl View<'_> {
    fn can_send(&self, state: &SetupUi) -> bool {
        !self.craft_shop_open
            && !self.tx.is_closed()
            && state
                .pending
                .as_ref()
                .is_none_or(|pending| !pending.blocks(self.now))
    }

    fn can_configure(&self, state: &SetupUi) -> bool {
        self.alive
            && self.can_send(state)
            && self.live.is_none()
            && state.saw_settings
            && state.saved_sales.is_none()
    }
}

// Register for all Update states: the initial snapshots arrive with CharacterData,
// before AppState::Game. Only the presentation and game actions are gated on Game.
pub(super) fn ui_system(
    mut egui: EguiContexts,
    app: Res<State<AppState>>,
    mut windows: ResMut<UiStateWindows>,
    connection: Option<Res<GameConnection>>,
    entities: Res<ClientEntityList>,
    data: Res<GameData>,
    ui_resources: Res<UiResources>,
    mut dnd: ResMut<UiStateDragAndDrop>,
    #[cfg(feature = "rmlui")] mut rml_port: Option<ResMut<RmlUiPort>>,
    player: Query<
        (
            &Inventory,
            Option<&ClientEntity>,
            Option<&Dead>,
            Option<Ref<PersonalStore>>,
            Option<&ClientEntityName>,
        ),
        With<PlayerCharacter>,
    >,
    mut events: EventReader<RoseBrowserEvent>,
    mut store_events: EventReader<PersonalStoreEvent>,
    mut state: Local<SetupUi>,
) {
    let sender = connection
        .as_deref()
        .map(|conn| &conn.client_message_tx)
        .filter(|tx| !tx.is_closed());
    let current = entities.player_entity.zip(sender);
    let had_session = state.session.is_some();
    if state.sync_session(current) && had_session {
        windows.personal_store_setup_open = false;
    }
    let Some((entity, tx)) = current else {
        windows.personal_store_busy = false;
        events.clear();
        store_events.clear();
        panel::dismiss(&mut state, &mut dnd);
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            let doc = &mut port.personal_store_setup;
            panel::rml::hide(doc.visible.then(|| &*egui.ctx_mut()), doc);
        }
        return;
    };
    let in_game = *app.get() == AppState::Game;
    let player = player.get(entity).ok();
    let live = player.as_ref().and_then(|(_, client, _, store, _)| {
        let store = store.as_ref()?;
        Some(LiveStore {
            stamp: StoreStamp(client.as_ref()?.id, store.last_changed()),
            title: &store.title,
        })
    });
    let now = Instant::now();
    for RoseBrowserEvent(message) in events.iter() {
        match message {
            ServerMessage::WishlistData { slots } => state.receive_wishlist(slots),
            ServerMessage::PersonalStoreSettings {
                title,
                sell_items,
                craft_shop,
            } => {
                state.receive_settings(
                    title,
                    sell_items,
                    craft_shop.as_ref().map(|shop| shop.title.as_str()),
                );
            }
            ServerMessage::OfflineVendingResult { result } => {
                state.receive_offline(*result, live.filter(|_| in_game), tx, now);
            }
            _ => {}
        }
    }
    if let Some((inventory, _, _, _, _)) = &player {
        if let Some(saved) = state.saved_sales.take() {
            state.replace_sales(restore_sales(&saved, inventory, &data.items));
        }
    }
    if in_game
        && player
            .as_ref()
            .is_some_and(|(_, client, _, _, _)| client.is_some())
    {
        state.observe_store(live);
    }
    for event in store_events.iter() {
        if let PersonalStoreEvent::UpdateSellList {
            entity: owner,
            item_list,
        } = event
        {
            if *owner == entity && state.owned.is_some() {
                state.update_sales(item_list);
            }
        }
    }
    if !in_game {
        windows.personal_store_setup_open = false;
    }

    state.sync_craft_shop_access(&mut windows, in_game, now);
    let Some((inventory, Some(_), dead, _, name)) = player
        .as_ref()
        .filter(|_| windows.personal_store_setup_open)
    else {
        panel::dismiss(&mut state, &mut dnd);
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            let doc = &mut port.personal_store_setup;
            panel::rml::hide(doc.visible.then(|| &*egui.ctx_mut()), doc);
        }
        return;
    };
    let ctx = egui.ctx_mut();
    let enabled = !ui_modal_open(ctx, &windows)
        && !dnd.transfer_in_progress()
        && !ctx.memory(|mem| mem.any_popup_open())
        && ctx.input(|input| input.raw.focused);
    let view = View {
        data: &data,
        inventory,
        live,
        tx,
        now,
        alive: dead.is_none(),
        craft_shop_open: windows.craft_shop_open,
    };
    let title = name.map_or_else(
        || "Personal Store".into(),
        |name| format!("{}'s Personal Store", name.name),
    );
    #[cfg(feature = "rmlui")]
    if let Some(port) = rml_port.as_deref_mut() {
        if port.personal_store_setup.ready {
            let enabled = enabled
                && !port.native_pointer_blocked()
                && !native_ui_blocks_rml_pointer(ctx, &windows, &dnd, port);
            panel::rml::draw(
                ctx,
                &mut port.personal_store_setup,
                &mut state,
                &view,
                panel::Inputs {
                    title: &title,
                    resources: &ui_resources,
                    windows: &mut windows,
                    dnd: &mut dnd,
                    enabled,
                },
            );
            state.sync_craft_shop_access(&mut windows, in_game, now);
            return;
        }
        panel::rml::hide(Some(ctx), &mut port.personal_store_setup);
    }
    panel::draw(
        ctx,
        &mut state,
        &view,
        panel::Inputs {
            title: &title,
            resources: &ui_resources,
            windows: &mut windows,
            dnd: &mut dnd,
            enabled,
        },
    );
    state.sync_craft_shop_access(&mut windows, in_game, now);
}
