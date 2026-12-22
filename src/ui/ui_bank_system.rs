use bevy::{
    math::Vec3Swizzles,
    prelude::{Entity, EventReader, EventWriter, Local, Query, Res, ResMut, With},
};
use bevy_egui::{egui, EguiContexts};
use rose_data::Item;
use rose_game_common::{
    components::{Inventory, Money},
    messages::{client::ClientMessage, server::ServerMessage},
};

use crate::{
    components::{Bank, PlayerCharacter, Position},
    events::{BankEvent, PlayerCommandEvent},
    resources::{ClientEntityList, GameConnection, GameData, UiResources},
    rosebrowser_features::RoseBrowserEvent,
    ui::{
        tooltips::{PlayerTooltipQuery, PlayerTooltipQueryItem},
        ui_add_item_tooltip, DragAndDropId, DragAndDropSlot, UiStateDragAndDrop, UiStateWindows,
    },
};

use super::{
    ui_drag_and_drop_system::{plain_slot_gesture, ui_modal_open, whole_stack_click},
    ui_inventory_system::{can_store_item, format_zulies, request_deposit},
};

#[cfg(feature = "rmlui")]
use crate::{rmlui::RmlUiPort, ui::native_ui_blocks_rml_pointer};

mod fallback;
#[cfg(feature = "rmlui")]
mod rml;

const BANK_SLOTS_PER_PAGE: usize = 40;
const BANK_SLOTS_PER_ROW: usize = 8;
const NORMAL_BANK_PAGES: usize = 4;
const TAB_LABELS: [&str; NORMAL_BANK_PAGES + 1] = ["1", "2", "3", "4", "Premium"];
const SLOT_SIZE: f32 = 40.0;
const AMOUNT_FIELD: &str = "bank-amount-field";
const AMOUNT_INPUT_LIMIT: usize = 32;
const ZULY_COLOR: egui::Color32 = egui::Color32::from_rgb(255, 230, 150);

struct Withdrawal {
    slot: usize,
    item: Item,
}

impl Withdrawal {
    fn live_item<'a>(&self, slots: &'a [Option<Item>]) -> Option<&'a Item> {
        slots
            .get(self.slot)?
            .as_ref()
            .filter(|item| item.get_quantity() > 0 && item.is_same_item(&self.item))
    }

    fn message(slot: usize, mut item: Item, quantity: u32) -> ClientMessage {
        if let Some(stack) = item.as_stackable_mut() {
            stack.quantity = quantity;
        }
        ClientMessage::BankWithdrawItem {
            bank_slot: slot,
            item,
            is_premium: slot >= NORMAL_BANK_PAGES * BANK_SLOTS_PER_PAGE,
        }
    }
}

#[derive(Clone, Copy)]
struct BankAmounts<'a> {
    wallet: Money,
    storage: Option<Money>,
    slots: &'a [Option<Item>],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AmountAction {
    Digit(char),
    Delete,
    Max,
    Confirm,
    Cancel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Close,
    Page(usize),
    Sort,
    Deposit,
    Withdraw,
    Amount(AmountAction),
}

impl Action {
    fn for_amount(self, amount_open: bool) -> bool {
        matches!(self, Self::Amount(_)) == amount_open
    }
}

enum AmountKind {
    DepositMoney,
    WithdrawMoney,
    WithdrawItem(Withdrawal),
}

struct AmountPrompt {
    kind: AmountKind,
    input: String,
    focus_on_show: bool,
}

impl AmountPrompt {
    fn new(kind: AmountKind) -> Self {
        Self {
            input: if matches!(kind, AmountKind::WithdrawItem(_)) {
                "1"
            } else {
                "0"
            }
            .into(),
            kind,
            focus_on_show: true,
        }
    }

    fn title(&self) -> &'static str {
        match self.kind {
            AmountKind::DepositMoney => "Deposit Money",
            AmountKind::WithdrawMoney => "Withdraw Money",
            AmountKind::WithdrawItem(_) => "Withdraw Item",
        }
    }

    fn item<'a>(&self, live: BankAmounts<'a>) -> Option<&'a Item> {
        match &self.kind {
            AmountKind::WithdrawItem(selection) => selection.live_item(live.slots),
            _ => None,
        }
    }

    fn available(&self, live: BankAmounts<'_>) -> Option<i64> {
        match self.kind {
            AmountKind::DepositMoney => Some(live.wallet.0),
            AmountKind::WithdrawMoney => live.storage.map(|money| money.0),
            AmountKind::WithdrawItem(_) => self.item(live).map(|item| item.get_quantity().into()),
        }
    }

    fn confirmed_amount(&self, live: BankAmounts<'_>) -> Option<i64> {
        let available = self.available(live)?;
        if matches!(self.kind, AmountKind::WithdrawItem(_)) {
            // Preserve the click-to-withdraw path's clamp when a live stack shrinks.
            let quantity: u32 = self.input.trim().parse().ok()?;
            (quantity > 0).then_some(i64::from(quantity).min(available))
        } else {
            transfer_amount(&self.input, Some(Money(available))).map(|money| money.0)
        }
    }

    fn message(&self, live: BankAmounts<'_>) -> Option<ClientMessage> {
        let amount = self.confirmed_amount(live)?;
        Some(match &self.kind {
            AmountKind::DepositMoney => ClientMessage::BankDepositMoney {
                money: Money(amount),
            },
            AmountKind::WithdrawMoney => ClientMessage::BankWithdrawMoney {
                money: Money(amount),
            },
            AmountKind::WithdrawItem(selection) => Withdrawal::message(
                selection.slot,
                self.item(live)?.clone(),
                u32::try_from(amount).ok()?,
            ),
        })
    }

    fn help(&self, live: BankAmounts<'_>) -> String {
        let available = self.available(live);
        let label = match self.kind {
            AmountKind::DepositMoney => "Wallet",
            _ => "In storage",
        };
        let mut help = format!(
            "{label}: {}",
            available.map_or_else(|| "—".to_owned(), format_zulies)
        );
        if available.is_some_and(|max| {
            self.input
                .trim()
                .parse::<i64>()
                .is_ok_and(|amount| amount > max)
        }) {
            if matches!(self.kind, AmountKind::WithdrawItem(_)) {
                help.push_str(" · Quantity limited to live stack");
            } else {
                help.push_str(" · Not enough zulies");
            }
        }
        help
    }

    fn edit(&mut self, action: AmountAction, live: BankAmounts<'_>) {
        match action {
            AmountAction::Digit(digit) => {
                if self.input == "0" {
                    self.input.clear();
                }
                if self.input.chars().count() < AMOUNT_INPUT_LIMIT {
                    self.input.push(digit);
                }
            }
            AmountAction::Delete => {
                self.input.pop();
                if self.input.is_empty() {
                    self.input.push('0');
                }
            }
            AmountAction::Max => {
                self.input = self.available(live).unwrap_or(0).max(0).to_string();
            }
            AmountAction::Confirm | AmountAction::Cancel => {}
        }
    }

    fn focus(&mut self, ctx: &egui::Context) {
        let id = egui::Id::new(AMOUNT_FIELD);
        let mut editor = egui::widgets::text_edit::TextEditState::default();
        editor.set_ccursor_range(Some(egui::text::CCursorRange::two(
            Default::default(),
            egui::epaint::text::cursor::CCursor::new(self.input.chars().count()),
        )));
        editor.store(ctx, id);
        ctx.memory_mut(|mem| mem.request_focus(id));
        self.focus_on_show = false;
    }

    fn text_edit(&mut self) -> egui::TextEdit<'_> {
        egui::TextEdit::singleline(&mut self.input)
            .id(egui::Id::new(AMOUNT_FIELD))
            .char_limit(AMOUNT_INPUT_LIMIT)
            .horizontal_align(egui::Align::Center)
    }
}

fn blur_amount(ctx: &egui::Context) {
    ctx.memory_mut(|mem| mem.surrender_focus(egui::Id::new(AMOUNT_FIELD)));
}

#[derive(Default)]
pub struct UiStateBank {
    player_entity: Option<Entity>,
    bank_entity: Option<Entity>,
    current_page: usize,
    bank_money: Option<Money>,
    amount: Option<AmountPrompt>,
    // Slot IDs are reused over the five pages. Don't transfer an egui press
    // to the next page, a different NPC, or a reopened bank.
    input_generation: u64,
}

impl UiStateBank {
    fn dismiss_amount(&mut self, ctx: &egui::Context) {
        if self.amount.take().is_some() {
            blur_amount(ctx);
        }
    }

    fn reset_input(&mut self, ctx: &egui::Context, dnd: &mut UiStateDragAndDrop) {
        self.dismiss_amount(ctx);
        self.input_generation = self.input_generation.wrapping_add(1);
        if matches!(dnd.dragged_item, Some(DragAndDropId::Bank(_))) {
            dnd.dragged_item = None;
            ctx.memory_mut(|mem| mem.stop_dragging());
        }
    }

    fn close(
        &mut self,
        ctx: &egui::Context,
        windows: &mut UiStateWindows,
        dnd: &mut UiStateDragAndDrop,
    ) {
        windows.bank_open = false;
        self.bank_entity = None;
        self.current_page = 0;
        self.reset_input(ctx, dnd);
    }

    fn wire_slot(&self, visible_slot: usize) -> usize {
        self.current_page * BANK_SLOTS_PER_PAGE + visible_slot
    }

    fn apply(
        &mut self,
        ctx: &egui::Context,
        dnd: &mut UiStateDragAndDrop,
        action: Action,
        live: BankAmounts<'_>,
        mut send: impl FnMut(ClientMessage) -> bool,
    ) -> bool {
        if !action.for_amount(self.amount.is_some()) {
            return true;
        }
        match action {
            Action::Close => return false,
            Action::Page(page) => {
                if page < TAB_LABELS.len() && page != self.current_page {
                    self.reset_input(ctx, dnd);
                    self.current_page = page;
                }
            }
            Action::Sort => {
                send(ClientMessage::SortBank);
            }
            Action::Deposit => self.amount = Some(AmountPrompt::new(AmountKind::DepositMoney)),
            Action::Withdraw => self.amount = Some(AmountPrompt::new(AmountKind::WithdrawMoney)),
            Action::Amount(AmountAction::Cancel) => self.dismiss_amount(ctx),
            Action::Amount(AmountAction::Confirm) => {
                if self
                    .amount
                    .as_ref()
                    .and_then(|amount| amount.message(live))
                    .is_some_and(send)
                {
                    self.dismiss_amount(ctx);
                }
            }
            Action::Amount(action) => {
                if let Some(amount) = self.amount.as_mut() {
                    amount.edit(action, live);
                }
            }
        }
        true
    }
}

fn transfer_amount(input: &str, available: Option<Money>) -> Option<Money> {
    // DragValue goes through f64; large Zuly amounts must retain all their digits.
    let amount = Money(input.trim().parse().ok()?);
    (amount.0 > 0 && amount <= available?).then_some(amount)
}

fn balance_label(balance: Option<Money>) -> String {
    balance.map_or_else(|| "—".to_owned(), |money| format_zulies(money.0))
}

fn item_name<'a>(game_data: &'a GameData, item: &Item) -> &'a str {
    game_data
        .items
        .get_base_item(item.get_item_reference())
        .map_or("Selected item", |data| data.name.as_str())
}

struct BankUi<'a, 'p, 'q, 'w> {
    bank: &'a Bank,
    inventory: &'a Inventory,
    game_data: &'a GameData,
    ui_resources: &'a UiResources,
    tooltip: Option<&'a PlayerTooltipQueryItem<'p, 'q>>,
    dnd: &'a mut UiStateDragAndDrop,
    player_commands: &'a mut EventWriter<'w, PlayerCommandEvent>,
    connection: &'a GameConnection,
}

impl<'a> BankUi<'a, '_, '_, '_> {
    fn amounts(&self, bank_money: Option<Money>) -> BankAmounts<'a> {
        BankAmounts {
            wallet: self.inventory.money,
            storage: bank_money,
            slots: &self.bank.slots,
        }
    }

    fn action(&mut self, ctx: &egui::Context, state: &mut UiStateBank, action: Action) -> bool {
        let live = self.amounts(state.bank_money);
        let sender = &self.connection.client_message_tx;
        state.apply(ctx, self.dnd, action, live, |msg| sender.send(msg).is_ok())
    }

    fn slot(
        &mut self,
        state: &mut UiStateBank,
        visible_slot: usize,
        layout: SlotLayout<'_>,
        can_drag: bool,
    ) {
        let slot = state.wire_slot(visible_slot);
        let item = self.bank.slots.get(slot).and_then(Option::as_ref);
        let dragged = self.dnd.dragged_item;
        let mut dropped = None;
        let widget = DragAndDropSlot::with_item(
            DragAndDropId::Bank(slot),
            item,
            None,
            self.game_data,
            self.ui_resources,
            |_| true,
            &mut self.dnd.dragged_item,
            &mut dropped,
            layout.size(),
        );
        let accepts = |source: &DragAndDropId| match *source {
            DragAndDropId::Inventory(source) => self
                .inventory
                .get_item(source)
                .is_some_and(|item| can_store_item(source, item, self.game_data)),
            DragAndDropId::Bank(source) => {
                source != slot && self.bank.slots.get(source).is_some_and(Option::is_some)
            }
            _ => false,
        };
        let response = match layout {
            SlotLayout::Egui(ui, _) => Some(widget.native(can_drag).show_filtered(ui, accepts)),
            #[cfg(feature = "rmlui")]
            SlotLayout::Rml(layout) => {
                layout.draw(widget, state.input_generation, can_drag, dragged, accepts)
            }
        };
        #[cfg(not(feature = "rmlui"))]
        let _ = dragged;

        if let Some((response, item)) = response.zip(item) {
            if state.amount.is_none() && self.dnd.dragged_item.is_none() {
                if whole_stack_click(&response) && item.get_quantity() > 0 {
                    self.connection
                        .client_message_tx
                        .send(Withdrawal::message(slot, item.clone(), item.get_quantity()))
                        .ok();
                } else if response.clicked() {
                    state.amount = Some(AmountPrompt::new(AmountKind::WithdrawItem(Withdrawal {
                        slot,
                        item: item.clone(),
                    })));
                }
            }
            response.on_hover_ui(|ui| ui_add_item_tooltip(ui, self.game_data, self.tooltip, item));
        }
        match dropped {
            Some(DragAndDropId::Inventory(source)) => {
                if let Some(item) = self.inventory.get_item(source) {
                    request_deposit(source, item, self.dnd, self.player_commands);
                }
            }
            Some(DragAndDropId::Bank(source)) => {
                self.connection
                    .client_message_tx
                    .send(ClientMessage::BankMoveSlot {
                        src_slot: source,
                        dst_slot: slot,
                    })
                    .ok();
            }
            _ => {}
        }
    }
}

enum SlotLayout<'a> {
    Egui(&'a mut egui::Ui, f32),
    #[cfg(feature = "rmlui")]
    Rml(rml::Slot<'a>),
}

impl SlotLayout<'_> {
    fn size(&self) -> egui::Vec2 {
        match self {
            Self::Egui(_, size) => egui::Vec2::splat(*size),
            #[cfg(feature = "rmlui")]
            Self::Rml(slot) => slot.size(),
        }
    }
}

pub fn ui_bank_system(
    mut egui_context: EguiContexts,
    mut state: Local<UiStateBank>,
    mut dnd: ResMut<UiStateDragAndDrop>,
    mut windows: ResMut<UiStateWindows>,
    ui_resources: Res<UiResources>,
    mut bank_events: EventReader<BankEvent>,
    mut server_events: EventReader<RoseBrowserEvent>,
    client_entity_list: Res<ClientEntityList>,
    game_connection: Option<Res<GameConnection>>,
    game_data: Res<GameData>,
    query_player: Query<(Entity, Option<&Bank>, &Inventory, &Position), With<PlayerCharacter>>,
    query_player_tooltip: Query<PlayerTooltipQuery, With<PlayerCharacter>>,
    query_position: Query<&Position>,
    mut player_commands: EventWriter<PlayerCommandEvent>,
    #[cfg(feature = "rmlui")] mut rml_port: Option<ResMut<RmlUiPort>>,
) {
    #[cfg(feature = "rmlui")]
    let clicks = rml_port.as_deref_mut().map(|port| port.bank.take_clicks());
    let ctx = egui_context.ctx_mut();
    let connection = game_connection
        .as_deref()
        .filter(|connection| !connection.client_message_tx.is_closed());
    let (Some(connection), Ok((player, bank, inventory, position))) =
        (connection, query_player.get_single())
    else {
        state.close(ctx, &mut windows, &mut dnd);
        state.player_entity = None;
        state.bank_money = None;
        bank_events.clear();
        server_events.clear();
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            rml::hide(&mut port.bank);
        }
        return;
    };

    let entry_generation = state.input_generation;
    if state.player_entity != Some(player) {
        state.close(ctx, &mut windows, &mut dnd);
        state.player_entity = Some(player);
        state.bank_money = None;
    }

    // The connection applies the wallet and slot updates in packet order; the UI only retains the bank balance.
    for RoseBrowserEvent(message) in server_events.iter() {
        match message {
            ServerMessage::BankSetItems { money, .. }
            | ServerMessage::BankTransactionMoney {
                bank_money: money, ..
            } => {
                state.bank_money = Some(*money);
            }
            _ => {}
        }
    }

    for event in bank_events.iter() {
        match *event {
            BankEvent::OpenBankFromClientEntity { client_entity_id } => {
                if let Some(entity) = client_entity_list.get(client_entity_id) {
                    if connection
                        .client_message_tx
                        .send(ClientMessage::BankOpen)
                        .is_ok()
                    {
                        state.close(ctx, &mut windows, &mut dnd);
                        state.bank_entity = Some(entity);
                    }
                }
            }
            // A sort also sends a snapshot. Don't reopen a window closed in the meantime.
            BankEvent::Show if state.bank_entity.is_some() && !windows.bank_open => {
                windows.bank_open = true;
                windows.inventory_open = true;
            }
            BankEvent::Show => {}
        }
    }

    if let Some(bank_entity) = state.bank_entity {
        if !query_position.get(bank_entity).is_ok_and(|bank_position| {
            position.position.xy().distance(bank_position.position.xy()) <= 1000.0
        }) {
            state.close(ctx, &mut windows, &mut dnd);
        }
    }
    let Some(bank) = bank.filter(|_| windows.bank_open) else {
        if state.amount.is_some() || matches!(dnd.dragged_item, Some(DragAndDropId::Bank(_))) {
            state.reset_input(ctx, &mut dnd);
        }
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            rml::hide(&mut port.bank);
        }
        return;
    };

    if state.amount.as_ref().is_some_and(|amount| {
        matches!(&amount.kind, AmountKind::WithdrawItem(selection) if selection.live_item(&bank.slots).is_none())
    }) {
        state.dismiss_amount(ctx);
    }
    let interactive = !ui_modal_open(ctx, &windows)
        && dnd.inventory_transfer.is_none()
        && ctx.input(|input| input.raw.focused);
    let same_session = entry_generation == state.input_generation;
    #[cfg(feature = "rmlui")]
    let rml_enabled = rml_port.as_deref().is_some_and(|port| {
        interactive
            && !port.native_pointer_blocked()
            && !port.message_box.visible
            && !native_ui_blocks_rml_pointer(ctx, &windows, &dnd, port)
    });
    let tooltip = query_player_tooltip.get_single().ok();
    let mut ui = BankUi {
        bank,
        inventory,
        game_data: &game_data,
        ui_resources: &ui_resources,
        tooltip: tooltip.as_ref(),
        dnd: &mut dnd,
        player_commands: &mut player_commands,
        connection,
    };
    #[cfg(feature = "rmlui")]
    let rml_open = rml_port
        .as_deref_mut()
        .filter(|port| port.bank.ready)
        .map(|port| {
            rml::show(
                ctx,
                &mut port.bank,
                &mut state,
                &mut ui,
                clicks.unwrap_or_default(),
                same_session,
                rml_enabled,
            )
        });
    #[cfg(not(feature = "rmlui"))]
    let rml_open: Option<bool> = None;
    if !rml_open
        .unwrap_or_else(|| fallback::show(ctx, &mut state, &mut ui, interactive && same_session))
    {
        state.close(ctx, &mut windows, &mut dnd);
        #[cfg(feature = "rmlui")]
        if let Some(port) = rml_port.as_deref_mut() {
            rml::hide(&mut port.bank);
        }
    }
}

#[cfg(test)]
mod tests;
