use std::time::{Duration, Instant};

use bevy::{
    math::Vec3Swizzles,
    prelude::{Entity, Event, EventReader, EventWriter, Local, Query, Res, ResMut, With},
};
use bevy_egui::{egui, EguiContexts};
use rose_data::{Item, ItemDatabase};
use rose_game_common::{
    components::{Inventory, InventoryPageType, ItemSlot, Money, INVENTORY_PAGE_SIZE},
    messages::{
        client::ClientMessage,
        server::{ServerMessage, TradeCancelReason},
        ClientEntityId,
    },
};
use rose_network_common::Packet;
use rose_network_irose::{
    game_client_packets::{PacketClientTradeP2P, PacketClientTradeP2PItem, TRADE_MONEY_SLOT_NO},
    game_server_packets::{PacketServerTradeP2P, PacketServerTradeP2PItem, ServerPackets},
};

use crate::{
    components::{
        ClientEntity, ClientEntityName, ClientEntityType, Dead, PersonalStore, PlayerCharacter,
        Position,
    },
    events::ChatboxEvent,
    resources::{ClientEntityList, GameConnection, GameData, UiResources},
    ui::{
        rose_style::{button, panel},
        ui_add_item_tooltip, ui_modal_open, DragAndDropId, DragAndDropSlot, UiStateDragAndDrop,
        UiStateWindows,
    },
};

use super::RoseBrowserEvent;

const ITEM_SLOTS: usize = TRADE_MONEY_SLOT_NO as usize;
const TRADE_RANGE: f32 = 6000.0;
const INVITE_TIMEOUT: Duration = Duration::from_secs(30);

fn valid_id(id: ClientEntityId) -> bool {
    id.0 != 0 && u16::try_from(id.0).is_ok()
}

fn inventory_slot(slot: ItemSlot) -> bool {
    matches!(slot, ItemSlot::Inventory(page, index)
        if page != InventoryPageType::ItemMall && index < INVENTORY_PAGE_SIZE)
}

pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    use PacketClientTradeP2P as Action;
    let action = match message {
        ClientMessage::TradeRequest { target_entity_id } if valid_id(*target_entity_id) => {
            Action::Request(*target_entity_id)
        }
        ClientMessage::TradeAccept { target_entity_id } if valid_id(*target_entity_id) => {
            Action::Accept(*target_entity_id)
        }
        ClientMessage::TradeReject { target_entity_id } if valid_id(*target_entity_id) => {
            Action::Reject(*target_entity_id)
        }
        ClientMessage::TradeCancel => Action::Cancel,
        ClientMessage::TradeCheckReady { ready: true } => Action::CheckReady,
        ClientMessage::TradeCheckReady { ready: false } => Action::UncheckReady,
        ClientMessage::TradeConfirm => Action::Done,
        ClientMessage::TradeSetItem {
            trade_slot,
            item_slot,
            quantity,
        } if *trade_slot < ITEM_SLOTS => {
            let item_slot = item_slot.filter(|_| *quantity > 0);
            if item_slot.is_some_and(|slot| !inventory_slot(slot)) {
                return None;
            }
            return Some(Packet::from(&PacketClientTradeP2PItem {
                trade_slot: *trade_slot as i8,
                item_slot,
                quantity: item_slot.map_or(0, |_| *quantity),
            }));
        }
        ClientMessage::TradeSetMoney { money } => {
            return Some(Packet::from(&PacketClientTradeP2PItem {
                trade_slot: TRADE_MONEY_SLOT_NO,
                item_slot: None,
                quantity: u32::try_from(money.0).ok()?,
            }));
        }
        _ => return None,
    };
    Some(Packet::from(&action))
}

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    use PacketServerTradeP2P as Action;
    Ok(Some(match packet.command {
        command if command == ServerPackets::TradeP2P as u16 => match Action::try_from(packet)? {
            Action::Request(entity_id) => ServerMessage::TradeRequest { entity_id },
            Action::Accept(entity_id) => ServerMessage::TradeAccept { entity_id },
            Action::Cancelled(entity_id, code) => ServerMessage::TradeCancelled {
                entity_id,
                // The server serializes TradeCancelReason as a u8.
                reason: match code {
                    0 => TradeCancelReason::Rejected,
                    1 => TradeCancelReason::TooFarAway,
                    2 => TradeCancelReason::TargetBusy,
                    3 => TradeCancelReason::TargetInvalid,
                    4 => TradeCancelReason::ItemNoLongerValid,
                    _ => anyhow::bail!("Unknown trade cancellation reason: {code}"),
                },
            },
            Action::CheckReady(entity_id, ready) => {
                ServerMessage::TradeCheckReady { entity_id, ready }
            }
            // The wire Done is only a marker. The base codec already applies
            // the preceding inventory and balance update (0x717).
            Action::Done => ServerMessage::TradeDone {
                money: Money(0),
                items: Vec::new(),
            },
        },
        command if command == ServerPackets::TradeP2PItem as u16 => {
            let PacketServerTradeP2PItem {
                trade_slot,
                item,
                money,
            } = packet.try_into()?;
            let trade_slot = usize::from(trade_slot);
            match (trade_slot, item, money) {
                (ITEM_SLOTS, None, money) => ServerMessage::TradeSetMoney {
                    money: money.unwrap_or_default(),
                },
                (slot, item, None) if slot < ITEM_SLOTS => ServerMessage::TradeSetItem {
                    trade_slot: slot,
                    item,
                },
                _ => anyhow::bail!("Invalid trade slot or item kind: {trade_slot}"),
            }
        }
        _ => return Ok(None),
    }))
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::TradeRequest { .. }
            | ServerMessage::TradeAccept { .. }
            | ServerMessage::TradeCancelled { .. }
            | ServerMessage::TradeSetItem { .. }
            | ServerMessage::TradeSetMoney { .. }
            | ServerMessage::TradeCheckReady { .. }
            | ServerMessage::TradeDone { .. }
    )
}

#[derive(Event)]
pub struct TradeRequestEvent(Entity);

impl TradeRequestEvent {
    pub fn new(target: Entity) -> Self {
        Self(target)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Peer {
    entity: Entity,
    id: ClientEntityId,
}

#[derive(Clone, Copy)]
struct Invite {
    peer: Peer,
    started: Instant,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Incoming(Invite),
    Awaiting(Invite),
    Active(Box<Trade>),
}

impl Phase {
    fn peer(&self) -> Option<Peer> {
        match self {
            Self::Idle => None,
            Self::Incoming(invite) | Self::Awaiting(invite) => Some(invite.peer),
            Self::Active(trade) => Some(trade.peer),
        }
    }

    fn receive(
        &mut self,
        message: &ServerMessage,
        connection: &GameConnection,
        peer_by_id: impl Fn(ClientEntityId) -> Option<Peer>,
    ) -> Option<&'static str> {
        match message {
            ServerMessage::TradeRequest { entity_id } if matches!(self, Self::Idle) => {
                if let Some(peer) = peer_by_id(*entity_id) {
                    *self = Self::Incoming(Invite {
                        peer,
                        started: Instant::now(),
                    });
                }
            }
            ServerMessage::TradeAccept { entity_id } => {
                if let Self::Awaiting(invite) = self {
                    if peer_by_id(*entity_id) == Some(invite.peer) {
                        *self = Self::Active(Box::new(Trade::new(invite.peer)));
                        return None;
                    }
                }
                if !matches!(self, Self::Active(_)) {
                    // A late accept can still create a trade on the server.
                    send(connection, ClientMessage::TradeCancel);
                }
            }
            ServerMessage::TradeCancelled { entity_id, reason }
                if self.peer().is_some_and(|peer| peer.id == *entity_id) =>
            {
                *self = Self::Idle;
                return Some(match reason {
                    TradeCancelReason::Rejected => "Trade cancelled by the other player.",
                    TradeCancelReason::TooFarAway => {
                        "Trade cancelled: the other player is too far away."
                    }
                    TradeCancelReason::TargetBusy => "Trade cancelled: a player is busy.",
                    TradeCancelReason::TargetInvalid => {
                        "Trade cancelled: the other player is no longer available."
                    }
                    TradeCancelReason::ItemNoLongerValid => {
                        "Trade cancelled: the server could not validate the offer."
                    }
                });
            }
            ServerMessage::TradeDone { .. } if matches!(self, Self::Active(_)) => {
                *self = Self::Idle;
                return Some("Trade complete.");
            }
            _ => {
                if let Self::Active(trade) = self {
                    trade.receive_offer(message);
                }
            }
        }
        None
    }
}

struct Staged {
    source: ItemSlot,
    item: Item,
}

impl Staged {
    fn available(&self, inventory: &Inventory, quantity: u32) -> bool {
        quantity > 0
            && inventory.get_item(self.source).is_some_and(|item| {
                item.is_same_item(&self.item) && item.get_quantity() >= quantity
            })
    }
}

struct Draft {
    trade_slot: usize,
    staged: Staged,
    quantity: u32,
}

struct Trade {
    peer: Peer,
    ours: [Option<Staged>; ITEM_SLOTS],
    theirs: [Option<Item>; ITEM_SLOTS],
    our_money: Money,
    their_money: Money,
    money_input: i64,
    ready: bool,
    peer_ready: bool,
    confirm_sent: bool,
    peer_changed: bool,
    draft: Option<Draft>,
    notice: Option<&'static str>,
}

impl Trade {
    fn new(peer: Peer) -> Self {
        Self {
            peer,
            ours: Default::default(),
            theirs: Default::default(),
            our_money: Money(0),
            their_money: Money(0),
            money_input: 0,
            ready: false,
            peer_ready: false,
            confirm_sent: false,
            peer_changed: false,
            draft: None,
            notice: None,
        }
    }

    fn receive_offer(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::TradeSetItem { trade_slot, item } => {
                if let Some(slot) = self.theirs.get_mut(*trade_slot) {
                    self.peer_changed |= *slot != *item;
                    slot.clone_from(item);
                }
            }
            ServerMessage::TradeSetMoney { money } => {
                self.peer_changed |= self.their_money != *money;
                self.their_money = *money;
            }
            ServerMessage::TradeCheckReady { entity_id, ready } if *entity_id == self.peer.id => {
                self.peer_ready = *ready;
                if !ready {
                    self.confirm_sent = false;
                }
            }
            _ => {}
        }
    }

    fn editable(&self) -> bool {
        !self.ready && !self.confirm_sent
    }

    fn stageable(&self, slot: usize, source: ItemSlot) -> bool {
        self.editable()
            && inventory_slot(source)
            && self.ours[slot].is_none()
            && !self
                .ours
                .iter()
                .flatten()
                .any(|entry| entry.source == source)
    }

    fn offer(&mut self, draft: &Draft, inventory: &Inventory, connection: &GameConnection) -> bool {
        let source = draft.staged.source;
        if !self.stageable(draft.trade_slot, source)
            || !draft.staged.available(inventory, draft.quantity)
            || !send(
                connection,
                ClientMessage::TradeSetItem {
                    trade_slot: draft.trade_slot,
                    item_slot: Some(source),
                    quantity: draft.quantity,
                },
            )
        {
            return false;
        }
        let mut item = draft.staged.item.clone();
        if let Item::Stackable(stack) = &mut item {
            stack.quantity = draft.quantity;
        }
        self.ours[draft.trade_slot] = Some(Staged { source, item });
        true
    }

    fn offer_whole_stack(&mut self, staged: Staged, inventory: &Inventory, connection: &GameConnection) {
        if self.draft.is_some() {
            return;
        }
        let Some(trade_slot) = self.ours.iter().position(Option::is_none) else {
            return;
        };
        let draft = Draft {
            trade_slot,
            quantity: staged.item.get_quantity(),
            staged,
        };
        if self.offer(&draft, inventory, connection) {
            self.notice = None;
        }
    }

    fn offer_is_live(&self, inventory: &Inventory) -> bool {
        self.our_money <= inventory.money
            && self
                .ours
                .iter()
                .flatten()
                .all(|entry| entry.available(inventory, entry.item.get_quantity()))
    }

    fn can_ready(&self, inventory: &Inventory) -> bool {
        self.editable()
            && self.draft.is_none()
            && self.money_input == self.our_money.0
            && self.offer_is_live(inventory)
    }

    fn set_ready(&mut self, ready: bool, inventory: &Inventory, connection: &GameConnection) {
        if (if ready {
            self.can_ready(inventory)
        } else {
            self.ready
        }) && send(connection, ClientMessage::TradeCheckReady { ready })
        {
            self.ready = ready;
            self.confirm_sent = false;
        }
    }

    fn can_confirm(&self, inventory: &Inventory) -> bool {
        self.ready
            && self.peer_ready
            && !self.confirm_sent
            && !self.peer_changed
            && self.offer_is_live(inventory)
    }

    fn confirm(&mut self, inventory: &Inventory, connection: &GameConnection) {
        if self.can_confirm(inventory) && send(connection, ClientMessage::TradeConfirm) {
            self.confirm_sent = true;
        }
    }

    fn clear_slot(&mut self, trade_slot: usize, connection: &GameConnection) {
        if self.editable()
            && self.ours[trade_slot].is_some()
            && send(
                connection,
                ClientMessage::TradeSetItem {
                    trade_slot,
                    item_slot: None,
                    quantity: 0,
                },
            )
        {
            self.ours[trade_slot] = None;
        }
    }

    fn reconcile(&mut self, inventory: &Inventory, connection: &GameConnection) {
        let invalid = !self.offer_is_live(inventory);
        if self.ready && (self.peer_changed || invalid) {
            self.set_ready(false, inventory, connection);
            self.notice = Some("An offer changed. Review it before marking yourself ready again.");
        }
        self.peer_changed = false;
        if invalid && self.editable() {
            for index in 0..ITEM_SLOTS {
                if self.ours[index]
                    .as_ref()
                    .is_some_and(|entry| !entry.available(inventory, entry.item.get_quantity()))
                {
                    self.clear_slot(index, connection);
                }
            }
            if self.our_money > inventory.money
                && send(connection, ClientMessage::TradeSetMoney { money: Money(0) })
            {
                self.our_money = Money(0);
                self.money_input = 0;
            }
            self.notice = Some("Unavailable items or Zuly were removed from your offer.");
        }
    }
}

fn send(connection: &GameConnection, message: ClientMessage) -> bool {
    connection.client_message_tx.send(message).is_ok()
}

pub(super) fn ui_system(
    mut egui: EguiContexts,
    mut state: Local<TradeUi>,
    mut events: EventReader<RoseBrowserEvent>,
    mut requests: EventReader<TradeRequestEvent>,
    mut chat: EventWriter<ChatboxEvent>,
    mut dnd: ResMut<UiStateDragAndDrop>,
    mut windows: ResMut<UiStateWindows>,
    connection: Option<Res<GameConnection>>,
    entities: Res<ClientEntityList>,
    player: Query<
        (
            Entity,
            &Position,
            &Inventory,
            Option<&Dead>,
            Option<&PersonalStore>,
        ),
        With<PlayerCharacter>,
    >,
    peers: Query<(
        &ClientEntity,
        Option<&ClientEntityName>,
        &Position,
        Option<&Dead>,
        Option<&PersonalStore>,
    )>,
    data: Res<GameData>,
    ui_resources: Res<UiResources>,
) {
    let mut whole_stack_request = dnd.trade_stack_request.take();
    dnd.trade_open = false;
    let Some((connection, (entity, position, inventory, dead, store))) = connection
        .filter(|conn| !conn.client_message_tx.is_closed())
        .zip(player.get_single().ok())
    else {
        *state = Default::default();
        events.clear();
        requests.clear();
        return;
    };
    if state.player != Some(entity) {
        whole_stack_request = None;
        *state = TradeUi {
            player: Some(entity),
            ..Default::default()
        };
    }
    let peer_at = |other| {
        let (client, _, other_position, other_dead, other_store) = peers.get(other).ok()?;
        (other != entity
            && dead.is_none()
            && store.is_none()
            && other_dead.is_none()
            && other_store.is_none()
            && matches!(client.entity_type, ClientEntityType::Character)
            && valid_id(client.id)
            && position
                .position
                .xy()
                .distance(other_position.position.xy())
                <= TRADE_RANGE)
            .then_some(Peer {
                entity: other,
                id: client.id,
            })
    };
    let peer_by_id = |id: ClientEntityId| {
        let other = entities.client_entities.get(id.0).copied().flatten()?;
        peer_at(other).filter(|peer| peer.id == id)
    };
    for RoseBrowserEvent(message) in events.iter() {
        if let Some(notice) = state.phase.receive(message, &connection, peer_by_id) {
            chat.send(ChatboxEvent::System(notice.into()));
        }
    }
    if state
        .phase
        .peer()
        .is_some_and(|peer| peer_at(peer.entity) != Some(peer))
    {
        if matches!(state.phase, Phase::Active(_)) {
            send(&connection, ClientMessage::TradeCancel);
        }
        state.phase = Phase::Idle;
        chat.send(ChatboxEvent::System(
            "The trade partner is no longer available.".into(),
        ));
    }
    if matches!(&state.phase, Phase::Incoming(invite) | Phase::Awaiting(invite) if invite.started.elapsed() >= INVITE_TIMEOUT)
    {
        state.phase = Phase::Idle;
        chat.send(ChatboxEvent::System(
            "Trade invitation expired locally.".into(),
        ));
    }
    for &TradeRequestEvent(target) in requests.iter() {
        if !matches!(state.phase, Phase::Idle) {
            continue;
        }
        if let Some(peer) = peer_at(target) {
            if send(
                &connection,
                ClientMessage::TradeRequest {
                    target_entity_id: peer.id,
                },
            ) {
                state.phase = Phase::Awaiting(Invite {
                    peer,
                    started: Instant::now(),
                });
            }
        } else {
            chat.send(ChatboxEvent::System(
                "Select a nearby player who can trade.".into(),
            ));
        }
    }

    let Some(peer) = state.phase.peer() else {
        return;
    };
    let name = peers
        .get(peer.entity)
        .ok()
        .and_then(|(_, name, _, _, _)| name)
        .map_or_else(
            || format!("Player #{}", peer.id.0),
            |name| name.name.clone(),
        );
    if let Phase::Active(trade) = &mut state.phase {
        trade.reconcile(inventory, &connection);
        if let Some(source) = whole_stack_request.filter(|_| {
            trade.editable() && trade.draft.is_none() && windows.inventory_open
                && !ui_modal_open(egui.ctx_mut(), &windows)
        }) {
            if let Some(item) = exchangeable_item(source, inventory, &data.items) {
                trade.offer_whole_stack(Staged { source, item }, inventory, &connection);
            } else {
                trade.notice = Some("This item cannot be exchanged.");
            }
        }
    }
    let mut open = true;
    let mut cancel = false;
    let mut accepted = false;
    egui::Window::new(format!("Trade with {name}"))
        .id(egui::Id::new("rosebrowser_trade"))
        .frame(panel())
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(egui.ctx_mut(), |ui| match &mut state.phase {
            Phase::Idle => {}
            Phase::Incoming(_) => {
                ui.label(format!("{name} wants to trade with you."));
                ui.horizontal(|ui| {
                    accepted = ui.add(button("Accept")).clicked();
                    cancel = ui.add(button("Decline")).clicked();
                });
            }
            Phase::Awaiting(_) => {
                ui.label("Waiting for the server to open the trade…");
                cancel = ui.add(button("Dismiss")).clicked();
            }
            Phase::Active(trade) => {
                cancel = draw_trade(
                    ui,
                    trade,
                    inventory,
                    &connection,
                    &mut dnd,
                    &mut windows,
                    &data,
                    &ui_resources,
                );
            }
        });
    if !open || cancel {
        match state.phase {
            Phase::Incoming(_) => {
                send(
                    &connection,
                    ClientMessage::TradeReject {
                        target_entity_id: peer.id,
                    },
                );
            }
            Phase::Active(_) => {
                send(&connection, ClientMessage::TradeCancel);
            }
            // The server does not cancel invitations before a trade exists.
            Phase::Awaiting(_) | Phase::Idle => {}
        }
        state.phase = Phase::Idle;
    } else if accepted
        && send(
            &connection,
            ClientMessage::TradeAccept {
                target_entity_id: peer.id,
            },
        )
    {
        state.phase = Phase::Awaiting(Invite {
            peer,
            started: Instant::now(),
        });
    }
    dnd.trade_open = matches!(state.phase, Phase::Active(_));
}

#[derive(Default)]
pub(super) struct TradeUi {
    player: Option<Entity>,
    phase: Phase,
}

fn exchangeable_item(
    source: ItemSlot,
    inventory: &Inventory,
    items: &ItemDatabase,
) -> Option<Item> {
    let item = inventory.get_item(source)?;
    items
        .get_use_restriction(item.get_item_reference())
        .can_drop_or_exchange()
        .then(|| item.clone())
}

fn draw_trade(
    ui: &mut egui::Ui,
    trade: &mut Trade,
    inventory: &Inventory,
    connection: &GameConnection,
    dnd: &mut UiStateDragAndDrop,
    windows: &mut UiStateWindows,
    data: &GameData,
    resources: &UiResources,
) -> bool {
    let status = |ready| if ready { "Ready" } else { "Not ready" };
    ui.horizontal(|ui| {
        ui.label(format!("Your offer · {}", status(trade.ready)));
        if !windows.inventory_open && ui.add(button("Open inventory")).clicked() {
            windows.inventory_open = true;
        }
    });
    ui.label("Drop an item into an empty slot. Right-click an offered item to remove it.");
    draw_slots(ui, trade, true, inventory, connection, dnd, data, resources);
    ui.label(format!(
        "Offered: {} Zuly · Available: {}",
        trade.our_money.0, inventory.money.0
    ));
    ui.add_enabled_ui(trade.editable() && trade.draft.is_none(), |ui| {
        ui.horizontal(|ui| {
            ui.add(
                egui::DragValue::new(&mut trade.money_input)
                    .clamp_range(0..=i64::from(u32::MAX))
                    .prefix("Zuly: "),
            );
            let money = Money(trade.money_input);
            if ui
                .add_enabled(
                    money != trade.our_money && money <= inventory.money,
                    button("Set Zuly"),
                )
                .clicked()
                && send(connection, ClientMessage::TradeSetMoney { money })
            {
                trade.our_money = money;
            }
        });
    });
    if let Some(mut draft) = trade.draft.take() {
        let name = data
            .items
            .get_base_item(draft.staged.item.get_item_reference());
        let maximum = draft.staged.item.get_quantity();
        let mut keep = true;
        ui.horizontal(|ui| {
            ui.label(name.map_or("Item", |data| data.name.as_str()));
            ui.add_enabled(
                maximum > 1,
                egui::DragValue::new(&mut draft.quantity).clamp_range(1..=maximum),
            );
            let can_stage = trade.stageable(draft.trade_slot, draft.staged.source)
                && draft.staged.available(inventory, draft.quantity);
            if ui.add_enabled(can_stage, button("Offer item")).clicked()
                && trade.offer(&draft, inventory, connection)
            {
                keep = false;
            }
            if ui.add(button("Cancel item")).clicked() {
                keep = false;
            }
        });
        if keep {
            trade.draft = Some(draft);
        }
    }
    ui.separator();
    ui.label(format!("Their offer · {}", status(trade.peer_ready)));
    draw_slots(
        ui, trade, false, inventory, connection, dnd, data, resources,
    );
    ui.label(format!("Offered: {} Zuly", trade.their_money.0));
    ui.separator();
    ui.label("Once both players are ready, either player can confirm and complete the trade.");
    if let Some(notice) = trade.notice {
        ui.label(notice);
    }
    if trade.confirm_sent {
        ui.label("Waiting for the trade result…");
    }
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                !trade.confirm_sent && (trade.ready || trade.can_ready(inventory)),
                button(if trade.ready { "Unready" } else { "Ready" }),
            )
            .clicked()
        {
            trade.set_ready(!trade.ready, inventory, connection);
            trade.notice = None;
        }
        if ui
            .add_enabled(trade.can_confirm(inventory), button("Confirm trade"))
            .clicked()
        {
            trade.confirm(inventory, connection);
        }
        ui.add(button("Cancel trade")).clicked()
    })
    .inner
}

fn draw_slots(
    ui: &mut egui::Ui,
    trade: &mut Trade,
    ours: bool,
    inventory: &Inventory,
    connection: &GameConnection,
    dnd: &mut UiStateDragAndDrop,
    data: &GameData,
    resources: &UiResources,
) {
    for row in 0..2 {
        ui.horizontal(|ui| {
            for index in row * 5..row * 5 + 5 {
                let editable = ours && trade.editable() && trade.draft.is_none();
                let item = if ours { trade.ours[index].as_ref().map(|entry| &entry.item) } else { trade.theirs[index].as_ref() };
                let mut dropped = None;
                let response = ui.group(|ui| ui.add(DragAndDropSlot::with_item(
                    DragAndDropId::NotDraggable, item, None, data, resources,
                    if editable && item.is_none() {
                        |source| matches!(source, DragAndDropId::Inventory(slot) if inventory_slot(*slot))
                    } else { |_| false },
                    &mut dnd.dragged_item, &mut dropped, [36.0, 36.0],
                ))).inner;
                let remove = editable && response.secondary_clicked();
                if let Some(item) = item {
                    response.on_hover_ui(|ui| ui_add_item_tooltip(ui, data, None, item));
                }
                if remove {
                    trade.clear_slot(index, connection);
                } else if let Some(DragAndDropId::Inventory(source)) = dropped {
                    if !trade.stageable(index, source) {
                        trade.notice = Some("This inventory slot is already offered.");
                    } else if let Some(item) = exchangeable_item(source, inventory, &data.items).filter(|item| item.get_quantity() > 0) {
                        trade.draft = Some(Draft { trade_slot: index, staged: Staged { source, item }, quantity: 1 });
                        trade.notice = None;
                    } else {
                        trade.notice = Some("This item cannot be exchanged.");
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_data::{ItemReference, ItemType, StackableItem};
    use rose_network_common::PacketWriter;
    use rose_network_irose::game_client_packets::ClientPackets;

    const ID: ClientEntityId = ClientEntityId(42);
    const SLOT: ItemSlot = ItemSlot::Inventory(InventoryPageType::Materials, 2);

    fn connection() -> (
        GameConnection,
        tokio::sync::mpsc::UnboundedReceiver<ClientMessage>,
    ) {
        let (client_message_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (_, server_message_rx) = crossbeam_channel::unbounded();
        (
            GameConnection {
                client_message_tx,
                server_message_rx,
            },
            rx,
        )
    }

    fn peer() -> Peer {
        Peer {
            entity: Entity::from_raw(1),
            id: ID,
        }
    }

    fn material(quantity: u32) -> Item {
        Item::Stackable(
            StackableItem::new(ItemReference::new(ItemType::Material, 1), quantity).unwrap(),
        )
    }

    #[test]
    fn whole_stack_offer_is_sent_once_without_a_draft_or_trade_confirmation() {
        let (connection, mut packets) = connection();
        let mut inventory = Inventory::default();
        let item = material(42);
        inventory.materials.slots[2] = Some(item.clone());
        let mut trade = Trade::new(peer());
        let stack = || Staged { source: SLOT, item: item.clone() };
        trade.ready = true;
        trade.offer_whole_stack(stack(), &inventory, &connection);
        assert!(packets.try_recv().is_err());
        trade.ready = false;
        trade.offer_whole_stack(stack(), &inventory, &connection);
        trade.offer_whole_stack(stack(), &inventory, &connection);
        assert!(matches!(
            packets.try_recv().unwrap(),
            ClientMessage::TradeSetItem { trade_slot: 0, item_slot: Some(SLOT), quantity: 42 }
        ));
        assert!(packets.try_recv().is_err());
        assert_eq!(trade.ours[0].as_ref().unwrap().item.get_quantity(), 42);
        assert!(trade.draft.is_none());
        assert!(!trade.ready && !trade.confirm_sent);
    }

    #[test]
    fn encodes_trade_actions_and_preserves_wire_widths() {
        for (message, bytes) in [
            (
                ClientMessage::TradeRequest {
                    target_entity_id: ID,
                },
                [0, 42, 0, 0],
            ),
            (
                ClientMessage::TradeAccept {
                    target_entity_id: ID,
                },
                [1, 42, 0, 0],
            ),
            (
                ClientMessage::TradeReject {
                    target_entity_id: ID,
                },
                [2, 42, 0, 0],
            ),
            (ClientMessage::TradeCancel, [3, 0, 0, 0]),
            (ClientMessage::TradeCheckReady { ready: true }, [4, 0, 0, 0]),
            (
                ClientMessage::TradeCheckReady { ready: false },
                [5, 0, 0, 0],
            ),
            (ClientMessage::TradeConfirm, [6, 0, 0, 0]),
        ] {
            let packet = encode_client(&message).unwrap();
            assert_eq!(packet.command, ClientPackets::TradeP2P as u16);
            assert_eq!(packet.data.as_ref(), bytes);
        }
        let item = PacketClientTradeP2PItem::try_from(
            &encode_client(&ClientMessage::TradeSetItem {
                trade_slot: 9,
                item_slot: Some(SLOT),
                quantity: 2,
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            (item.trade_slot, item.item_slot, item.quantity),
            (9, Some(SLOT), 2)
        );
        let clear = PacketClientTradeP2PItem::try_from(
            &encode_client(&ClientMessage::TradeSetItem {
                trade_slot: 9,
                item_slot: None,
                quantity: 0,
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            (clear.trade_slot, clear.item_slot, clear.quantity),
            (9, None, 0)
        );
        let money = PacketClientTradeP2PItem::try_from(
            &encode_client(&ClientMessage::TradeSetMoney {
                money: Money(i64::from(u32::MAX)),
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            (money.trade_slot, money.item_slot, money.quantity),
            (TRADE_MONEY_SLOT_NO, None, u32::MAX)
        );
    }

    #[test]
    fn rejects_invalid_outgoing_fields_and_leaves_other_codecs_alone() {
        for message in [
            ClientMessage::BankOpen,
            ClientMessage::TradeRequest {
                target_entity_id: ClientEntityId(0),
            },
            ClientMessage::TradeAccept {
                target_entity_id: ClientEntityId(65536),
            },
            ClientMessage::TradeSetItem {
                trade_slot: ITEM_SLOTS,
                item_slot: Some(SLOT),
                quantity: 1,
            },
            ClientMessage::TradeSetItem {
                trade_slot: 0,
                item_slot: Some(ItemSlot::Inventory(InventoryPageType::ItemMall, 0)),
                quantity: 1,
            },
            ClientMessage::TradeSetMoney { money: Money(-1) },
            ClientMessage::TradeSetMoney {
                money: Money(i64::from(u32::MAX) + 1),
            },
        ] {
            assert!(encode_client(&message).is_none());
        }
        let inventory = PacketWriter::new(ServerPackets::UpdateMoneyAndInventory as u16).into();
        assert!(decode_server(&inventory).unwrap().is_none());
        assert!(!is_message(&ServerMessage::UpdateInventory {
            items: Vec::new(),
            money: Some(Money(12))
        }));
        let truncated = PacketWriter::new(ServerPackets::TradeP2PItem as u16).into();
        assert!(decode_server(&truncated).is_err());
    }

    #[test]
    fn decodes_readiness_money_clear_and_done_without_owning_inventory_packets() {
        let decode =
            |action: PacketServerTradeP2P| decode_server(&Packet::from(&action)).unwrap().unwrap();
        assert!(matches!(
            decode(PacketServerTradeP2P::Request(ID)),
            ServerMessage::TradeRequest { entity_id: ID }
        ));
        assert!(matches!(
            decode(PacketServerTradeP2P::Accept(ID)),
            ServerMessage::TradeAccept { entity_id: ID }
        ));
        assert!(matches!(
            decode(PacketServerTradeP2P::Cancelled(ID, 4)),
            ServerMessage::TradeCancelled {
                entity_id: ID,
                reason: TradeCancelReason::ItemNoLongerValid
            }
        ));
        assert!(matches!(
            decode(PacketServerTradeP2P::CheckReady(ID, false)),
            ServerMessage::TradeCheckReady {
                entity_id: ID,
                ready: false
            }
        ));
        let done = decode(PacketServerTradeP2P::Done);
        assert!(is_message(&done));
        assert!(matches!(done, ServerMessage::TradeDone { items, .. } if items.is_empty()));
        for value in [0, i64::from(u32::MAX)] {
            let packet = Packet::from(&PacketServerTradeP2PItem {
                trade_slot: ITEM_SLOTS as u8,
                item: None,
                money: Some(Money(value)),
            });
            assert!(
                matches!(decode_server(&packet).unwrap(), Some(ServerMessage::TradeSetMoney { money: Money(amount) }) if amount == value)
            );
        }
        for item in [None, Some(material(2))] {
            let packet = Packet::from(&PacketServerTradeP2PItem {
                trade_slot: 9,
                item: item.clone(),
                money: None,
            });
            assert!(
                matches!(decode_server(&packet).unwrap(), Some(ServerMessage::TradeSetItem { trade_slot: 9, item: decoded }) if decoded == item)
            );
        }
    }

    #[test]
    fn waits_for_server_acceptance_and_closes_only_on_matching_results() {
        let (connection, mut rx) = connection();
        let mut phase = Phase::Idle;
        let lookup = |id| (id == ID).then(peer);
        phase.receive(
            &ServerMessage::TradeRequest { entity_id: ID },
            &connection,
            lookup,
        );
        assert!(matches!(phase, Phase::Incoming(_)));
        assert!(rx.try_recv().is_err());
        phase = Phase::Awaiting(Invite {
            peer: peer(),
            started: Instant::now(),
        });
        phase.receive(
            &ServerMessage::TradeAccept { entity_id: ID },
            &connection,
            lookup,
        );
        assert!(matches!(phase, Phase::Active(_)));
        phase.receive(
            &ServerMessage::TradeCancelled {
                entity_id: ClientEntityId(43),
                reason: TradeCancelReason::TargetBusy,
            },
            &connection,
            lookup,
        );
        assert!(matches!(phase, Phase::Active(_)));
        phase.receive(
            &ServerMessage::TradeDone {
                money: Money(0),
                items: Vec::new(),
            },
            &connection,
            lookup,
        );
        assert!(matches!(phase, Phase::Idle));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn confirmation_needs_both_ready_and_is_sent_only_once_until_unready() {
        let (connection, mut rx) = connection();
        let inventory = Inventory::default();
        let mut trade = Trade::new(peer());
        trade.confirm(&inventory, &connection);
        assert!(rx.try_recv().is_err());
        trade.set_ready(true, &inventory, &connection);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientMessage::TradeCheckReady { ready: true })
        ));
        assert!(!trade.stageable(0, SLOT));
        trade.receive_offer(&ServerMessage::TradeCheckReady {
            entity_id: ClientEntityId(99),
            ready: true,
        });
        trade.confirm(&inventory, &connection);
        assert!(rx.try_recv().is_err());
        trade.receive_offer(&ServerMessage::TradeCheckReady {
            entity_id: ID,
            ready: true,
        });
        trade.confirm(&inventory, &connection);
        trade.confirm(&inventory, &connection);
        assert!(matches!(rx.try_recv(), Ok(ClientMessage::TradeConfirm)));
        assert!(rx.try_recv().is_err());
        trade.receive_offer(&ServerMessage::TradeCheckReady {
            entity_id: ID,
            ready: false,
        });
        assert!(!trade.confirm_sent);
        assert!(!trade.can_confirm(&inventory));
    }

    #[test]
    fn invalid_offers_unready_before_clearing_and_partner_edits_require_review() {
        let (connection, mut rx) = connection();
        let mut inventory = Inventory::default();
        *inventory.get_item_slot_mut(SLOT).unwrap() = Some(material(5));
        let mut trade = Trade::new(peer());
        trade.ours[1] = Some(Staged {
            source: SLOT,
            item: material(3),
        });
        assert!(!trade.stageable(0, SLOT));
        trade.set_ready(true, &inventory, &connection);
        rx.try_recv().unwrap();
        *inventory.get_item_slot_mut(SLOT).unwrap() = Some(material(2));
        trade.reconcile(&inventory, &connection);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientMessage::TradeCheckReady { ready: false })
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientMessage::TradeSetItem {
                trade_slot: 1,
                item_slot: None,
                quantity: 0
            })
        ));
        assert!(trade.ours[1].is_none());
        trade.set_ready(true, &inventory, &connection);
        rx.try_recv().unwrap();
        trade.receive_offer(&ServerMessage::TradeSetMoney { money: Money(100) });
        trade.reconcile(&inventory, &connection);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientMessage::TradeCheckReady { ready: false })
        ));
        assert!(!trade.can_confirm(&inventory));
    }
}
