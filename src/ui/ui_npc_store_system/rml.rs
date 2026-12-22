use std::fmt::Write;

use crate::rmlui::{with_hit_ui, Panel};

use super::{
    amount_label, quantity_widget, sale_status, CartAction, ClientMessage, DragAndDropId,
    DragAndDropSlot, Inventory, SlotUi as StoreSlot, Store, StoreUi, TradeView, UnboundedSender,
    CART_SLOTS, SLOT_SIZE,
};
use bevy_egui::egui;

const WINDOW: &str = "npc-store-window";
const SCROLL: &str = "npc-store-scroll";
const CLOSE: &str = "npc-store-close";

#[derive(Default)]
pub(super) struct Presentation {
    generation: Option<u64>,
    quantity_focus: Option<egui::Id>,
}

enum Activation {
    Close,
    Tab(usize),
    Cart(CartAction),
}

impl Activation {
    fn from_id(id: &str) -> Option<Self> {
        Some(match id {
            CLOSE | "npc-store-close-store" => Self::Close,
            "npc-store-buy" => Self::Cart(CartAction::Buy),
            "npc-store-clear-buy" => Self::Cart(CartAction::ClearBuy),
            "npc-store-sell" => Self::Cart(CartAction::Sell),
            "npc-store-clear-sell" => Self::Cart(CartAction::ClearSell),
            id => Self::Tab(id.strip_prefix("npc-store-tab-")?.parse().ok()?),
        })
    }
}

impl Presentation {
    fn set_quantity_focus(&mut self, ctx: &egui::Context, next: Option<egui::Id>) {
        if self.quantity_focus != next {
            if let Some(id) = self.quantity_focus {
                ctx.memory_mut(|mem| mem.surrender_focus(id));
            }
            self.quantity_focus = next;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        panel: &mut Panel,
        (was_visible, clicks): (bool, Vec<String>),
        enabled: bool,
        store: &mut Store,
        ui: &mut StoreUi<'_, '_, '_>,
        trade: &TradeView<'_>,
        inventory: &Inventory,
        title: &str,
        sender: &UnboundedSender<ClientMessage>,
    ) -> (bool, bool) {
        let same_vendor = was_visible && self.generation == Some(trade.generation);
        if !same_vendor {
            self.set_quantity_focus(ctx, None);
            // The input pass still sees the previous document. Hide it before
            // presenting a replacement so a press cannot transfer to another vendor.
            if was_visible || ctx.input(|input| input.pointer.primary_down()) {
                return (true, false);
            }
        }
        self.generation = Some(trade.generation);

        let window = panel.rect(WINDOW).filter(|_| {
            enabled
                && same_vendor
                && ctx.input(|input| input.raw.focused)
                && ctx.pointer_latest_pos().is_some()
        });
        let body = window
            .zip(panel.rect(SCROLL))
            .map(|(window, body)| window.intersect(body));
        let activation = ui
            .dnd
            .dragged_item
            .is_none()
            .then(|| {
                clicks.iter().find_map(|id| {
                    let activation = Activation::from_id(id)?;
                    let clip = if id == CLOSE { window } else { body }?;
                    top_hit(ctx, panel, id, panel.rect(id)?.intersect(clip)).then_some(activation)
                })
            })
            .flatten();
        let sold = match activation {
            Some(Activation::Close) => {
                self.set_quantity_focus(ctx, None);
                return (false, false);
            }
            Some(Activation::Tab(index)) => {
                if store.tabs.get(index).is_some_and(Option::is_some) {
                    store.tab = index;
                }
                false
            }
            Some(Activation::Cart(action)) => trade.apply(store, action, sender),
            None => false,
        };

        panel.visible = true;
        panel.set_text("npc-store-title", title);
        draw_stock(ctx, panel, body, store, ui, trade);
        let sell_prices = trade.sell_prices(store);
        let mut quantity_focus = None;
        for (cart, is_buy) in [("buy", true), ("sell", false)] {
            for index in 0..CART_SLOTS {
                let id = format!("npc-store-{cart}-slot-{}", index + 1);
                let slot = StoreSlot::Rml(SlotUi {
                    ctx,
                    panel,
                    id: &id,
                    clip: body,
                    generation: trade.generation,
                    quantity_focus: ui.dnd.dragged_item.is_none().then_some(&mut quantity_focus),
                });
                if is_buy {
                    ui.buy_cart_slot(slot, store, index, trade);
                } else {
                    ui.sell_cart_slot(slot, store, index, sell_prices, inventory);
                }
            }
        }
        self.set_quantity_focus(ctx, quantity_focus);
        draw_summary(panel, store, trade, inventory);
        (true, sold)
    }
}

fn hidden(panel: &mut Panel, id: &str, hide: bool) {
    panel.set_class(id, "progression-hidden", hide);
}

fn notice(panel: &mut Panel, id: &str, text: Option<&str>) {
    hidden(panel, id, text.is_none());
    panel.set_text(id, text.unwrap_or_default());
}

fn draw_summary(panel: &mut Panel, store: &Store, trade: &TradeView<'_>, inventory: &Inventory) {
    let buy = trade.buy_status(store);
    let sell = trade.sell_status(store);
    panel.set_text(
        "npc-store-catalogue-hint",
        format!(
            "Unit prices in {} · Double-click or drag to add.",
            trade.buy_currency
        ),
    );
    panel.set_text(
        "npc-store-wallet",
        format!("Your zulies: {}", inventory.money.0),
    );
    let balance = store.union_index.map(|_| {
        trade.balance.map_or_else(
            || "Union points unavailable".to_owned(),
            |balance| format!("Your union points: {balance}"),
        )
    });
    notice(panel, "npc-store-union-balance", balance.as_deref());
    notice(
        panel,
        "npc-store-union-notice",
        (!trade.can_trade).then_some("You must belong to this union to trade here."),
    );
    let shortfall = buy
        .total
        .zip(trade.balance)
        .is_some_and(|(cost, balance)| cost > balance)
        .then(|| format!("Not enough {}.", trade.buy_currency));
    notice(panel, "npc-store-buy-notice", shortfall.as_deref());
    notice(panel, "npc-store-sell-notice", sale_status(store));
    panel.set_text(
        "npc-store-buy-total",
        format!("Buy total: {}", amount_label(buy.total, trade.buy_currency)),
    );
    panel.set_text(
        "npc-store-sell-total",
        format!("Sell total: {}", amount_label(sell.total, "Zuly")),
    );
    panel.set_text(
        "npc-store-buy-summary",
        match buy.count {
            0 => "Cart is empty".to_owned(),
            1 => "1 cart entry".to_owned(),
            count => format!("{count} cart entries"),
        },
    );
    for (id, disabled) in [
        ("npc-store-buy", !buy.can_submit),
        ("npc-store-sell", !sell.can_submit),
        ("npc-store-clear-buy", buy.count == 0),
        ("npc-store-clear-sell", sell.count == 0),
    ] {
        panel.set_class(id, "disabled", disabled);
    }
}

fn draw_stock(
    ctx: &egui::Context,
    panel: &mut Panel,
    body: Option<egui::Rect>,
    store: &mut Store,
    ui: &mut StoreUi<'_, '_, '_>,
    trade: &TradeView<'_>,
) {
    for (index, tab) in store.tabs.iter().enumerate() {
        let id = format!("npc-store-tab-{index}");
        let selected = store.tab == index;
        hidden(panel, &id, tab.is_none());
        panel.set_class(&id, "active", selected);
        if let Some(tab) = tab {
            panel.set_text(format!("{id}-label"), tab.label(index));
        }
        hidden(panel, &format!("npc-store-stock-pane-{index}"), !selected);
    }
    let tab = store.tab;
    let Some(stock) = store.tabs[tab].as_ref() else {
        return;
    };
    let clip = body
        .zip(panel.rect(&format!("npc-store-stock-pane-{tab}")))
        .map(|(body, stock)| body.intersect(stock));
    let mut add = None;
    let mut markup = String::new();
    let mut boxes = Vec::with_capacity(stock.items.len());
    for (wire_slot, item) in &stock.items {
        let id = format!("npc-store-stock-{tab}-{wire_slot}");
        let _ = write!(markup, "<div id=\"{id}\" class=\"progression-slot npc-store-stock-slot\"><div id=\"{id}-art\" class=\"progression-art\"/><div id=\"{id}-price\" class=\"npc-store-price\"/></div>");
        let key = (tab, *wire_slot);
        let price = trade
            .buy_prices
            .and_then(|prices| prices.get(&key))
            .copied();
        panel.set_text(
            format!("{id}-price"),
            price.map_or_else(|| "—".to_owned(), |price| price.to_string()),
        );
        if ui.stock_slot(
            StoreSlot::Rml(SlotUi {
                ctx,
                panel,
                id: &id,
                clip,
                generation: trade.generation,
                quantity_focus: None,
            }),
            key,
            item,
            price,
            trade.buy_currency,
        ) {
            add = Some(key);
        }
        boxes.push(id);
    }
    panel.set_structure(&format!("npc-store-stock-grid-{tab}"), markup, boxes);
    if let Some(key) = add {
        store.stage_buy(key, 1);
    }
}

fn top_hit(ctx: &egui::Context, panel: &Panel, id: &str, rect: egui::Rect) -> bool {
    rect.is_positive()
        && panel.hovered() == Some(id)
        && ctx.pointer_latest_pos().is_some_and(|pos| {
            rect.contains(pos) && ctx.layer_id_at(pos) == Some(egui::LayerId::background())
        })
}

pub(super) struct SlotUi<'a> {
    ctx: &'a egui::Context,
    panel: &'a mut Panel,
    id: &'a str,
    clip: Option<egui::Rect>,
    generation: u64,
    quantity_focus: Option<&'a mut Option<egui::Id>>,
}

impl SlotUi<'_> {
    pub(super) fn size(&self) -> egui::Vec2 {
        self.panel
            .rect(self.id)
            .map_or_else(|| SLOT_SIZE.into(), |rect| rect.size())
    }

    fn clipped(&self, id: &str) -> Option<(egui::Rect, egui::Rect)> {
        let rect = self.panel.rect(id)?;
        let hit = rect.intersect(self.clip?).intersect(self.ctx.screen_rect());
        hit.is_positive().then_some((rect, hit))
    }

    pub(super) fn icon(
        &mut self,
        widget: DragAndDropSlot<'_>,
        can_drag: bool,
        dragged: Option<DragAndDropId>,
        accepts: impl Fn(&DragAndDropId) -> bool,
    ) -> Option<egui::Response> {
        self.panel
            .set_slot(format!("{}-art", self.id), widget.rml_visual());
        let bounds = self.clipped(self.id);
        let hovered = bounds.is_some_and(|(_, hit)| top_hit(self.ctx, self.panel, self.id, hit));
        self.panel.set_class(
            self.id,
            "npc-store-drop-active",
            hovered && can_drag && dragged.as_ref().is_some_and(&accepts),
        );
        let (rect, hit) = bounds?;
        let response = with_hit_ui(
            self.ctx,
            &format!("{}-{}", self.id, self.generation),
            rect,
            true,
            |ui| {
                ui.set_clip_rect(hit);
                widget
                    .rml_hit_only(can_drag, hovered)
                    .show_filtered(ui, accepts)
            },
        );
        hovered.then_some(response)
    }

    pub(super) fn quantity(&mut self, entry: Option<(&mut usize, usize)>) {
        let id = format!("{}-qty", self.id);
        hidden(self.panel, &id, entry.is_none());
        let Some((amount, max)) = entry else { return };
        let hit_id = format!("{id}-{}", self.generation);
        let mut editing = false;
        let bounds = self.clipped(&id).filter(|(rect, hit)| rect == hit);
        if let Some(((rect, hit), quantity_focus)) = bounds.zip(self.quantity_focus.as_deref_mut())
        {
            let hovered = top_hit(self.ctx, self.panel, &id, hit);
            editing = with_hit_ui(self.ctx, &hit_id, rect, true, |ui| {
                let widget_id = ui.next_auto_id();
                let (focused, dragging) = self
                    .ctx
                    .memory(|mem| (mem.has_focus(widget_id), mem.is_being_dragged(widget_id)));
                if !hovered && !(dragging || focused) {
                    return false;
                }
                if !hovered
                    && self
                        .ctx
                        .pointer_latest_pos()
                        .is_some_and(|pos| hit.contains(pos))
                {
                    // The clipped field itself must not react from behind another window.
                    return false;
                }
                let response = if focused {
                    quantity_editor(ui, rect, amount, max)
                } else {
                    ui.visuals_mut().button_frame = false;
                    ui.visuals_mut().override_text_color = Some(egui::Color32::TRANSPARENT);
                    add_quantity(ui, rect, amount, max)
                };
                if response.has_focus() {
                    *quantity_focus = Some(widget_id);
                } else if hovered && !focused {
                    response.on_hover_text("Drag to adjust the quantity, or click to type it.");
                }
                focused
            });
        }
        let label = format!("{id}-label");
        self.panel
            .set_class(&label, "npc-store-qty-editing", editing);
        self.panel.set_text(label, amount.to_string());
    }
}

fn add_quantity(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    amount: &mut usize,
    max: usize,
) -> egui::Response {
    ui.spacing_mut().interact_size = rect.size();
    ui.spacing_mut().button_padding = egui::vec2(2.0, 0.0);
    ui.add(quantity_widget(amount, max))
}

// Paint only the active text editor above the RmlUi field, with no competing hit layer.
fn quantity_editor(
    ui: &egui::Ui,
    rect: egui::Rect,
    amount: &mut usize,
    max: usize,
) -> egui::Response {
    let ctx = ui.ctx();
    let layer = egui::Area::new(ui.id().with("editor"))
        .order(egui::Order::Background)
        .fixed_pos(rect.min)
        .constrain(false)
        .interactable(false)
        .enabled(false)
        .show(ctx, |ui| ui.set_min_size(rect.size()))
        .response
        .layer_id;
    let mut editor = egui::Ui::new(ctx.clone(), layer, ui.id(), rect, rect);
    editor.visuals_mut().extreme_bg_color = egui::Color32::TRANSPARENT;
    editor.visuals_mut().override_text_color = Some(egui::Color32::WHITE);
    add_quantity(&mut editor, rect, amount, max)
}
