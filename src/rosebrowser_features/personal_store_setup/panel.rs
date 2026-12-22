use bevy_egui::egui;
use rose_data::{Item, MAX_STACKABLE_ITEM_QUANTITY};
use rose_game_common::components::{ItemSlot, Money};

use crate::{
    resources::UiResources,
    ui::{
        format_zulies, plain_slot_gesture, primary_drag_released, ui_add_item_tooltip,
        DragAndDropId, DragAndDropSlot, UiStateDragAndDrop, UiStateWindows,
    },
};

use super::{
    can_list, inventory_slot, same_sale_item, unit_price, Confirm, Order, Sale, SetupUi, View,
    STORE_SLOTS,
};

mod fallback;
#[cfg(feature = "rmlui")]
pub(super) mod rml;

const SLOT_SIZE: f32 = 40.0;
const KEYPAD: [[&str; 3]; 4] = [
    ["7", "8", "9"],
    ["4", "5", "6"],
    ["1", "2", "3"],
    ["0", "DEL", "MAX"],
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Sell,
    Buy,
}

impl Tab {
    fn hint(self) -> &'static str {
        match self {
            Self::Sell => "Drag items from your inventory to sell them.",
            Self::Buy => "Drag items you own to add them to your wishlist.",
        }
    }
}

#[derive(Default)]
pub(super) struct Panel {
    tab: Tab,
    selected_wish: Option<usize>,
    editor: Option<Editor>,
    drag: Option<ListingDrag>,
}

impl Panel {
    pub(super) fn cancel_edit(&mut self) {
        self.editor = None;
    }
}

pub(super) struct Inputs<'a> {
    pub(super) title: &'a str,
    pub(super) resources: &'a UiResources,
    pub(super) windows: &'a mut UiStateWindows,
    pub(super) dnd: &'a mut UiStateDragAndDrop,
    pub(super) enabled: bool,
}

pub(super) use fallback::draw;

pub(super) fn dismiss(state: &mut SetupUi, dnd: &mut UiStateDragAndDrop) {
    state.confirm = None;
    state.panel.cancel_edit();
    state.panel.drag = None;
    state.panel.selected_wish = None;
    if is_setup_drag(dnd) {
        dnd.dragged_item = None;
    }
}

fn is_setup_drag(dnd: &UiStateDragAndDrop) -> bool {
    matches!(dnd.dragged_item, Some(DragAndDropId::PersonalStoreSetup))
}

enum ListingDrag {
    Sale(usize),
    Wish(usize, Order),
}

enum EditTarget {
    Sale { row: usize, source: ItemSlot },
    Wish { slot: usize, before: Option<Order> },
}

struct Editor {
    target: EditTarget,
    item: Item,
    quantity: String,
    price: String,
    focus_price: bool,
}

impl Editor {
    fn new(target: EditTarget, item: &Item, quantity: u32, price: Option<Money>) -> Self {
        Self {
            target,
            item: item.clone(),
            quantity: quantity.to_string(),
            price: price.map_or_else(String::new, |price| price.0.to_string()),
            focus_price: true,
        }
    }

    fn max_quantity(&self, view: &View<'_>) -> u32 {
        match &self.target {
            EditTarget::Sale { source, .. } => view
                .inventory
                .get_item(*source)
                .filter(|item| same_sale_item(&self.item, item) && can_list(&view.data.items, item))
                .map_or(0, |item| {
                    item.get_quantity().min(MAX_STACKABLE_ITEM_QUANTITY)
                }),
            EditTarget::Wish { .. } if self.item.is_stackable_item() => MAX_STACKABLE_ITEM_QUANTITY,
            EditTarget::Wish { .. } => 1,
        }
    }

    fn show_quantity(&self, max: u32) -> bool {
        max > 0 && self.item.is_stackable_item() && (max > 1 || self.quantity != "1")
    }

    fn quantity_key(&mut self, key: &str, max: u32) {
        match key {
            "MAX" => self.quantity = max.to_string(),
            "DEL" => {
                self.quantity.pop();
                if self.quantity.is_empty() {
                    self.quantity.push('0');
                }
            }
            digit => {
                let amount = self.quantity.parse::<u32>().unwrap_or_default();
                if let Ok(digit) = digit.parse::<u32>() {
                    self.quantity = amount
                        .saturating_mul(10)
                        .saturating_add(digit)
                        .min(max)
                        .to_string();
                }
            }
        }
    }

    fn offer(&self, max: u32) -> Option<(u32, Money)> {
        let quantity = self.quantity.trim().parse::<u32>().ok()?;
        let price = unit_price(&self.price)?;
        (1..=max).contains(&quantity).then_some((quantity, price))
    }

    fn apply(mut self, state: &mut SetupUi, view: &View<'_>, quantity: u32, price: Money) {
        if !view.can_configure(state) {
            return;
        }
        match self.target {
            EditTarget::Sale { row, source } => {
                let sale = Sale {
                    slot: source,
                    item: self.item,
                    quantity,
                    price,
                };
                if sale.valid(view.inventory, &view.data.items)
                    && !state.sales.iter().enumerate().any(|(index, other)| {
                        index != row && other.as_ref().is_some_and(|other| other.slot == source)
                    })
                {
                    state.sales[row] = Some(sale);
                    state.notice = None;
                } else {
                    state.notice = Some("The inventory slot changed. Pick the item again.");
                }
            }
            EditTarget::Wish { slot, before } => {
                if let Item::Stackable(stack) = &mut self.item {
                    stack.quantity = quantity;
                }
                state.submit_wish(view, slot, before.as_ref(), Some((self.item, price)));
            }
        }
    }
}

fn editor_total(offer: Option<(u32, Money)>) -> String {
    offer.map_or_else(String::new, |(quantity, price)| {
        format!(
            "Total: {} Zuly",
            format_zulies(price.0 * i64::from(quantity))
        )
    })
}

struct Entry {
    item: Item,
    price: Money,
    invalid: bool,
}

fn wish(state: &SetupUi, index: usize) -> Option<&Order> {
    state.wishlist.as_ref()?.get(index)?.as_ref()
}

fn selected_wish(state: &SetupUi) -> Option<usize> {
    state
        .panel
        .selected_wish
        .filter(|&index| wish(state, index).is_some())
}

fn entry(state: &SetupUi, view: &View<'_>, index: usize) -> Option<Entry> {
    match state.panel.tab {
        Tab::Sell => {
            let sale = state.sales[index].as_ref()?;
            let mut item = sale.item.clone();
            if let Item::Stackable(stack) = &mut item {
                stack.quantity = sale.quantity;
            }
            Some(Entry {
                item,
                price: sale.price,
                invalid: view.live.is_none() && !sale.valid(view.inventory, &view.data.items),
            })
        }
        Tab::Buy => wish(state, index).map(|(item, price)| Entry {
            item: item.clone(),
            price: *price,
            invalid: false,
        }),
    }
}

fn item_name<'i>(view: &'i View<'_>, item: &Item) -> &'i str {
    view.data
        .items
        .get_base_item(item.get_item_reference())
        .map_or("Unknown item", |base| base.name.as_str())
}

fn tooltip(response: egui::Response, view: &View<'_>, entry: &Entry) {
    response.on_hover_ui(|ui| {
        ui_add_item_tooltip(ui, view.data, None, &entry.item);
        ui.label(format!("{} Zuly each", format_zulies(entry.price.0)));
        if entry.invalid {
            ui.weak("Check the inventory slot or quantity.");
        }
    });
}

fn edit_existing(state: &mut SetupUi, index: usize) {
    state.panel.editor = match state.panel.tab {
        Tab::Sell => state.sales[index].as_ref().map(|sale| {
            Editor::new(
                EditTarget::Sale {
                    row: index,
                    source: sale.slot,
                },
                &sale.item,
                sale.quantity,
                Some(sale.price),
            )
        }),
        Tab::Buy => wish(state, index).map(|order @ (item, price)| {
            Editor::new(
                EditTarget::Wish {
                    slot: index,
                    before: Some(order.clone()),
                },
                item,
                item.get_quantity(),
                Some(*price),
            )
        }),
    };
}

fn inventory_editor(
    state: &SetupUi,
    view: &View<'_>,
    source: ItemSlot,
) -> Result<Editor, &'static str> {
    let item = view
        .inventory
        .get_item(source)
        .filter(|item| inventory_slot(source) && can_list(&view.data.items, item))
        .ok_or("Only tradeable items in your inventory can be added.")?;
    let (target, quantity) = match state.panel.tab {
        Tab::Sell => {
            if state.sales.iter().flatten().any(|sale| sale.slot == source) {
                return Err("This item is already listed.");
            }
            let row = state
                .sales
                .iter()
                .position(Option::is_none)
                .ok_or("Your sale grid is full.")?;
            (
                EditTarget::Sale { row, source },
                item.get_quantity().min(MAX_STACKABLE_ITEM_QUANTITY),
            )
        }
        Tab::Buy => {
            let wishlist = state
                .wishlist
                .as_ref()
                .ok_or("Waiting for the server's wishlist…")?;
            if wishlist
                .iter()
                .flatten()
                .any(|(wanted, _)| wanted.get_item_reference() == item.get_item_reference())
            {
                return Err("Edit the existing buy order for this item instead.");
            }
            let slot = wishlist
                .iter()
                .position(Option::is_none)
                .ok_or("Your wishlist is full.")?;
            (EditTarget::Wish { slot, before: None }, 1)
        }
    };
    Ok(Editor::new(target, item, quantity, None))
}

fn slot_response(
    state: &mut SetupUi,
    dnd: &UiStateDragAndDrop,
    response: &egui::Response,
    index: usize,
    editable: bool,
) {
    if !editable {
        return;
    }
    if is_setup_drag(dnd) && response.drag_started_by(egui::PointerButton::Primary) {
        state.panel.drag = match state.panel.tab {
            Tab::Sell => Some(ListingDrag::Sale(index)),
            Tab::Buy => wish(state, index)
                .cloned()
                .map(|order| ListingDrag::Wish(index, order)),
        };
    } else if dnd.dragged_item.is_none() && response.ctx.input(|i| plain_slot_gesture(i.modifiers))
    {
        match state.panel.tab {
            Tab::Sell if response.double_clicked() => edit_existing(state, index),
            Tab::Buy if response.clicked() => {
                state.panel.selected_wish =
                    (state.panel.selected_wish != Some(index)).then_some(index);
            }
            _ => {}
        }
    }
}

fn finish_drag(
    ctx: &egui::Context,
    state: &mut SetupUi,
    view: &View<'_>,
    dnd: &mut UiStateDragAndDrop,
    target: Option<usize>,
    editable: bool,
) {
    if !is_setup_drag(dnd) {
        state.panel.drag = None;
    }
    if !ctx.input(primary_drag_released)
        || !ctx
            .pointer_latest_pos()
            .is_some_and(|p| ctx.screen_rect().contains(p))
    {
        return;
    }
    match dnd.dragged_item {
        Some(DragAndDropId::Inventory(source)) if target.is_some() && editable => {
            // A drop on the grid never falls through to the inventory or the world.
            dnd.dragged_item = None;
            match inventory_editor(state, view, source) {
                Ok(editor) => {
                    state.notice = None;
                    state.panel.editor = Some(editor);
                }
                Err(notice) => state.notice = Some(notice),
            }
        }
        Some(DragAndDropId::PersonalStoreSetup) => {
            dnd.dragged_item = None;
            let drag = state.panel.drag.take();
            if editable {
                match (state.panel.tab, drag, target) {
                    (Tab::Sell, Some(ListingDrag::Sale(from)), Some(to)) => {
                        state.sales.swap(from, to)
                    }
                    (Tab::Sell, Some(ListingDrag::Sale(from)), None) => state.sales[from] = None,
                    (Tab::Buy, Some(ListingDrag::Wish(slot, before)), None) => {
                        state.submit_wish(view, slot, Some(&before), None)
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

#[derive(Clone, Copy)]
enum Action {
    Reset,
    Start,
    Stop,
    Offline,
    EditWish,
}

impl Action {
    fn enabled(self, state: &SetupUi, view: &View<'_>) -> bool {
        let owned = view
            .live
            .is_some_and(|live| state.owned == Some(live.stamp));
        match self {
            Self::Reset => view.can_configure(state) || owned,
            Self::Start => view.can_configure(state) && state.wishlist.is_some(),
            Self::Stop => owned && view.can_send(state),
            Self::Offline => owned && view.can_send(state) && view.alive,
            Self::EditWish => {
                view.can_configure(state)
                    && state.panel.tab == Tab::Buy
                    && selected_wish(state).is_some()
            }
        }
    }

    fn run(self, state: &mut SetupUi, view: &View<'_>) {
        if !self.enabled(state, view) {
            return;
        }
        match self {
            Self::Reset if view.live.is_none() => {
                // The wishlist is saved on the server; Reset only clears staged sales.
                state.sales.fill(None);
                state.notice = None;
            }
            Self::Reset => {
                state.panel.tab = Tab::Sell;
                state.panel.selected_wish = None;
            }
            Self::Start => match state.prepare_install(view) {
                Ok(request) => state.confirm = Some(Confirm::Open(request)),
                Err(error) => state.notice = Some(error),
            },
            Self::Stop => state.confirm = view.live.map(|live| Confirm::Close(live.stamp)),
            Self::Offline => state.confirm = view.live.map(|live| Confirm::Offline(live.stamp)),
            Self::EditWish => {
                if let Some(index) = selected_wish(state) {
                    edit_existing(state, index);
                }
            }
        }
    }
}

fn notice(state: &SetupUi, view: &View<'_>) -> Option<String> {
    if let Some(pending) = &state.pending {
        return Some(pending.message(view.now).to_owned());
    }
    if let Some(live) = view.live {
        return if state.owned == Some(live.stamp) {
            Some(match state.notice {
                Some(notice) if notice != "Your personal store is open." => {
                    format!("{}\n{notice}", live.title)
                }
                _ => live.title.to_owned(),
            })
        } else {
            Some("Close your other store before setting up a personal store.".into())
        };
    }
    state
        .notice
        .or(if view.craft_shop_open {
            Some("Close the Craft Shop setup before setting up a personal store.")
        } else if !view.alive {
            Some("You cannot manage your store while dead.")
        } else if !state.saw_settings {
            Some("Waiting for the server's store settings…")
        } else if state.panel.tab == Tab::Buy && state.wishlist.is_none() {
            Some("Waiting for the server's wishlist…")
        } else {
            None
        })
        .map(str::to_owned)
}

fn confirm_enabled(state: &SetupUi, view: &View<'_>) -> bool {
    view.can_send(state) && (view.alive || matches!(state.confirm, Some(Confirm::Close(_))))
}

fn confirmation_text(action: &Confirm) -> String {
    match action {
        Confirm::Open(open) => format!("Open ‘{}’ with {} sale listing(s) and {} buy order(s)?", open.title, open.sales.len(), open.buy_count),
        Confirm::Close(_) => "Close your store? Customers will no longer be able to trade with it.".into(),
        Confirm::Offline(_) => "Keep this store open and return to character selection? Customers can still trade with it while you are away.".into(),
    }
}

fn confirmation_total(state: &SetupUi, view: &View<'_>) -> String {
    if !matches!(state.confirm, Some(Confirm::Open(_))) {
        return String::new();
    }
    let total: i64 = state
        .wishlist
        .iter()
        .flat_map(|list| list.iter().flatten())
        .map(|(item, price)| price.0.saturating_mul(i64::from(item.get_quantity())))
        .fold(0, i64::saturating_add);
    if total == 0 {
        return String::new();
    }
    let wallet = view.inventory.money.0;
    let mut text = format!(
        "Buy-order total: {} Zuly · Wallet: {} Zuly",
        format_zulies(total),
        format_zulies(wallet)
    );
    if total > wallet {
        text.push_str("\nNot enough Zuly for every order. Zuly is not reserved.");
    }
    text
}
