use std::{
    cmp::Reverse,
    time::{Duration, Instant},
};

use bevy::{
    math::Vec3Swizzles,
    prelude::{
        DetectChanges, Entity, EventReader, EventWriter, Local, Query, Ref, Res, ResMut, With,
    },
};
use bevy_egui::{egui, EguiContexts};
use rose_data::{Item, ItemDatabase};
use rose_game_common::{
    components::{Inventory, InventoryPageType, ItemSlot, Money, INVENTORY_PAGE_SIZE},
    messages::{client::ClientMessage, server::ServerMessage, ClientEntityId},
};
use rose_network_common::Packet;
use rose_network_irose::game_client_packets::PacketClientPersonalStoreSellItem;

use crate::{
    components::{ClientEntity, Dead, PersonalStore, PlayerCharacter, Position},
    events::{ChatboxEvent, PersonalStoreEvent},
    resources::{GameConnection, GameData, UiResources},
    rosebrowser_features::RoseBrowserEvent,
    ui::{
        drag_and_drop_slot::primary_drag_released,
        rose_style::{button, panel},
        tooltips::{PlayerTooltipQuery, PlayerTooltipQueryItem},
        ui_add_item_tooltip,
        ui_drag_and_drop_system::{plain_slot_gesture, ui_modal_open},
        DragAndDropId, DragAndDropSlot, UiStateDragAndDrop, UiStateWindows,
    },
};

#[cfg(feature = "rmlui")]
use crate::{rmlui::RmlUiPort, ui::native_ui_blocks_rml_pointer};
#[cfg(feature = "rmlui")]
mod rml;

const STORE_SLOTS: usize = 30;
const STORE_RANGE: f32 = 1100.0;
const LIST_TIMEOUT: Duration = Duration::from_secs(5);
type Listing = (Item, Money);
type Listings = [Option<Listing>; STORE_SLOTS];

fn can_encode_store_id(id: ClientEntityId) -> bool {
    id.0 != 0 && u16::try_from(id.0).is_ok()
}

fn is_inventory_slot(slot: ItemSlot) -> bool {
    matches!(slot, ItemSlot::Inventory(page, index)
        if page != InventoryPageType::ItemMall && index < INVENTORY_PAGE_SIZE)
}

// Sale is the only visitor request not handled by the base game codec.
pub(crate) fn encode_personal_store_client(message: &ClientMessage) -> Option<Packet> {
    match message {
        ClientMessage::PersonalStoreSellItem {
            store_entity_id,
            items,
        } if can_encode_store_id(*store_entity_id)
            && !items.is_empty()
            && items.len() <= STORE_SLOTS
            && items.iter().all(|(source, slot, item)| {
                is_inventory_slot(*source)
                    && usize::from(*slot) < STORE_SLOTS
                    && item.get_quantity() != 0
            }) =>
        {
            Some(Packet::from(&PacketClientPersonalStoreSellItem {
                store_entity_id: *store_entity_id,
                items: items.clone(),
            }))
        }
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct StoreTarget {
    entity: Entity,
    id: ClientEntityId,
}

struct ListRequest {
    target: StoreTarget,
    sent: Instant,
    valid: bool,
}

#[derive(Default)]
pub struct UiPersonalStoreState {
    player: Option<Entity>,
    requested: Option<ListRequest>,
    queued: Option<StoreTarget>,
    view: Option<StoreView>,
}

impl UiPersonalStoreState {
    fn open(&mut self, target: StoreTarget) {
        self.view = None;
        let already_requested = self
            .requested
            .as_ref()
            .is_some_and(|request| request.target == target && request.valid);
        self.queued = (!already_requested).then_some(target);
    }

    fn receive_list(&mut self, sell: &[(u8, Item, Money)], buy: &[(u8, Item, Money)]) {
        // The reply has no vendor ID, so a superseded request must be drained
        // before asking for the next store's list.
        if let Some(request) = self.requested.take() {
            if request.valid && self.queued.is_none() {
                self.view = Some(StoreView::new(request.target, sell, buy));
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    ForSale,
    Wanted,
}

struct StoreView {
    target: StoreTarget,
    sell_items: Listings,
    buy_items: Listings,
    tab: Tab,
    order: Option<Order>,
    notice: Option<&'static str>,
    #[cfg(feature = "rmlui")]
    rml_presented: bool,
}

impl StoreView {
    fn new(
        target: StoreTarget,
        sell_items: &[(u8, Item, Money)],
        buy_items: &[(u8, Item, Money)],
    ) -> Self {
        Self {
            target,
            sell_items: listing_slots(sell_items),
            buy_items: listing_slots(buy_items),
            tab: Tab::ForSale,
            order: None,
            notice: None,
            #[cfg(feature = "rmlui")]
            rml_presented: false,
        }
    }

    fn listings(&self) -> &Listings {
        match self.tab {
            Tab::ForSale => &self.sell_items,
            Tab::Wanted => &self.buy_items,
        }
    }

    fn accept_sale_drop(
        &mut self,
        dnd: &mut UiStateDragAndDrop,
        inventory: &Inventory,
        items: &ItemDatabase,
    ) {
        if let Some(DragAndDropId::Inventory(source)) = dnd.dragged_item {
            dnd.dragged_item = None;
            if let Some(item) = sale_item(source, inventory, items) {
                self.stage_sale(source, item);
            } else {
                self.notice = Some("This item cannot be exchanged.");
            }
        }
    }

    fn stage_buy(&mut self, slot: usize) {
        if let Some((listed, unit_price)) = self.sell_items[slot].as_ref() {
            self.order = Order::new(slot, listed, *unit_price, None);
            self.notice = None;
        }
    }

    fn stage_sale(&mut self, source: ItemSlot, item: &Item) {
        self.order = self
            .buy_items
            .iter()
            .enumerate()
            .filter_map(|(slot, entry)| {
                let (wanted, price) = entry.as_ref()?;
                if !item.is_same_item(wanted) {
                    return None;
                }
                Order::new(slot, wanted, *price, Some((source, item.get_quantity())))
            })
            .max_by_key(|order| (order.unit_price.0, Reverse(order.slot)));
        self.notice = self
            .order
            .is_none()
            .then_some("This store has no matching request.");
    }
}

fn listing_slots(entries: &[(u8, Item, Money)]) -> Listings {
    let mut listings: Listings = Default::default();
    for (index, item, price) in entries {
        if let Some(slot) = listings.get_mut(usize::from(*index)) {
            *slot = Some((item.clone(), *price));
        }
    }
    listings
}

fn update_listings(listings: &mut Listings, updates: &[(usize, Option<Item>)]) {
    for (index, item) in updates {
        if let Some(slot) = listings.get_mut(*index) {
            *slot = item
                .as_ref()
                .zip(slot.as_ref())
                .map(|(item, (_, price))| (item.clone(), *price));
        }
    }
}

fn sale_item<'a>(
    source: ItemSlot,
    inventory: &'a Inventory,
    items: &ItemDatabase,
) -> Option<&'a Item> {
    let item = is_inventory_slot(source)
        .then(|| inventory.get_item(source))
        .flatten()?;
    items
        .get_use_restriction(item.get_item_reference())
        .can_drop_or_exchange()
        .then_some(item)
}

struct Order {
    slot: usize,
    listed: Item,
    unit_price: Money,
    source: Option<ItemSlot>,
    quantity: u32,
    max_quantity: u32,
    #[cfg(feature = "rmlui")]
    quantity_input: Option<String>,
}

impl Order {
    fn new(
        slot: usize,
        listed: &Item,
        unit_price: Money,
        source: Option<(ItemSlot, u32)>,
    ) -> Option<Self> {
        let listed_quantity = listed.get_quantity();
        let max_quantity =
            source.map_or(listed_quantity, |(_, in_bag)| listed_quantity.min(in_bag));
        (unit_price.0 > 0 && max_quantity > 0).then(|| Self {
            slot,
            listed: listed.clone(),
            unit_price,
            source: source.map(|(slot, _)| slot),
            quantity: 1,
            max_quantity,
            #[cfg(feature = "rmlui")]
            quantity_input: None,
        })
    }

    fn total(&self) -> Option<i64> {
        self.unit_price.0.checked_mul(i64::from(self.quantity))
    }

    fn message(
        &self,
        view: &StoreView,
        inventory: &Inventory,
    ) -> Result<ClientMessage, &'static str> {
        if !(1..=self.max_quantity).contains(&self.quantity) {
            return Err("Choose an available quantity.");
        }
        let sell = self.source.is_some();
        let listings = if sell {
            &view.buy_items
        } else {
            &view.sell_items
        };
        let Some((listed, _)) = listings[self.slot].as_ref().filter(|(listed, unit_price)| {
            *unit_price == self.unit_price
                && listed.is_same_item(&self.listed)
                && listed.get_quantity() >= self.quantity
        }) else {
            return Err("That listing has changed. Cancel and select it again.");
        };
        let total = self.total().ok_or("The total price is too large.")?;
        let store_entity_id = view.target.id;
        let mut item = if let Some(source) = self.source {
            inventory
                .get_item(source)
                .filter(|item| item.is_same_item(listed) && item.get_quantity() >= self.quantity)
                .ok_or("That item is no longer available in your inventory.")?
                .clone()
        } else {
            if inventory.money.0 < total {
                return Err("You do not have enough Zuly.");
            }
            listed.clone()
        };
        if let Item::Stackable(stack) = &mut item {
            stack.quantity = self.quantity;
        }
        Ok(if let Some(source) = self.source {
            ClientMessage::PersonalStoreSellItem {
                store_entity_id,
                items: vec![(source, self.slot as u8, item)],
            }
        } else {
            ClientMessage::PersonalStoreBuyItem {
                store_entity_id,
                store_slot_index: self.slot,
                buy_item: item,
            }
        })
    }
}

pub fn ui_personal_store_system(
    mut egui: EguiContexts,
    mut state: Local<UiPersonalStoreState>,
    mut dnd: ResMut<UiStateDragAndDrop>,
    mut windows: ResMut<UiStateWindows>,
    mut events: EventReader<PersonalStoreEvent>,
    mut browser_events: EventReader<RoseBrowserEvent>,
    mut chat: EventWriter<ChatboxEvent>,
    stores: Query<(&ClientEntity, Ref<PersonalStore>, &Position)>,
    player: Query<(Entity, &Position, &Inventory, Option<&Dead>), With<PlayerCharacter>>,
    player_tooltip: Query<PlayerTooltipQuery, With<PlayerCharacter>>,
    connection: Option<Res<GameConnection>>,
    ui_resources: Res<UiResources>,
    game_data: Res<GameData>,
    #[cfg(feature = "rmlui")] mut rml_port: Option<ResMut<RmlUiPort>>,
) {
    let Some((connection, (entity, position, inventory, dead))) = connection
        .filter(|conn| !conn.client_message_tx.is_closed())
        .zip(player.get_single().ok())
    else {
        *state = Default::default();
        events.clear();
        browser_events.clear();
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            rml::hide(egui.ctx_mut(), &mut port.personal_store);
        }
        return;
    };
    if state.player != Some(entity) {
        *state = UiPersonalStoreState {
            player: Some(entity),
            ..Default::default()
        };
    }

    let store_at = |other| {
        let (client, store, other_position) = stores.get(other).ok()?;
        (other != entity
            && dead.is_none()
            && can_encode_store_id(client.id)
            && position
                .position
                .xy()
                .distance(other_position.position.xy())
                <= STORE_RANGE)
            .then_some((
                StoreTarget {
                    entity: other,
                    id: client.id,
                },
                store,
            ))
    };
    let unchanged = |target: StoreTarget| {
        store_at(target.entity).is_some_and(|(live, store)| live == target && !store.is_changed())
    };
    if state
        .view
        .as_ref()
        .is_some_and(|view| !unchanged(view.target))
    {
        state.view = None;
    }
    if let Some(request) = state.requested.as_mut() {
        request.valid &= unchanged(request.target);
    }
    for RoseBrowserEvent(message) in browser_events.iter() {
        if let ServerMessage::CraftShopInfo {
            store_entity_id, ..
        } = message
        {
            if state
                .requested
                .as_ref()
                .is_some_and(|request| request.target.id == *store_entity_id)
            {
                // The artisan system handles this response to the same list request.
                state.requested = None;
            }
        }
    }
    for event in events.iter() {
        match event {
            PersonalStoreEvent::OpenEntityStore(entity) => {
                if let Some((target, _)) = store_at(*entity) {
                    state.open(target);
                }
            }
            PersonalStoreEvent::SetItemList {
                sell_items,
                buy_items,
            } => {
                state.receive_list(sell_items, buy_items);
            }
            PersonalStoreEvent::UpdateBuyList { entity, item_list } => {
                if let Some(view) = state
                    .view
                    .as_mut()
                    .filter(|view| view.target.entity == *entity)
                {
                    update_listings(&mut view.buy_items, item_list);
                }
            }
            PersonalStoreEvent::UpdateSellList { entity, item_list } => {
                if let Some(view) = state
                    .view
                    .as_mut()
                    .filter(|view| view.target.entity == *entity)
                {
                    update_listings(&mut view.sell_items, item_list);
                }
            }
            PersonalStoreEvent::BuyItem { .. } => {} // Orders must go through the live confirmation below.
        }
    }
    if state
        .requested
        .as_ref()
        .is_some_and(|req| req.sent.elapsed() >= LIST_TIMEOUT)
    {
        state.requested = None;
        state.queued = None;
        chat.send(ChatboxEvent::System(
            "No reply from this store. Open it again to retry.".into(),
        ));
    }
    if state.requested.is_none() {
        if let Some(target) = state.queued.take() {
            if store_at(target.entity).is_some_and(|(live, _)| live == target)
                && connection
                    .client_message_tx
                    .send(ClientMessage::PersonalStoreListItems {
                        store_entity_id: target.id,
                    })
                    .is_ok()
            {
                state.requested = Some(ListRequest {
                    target,
                    sent: Instant::now(),
                    valid: true,
                });
            }
        }
    }

    let Some((view, store)) = state.view.as_mut().and_then(|view| {
        let (_, store) = store_at(view.target.entity)?;
        Some((view, store))
    }) else {
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            rml::hide(egui.ctx_mut(), &mut port.personal_store);
        }
        return;
    };
    let tooltip = player_tooltip.get_single().ok();
    let ctx = egui.ctx_mut();
    let interactive = !ui_modal_open(ctx, &windows) && dnd.inventory_transfer.is_none();
    #[cfg(feature = "rmlui")]
    if let Some(port) = rml_port.as_deref_mut() {
        if port.personal_store.ready {
            let enabled = interactive
                && !port.native_pointer_blocked()
                && !native_ui_blocks_rml_pointer(ctx, &windows, &dnd, port);
            if !rml::present(
                ctx,
                &mut port.personal_store,
                view,
                &store.title,
                enabled,
                rml::Inputs {
                    game_data: &game_data,
                    ui_resources: &ui_resources,
                    inventory,
                    tooltip: tooltip.as_ref(),
                    connection: &connection,
                    windows: &mut windows,
                    dnd: &mut dnd,
                },
            ) {
                state.view = None;
            }
            return;
        }
        rml::hide(ctx, &mut port.personal_store);
    }
    let mut open = true;
    egui::Window::new(&store.title)
        .id(egui::Id::new("rosebrowser_personal_store"))
        .frame(panel())
        .resizable(false)
        .enabled(interactive)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.add_enabled_ui(view.order.is_none(), |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut view.tab, Tab::ForSale, "For sale");
                    ui.selectable_value(&mut view.tab, Tab::Wanted, "Wanted");
                    if !windows.inventory_open && ui.add(button("Open inventory")).clicked() {
                        windows.inventory_open = true;
                    }
                });
                let body = ui.group(|ui| {
                    ui.label(match view.tab {
                        Tab::ForSale => "Double-click an item to prepare a purchase.",
                        Tab::Wanted => "Drop an inventory item here to prepare a sale.",
                    });
                    draw_listings(
                        ui,
                        view.listings(),
                        tooltip.as_ref(),
                        &ui_resources,
                        &game_data,
                        &mut dnd,
                    )
                });
                if ui.is_enabled() {
                    match view.tab {
                        Tab::ForSale => {
                            if let Some(slot) = body.inner {
                                view.stage_buy(slot);
                            }
                        }
                        Tab::Wanted
                            if ui.rect_contains_pointer(body.response.rect)
                                && ui.input(primary_drag_released) =>
                        {
                            view.accept_sale_drop(&mut dnd, inventory, &game_data.items);
                        }
                        Tab::Wanted => {}
                    }
                }
            });
            if let Some(mut order) = view.order.take() {
                ui.separator();
                let verb = if order.source.is_some() {
                    "Sell"
                } else {
                    "Buy"
                };
                let item = game_data
                    .items
                    .get_base_item(order.listed.get_item_reference());
                ui.label(format!(
                    "{verb} {}",
                    item.map_or("item", |data| data.name.as_str())
                ));
                ui.horizontal(|ui| {
                    ui.label("Quantity:");
                    ui.add_enabled(
                        order.max_quantity > 1,
                        egui::DragValue::new(&mut order.quantity)
                            .clamp_range(1..=order.max_quantity),
                    );
                    if let Some(total) = order.total() {
                        ui.label(format!("Total: {total} Zuly"));
                    }
                });
                let message = order.message(view, inventory);
                if let Err(error) = message.as_ref() {
                    ui.label(*error);
                }
                let mut keep = true;
                ui.horizontal(|ui| {
                    let confirm = if order.source.is_some() {
                        "Confirm sale"
                    } else {
                        "Confirm purchase"
                    };
                    if ui.add_enabled(message.is_ok(), button(confirm)).clicked() {
                        if let Ok(message) = message {
                            if connection.client_message_tx.send(message).is_ok() {
                                keep = false;
                            }
                        }
                    }
                    if ui.add(button("Cancel")).clicked() {
                        keep = false;
                    }
                });
                if keep {
                    view.order = Some(order);
                }
            }
            if let Some(notice) = view.notice {
                ui.label(notice);
            }
        });
    if !open {
        state.view = None;
    }
}

fn draw_listings(
    ui: &mut egui::Ui,
    listings: &Listings,
    tooltip: Option<&PlayerTooltipQueryItem>,
    ui_resources: &UiResources,
    game_data: &GameData,
    dnd: &mut UiStateDragAndDrop,
) -> Option<usize> {
    let mut clicked = None;
    let plain = ui.input(|input| plain_slot_gesture(input.modifiers));
    egui::Grid::new("personal_store_listings")
        .min_col_width(60.0)
        .show(ui, |ui| {
            for (index, entry) in listings.iter().enumerate() {
                ui.vertical_centered(|ui| {
                    let mut unused_drop = None;
                    let response = ui.add(
                        DragAndDropSlot::with_item(
                            DragAndDropId::NotDraggable,
                            entry.as_ref().map(|(item, _)| item),
                            None,
                            game_data,
                            ui_resources,
                            |_| false,
                            &mut dnd.dragged_item,
                            &mut unused_drop,
                            [40.0, 40.0],
                        )
                        .native(false),
                    );
                    if let Some((item, price)) = entry {
                        if plain && response.double_clicked() {
                            clicked = Some(index);
                        }
                        response.on_hover_ui(|ui| {
                            ui_add_item_tooltip(ui, game_data, tooltip, item);
                            ui.label(format!("{} Zuly each", price.0));
                        });
                        ui.label(egui::RichText::new(price.0.to_string()).small());
                    }
                });
                if index % 5 == 4 {
                    ui.end_row();
                }
            }
        });
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_data::{ItemReference, ItemType, StackableItem};

    const SOURCE: ItemSlot = ItemSlot::Inventory(InventoryPageType::Materials, 2);

    fn material(quantity: u32) -> Item {
        Item::Stackable(
            StackableItem::new(ItemReference::new(ItemType::Material, 1), quantity).unwrap(),
        )
    }

    fn view(sell: &[(u8, Item, Money)], buy: &[(u8, Item, Money)]) -> StoreView {
        StoreView::new(
            StoreTarget {
                entity: Entity::from_raw(1),
                id: ClientEntityId(42),
            },
            sell,
            buy,
        )
    }

    #[test]
    fn a_late_snapshot_is_not_shown_for_a_different_vendor() {
        let first = view(&[], &[]).target;
        let second = StoreTarget {
            entity: Entity::from_raw(2),
            id: ClientEntityId(43),
        };
        let mut state = UiPersonalStoreState {
            requested: Some(ListRequest {
                target: first,
                sent: Instant::now(),
                valid: true,
            }),
            ..Default::default()
        };
        let listings = [(0, material(1), Money(10))];
        state.open(second);
        state.receive_list(&listings, &[]);
        assert!(state.view.is_none());
        assert!(state.queued == Some(second));
        state.requested = state.queued.take().map(|target| ListRequest {
            target,
            sent: Instant::now(),
            valid: true,
        });
        state.receive_list(&listings, &[]);
        assert!(state.view.is_some_and(|view| view.target == second));
    }

    #[test]
    fn purchase_uses_confirmed_quantity_and_rechecks_list_price_and_balance() {
        let mut view = view(&[(5, material(10), Money(50))], &[]);
        view.stage_buy(5);
        let mut order = view.order.take().unwrap();
        order.quantity = 3;
        let mut inventory = Inventory {
            money: Money(150),
            ..Default::default()
        };
        assert!(
            matches!(order.message(&view, &inventory), Ok(ClientMessage::PersonalStoreBuyItem {
            store_entity_id: ClientEntityId(42), store_slot_index: 5, buy_item,
        }) if buy_item == material(3))
        );
        inventory.money = Money(149);
        assert!(order.message(&view, &inventory).is_err());
        inventory.money = Money(150);
        view.sell_items[5] = Some((material(10), Money(51)));
        assert!(order.message(&view, &inventory).is_err());
        view.sell_items[5] = Some((material(2), Money(50)));
        assert!(order.message(&view, &inventory).is_err());
    }

    #[test]
    fn sale_picks_the_best_matching_wish_and_uses_live_inventory() {
        let mut inventory = Inventory::default();
        *inventory.get_item_slot_mut(SOURCE).unwrap() = Some(material(7));
        let mut view = view(
            &[],
            &[
                (3, material(99), Money(45)),
                (19, material(4), Money(75)),
                (20, material(9), Money(75)),
            ],
        );
        view.stage_sale(SOURCE, inventory.get_item(SOURCE).unwrap());
        let mut order = view.order.take().unwrap();
        assert_eq!((order.slot, order.max_quantity), (19, 4));
        order.quantity = 4;
        let message = order.message(&view, &inventory).unwrap();
        let encoded = encode_personal_store_client(&message).unwrap();
        let sale = PacketClientPersonalStoreSellItem::try_from(&encoded).unwrap();
        assert_eq!(sale.store_entity_id, ClientEntityId(42));
        assert_eq!(sale.items, vec![(SOURCE, 19, material(4))]);
        *inventory.get_item_slot_mut(SOURCE).unwrap() = Some(material(3));
        assert!(order.message(&view, &inventory).is_err());
        update_listings(&mut view.buy_items, &[(19, None)]);
        assert!(order.message(&view, &inventory).is_err());
    }

    #[test]
    fn sale_codec_leaves_other_messages_alone_and_rejects_unrepresentable_slots() {
        assert!(
            encode_personal_store_client(&ClientMessage::PersonalStoreListItems {
                store_entity_id: ClientEntityId(42)
            })
            .is_none()
        );
        for source in [
            ItemSlot::Inventory(InventoryPageType::ItemMall, 0),
            ItemSlot::Inventory(InventoryPageType::Equipment, INVENTORY_PAGE_SIZE),
        ] {
            assert!(
                encode_personal_store_client(&ClientMessage::PersonalStoreSellItem {
                    store_entity_id: ClientEntityId(42),
                    items: vec![(source, 0, material(1))]
                })
                .is_none()
            );
        }
    }
}
