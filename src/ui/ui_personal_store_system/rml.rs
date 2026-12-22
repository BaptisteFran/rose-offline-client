use crate::rmlui::{edit_in_box, with_hit_ui, Panel};

use super::{
    egui, plain_slot_gesture, primary_drag_released, ui_add_item_tooltip, DragAndDropId,
    DragAndDropSlot, GameConnection, GameData, Inventory, Order, PlayerTooltipQueryItem, StoreView,
    Tab, UiResources, UiStateDragAndDrop, UiStateWindows,
};
use crate::ui::ui_inventory_system::format_zulies;

const CATALOGUE: &str = "personal-store-catalogue";
const SCROLL: &str = "personal-store-scroll";
const ORDER: &str = "personal-store-order";
const QUANTITY: &str = "personal-store-quantity";

pub(super) struct Inputs<'a, 'p, 'w> {
    pub(super) game_data: &'a GameData,
    pub(super) ui_resources: &'a UiResources,
    pub(super) inventory: &'a Inventory,
    pub(super) tooltip: Option<&'a PlayerTooltipQueryItem<'p, 'w>>,
    pub(super) connection: &'a GameConnection,
    pub(super) windows: &'a mut UiStateWindows,
    pub(super) dnd: &'a mut UiStateDragAndDrop,
}

fn hidden(panel: &mut Panel, id: &str, hidden: bool) {
    panel.set_class(id, "progression-hidden", hidden);
}

fn blur_quantity(ctx: &egui::Context) {
    ctx.memory_mut(|mem| mem.surrender_focus(egui::Id::new(QUANTITY)));
}

pub(super) fn hide(ctx: &egui::Context, panel: &mut Panel) {
    if panel.visible {
        blur_quantity(ctx);
    }
    panel.visible = false;
    panel.take_clicks();
}

pub(super) fn present(
    ctx: &egui::Context,
    panel: &mut Panel,
    view: &mut StoreView,
    title: &str,
    enabled: bool,
    input: Inputs<'_, '_, '_>,
) -> bool {
    if !view.rml_presented && (panel.visible || ctx.input(|i| i.pointer.primary_down())) {
        // Don't transfer a press or a queued click from the previous vendor.
        hide(ctx, panel);
        return true;
    }
    let enabled = enabled && panel.visible && ctx.input(|i| i.raw.focused);
    let click = panel.take_clicks().into_iter().find(|id| {
        enabled && input.dnd.dragged_item.is_none() && panel.hovered() == Some(id.as_str())
    });
    if click.as_deref() == Some("personal-store-close") {
        hide(ctx, panel);
        return false;
    }
    panel.visible = true;
    view.rml_presented = true;
    panel.set_text("personal-store-title", title);
    if view.order.is_none() {
        match click.as_deref() {
            Some("personal-store-for-sale") => view.tab = Tab::ForSale,
            Some("personal-store-wanted") => view.tab = Tab::Wanted,
            Some("personal-store-inventory") => input.windows.inventory_open = true,
            _ => {}
        }
        if enabled && view.tab == Tab::ForSale && input.dnd.dragged_item.is_none() {
            if let Some(slot) = listing_input(ctx, panel, view, &input) {
                view.stage_buy(slot);
            }
        }
    }
    let for_sale = view.tab == Tab::ForSale;
    let drop_target = enabled
        && !for_sale
        && view.order.is_none()
        && matches!(input.dnd.dragged_item, Some(DragAndDropId::Inventory(_)))
        && panel.hovered().is_some_and(|id| {
            id == CATALOGUE
                || id == SCROLL
                || id == "personal-store-grid"
                || id == "personal-store-hint"
                || id.starts_with("personal-store-slot-")
        })
        && panel
            .rect(CATALOGUE)
            .zip(ctx.pointer_latest_pos())
            .is_some_and(|(rect, pos)| rect.contains(pos));
    if drop_target && ctx.input(primary_drag_released) {
        view.accept_sale_drop(input.dnd, input.inventory, &input.game_data.items);
    } else if enabled && !for_sale && view.order.is_none() {
        listing_input(ctx, panel, view, &input);
    }

    panel.set_class(
        CATALOGUE,
        "drop-active",
        drop_target && view.order.is_none(),
    );
    panel.set_class("personal-store-for-sale", "active", for_sale);
    panel.set_class("personal-store-wanted", "active", !for_sale);
    panel.set_text(
        "personal-store-hint",
        if for_sale {
            "For sale (double-click to buy)"
        } else {
            "Buying list (drop an inventory item here)"
        },
    );
    hidden(
        panel,
        "personal-store-inventory",
        input.windows.inventory_open,
    );
    for (index, listing) in view.listings().iter().enumerate() {
        let slot = index + 1;
        let item = listing.as_ref().map(|(item, _)| item);
        panel.set_slot(
            format!("personal-store-art-{slot}"),
            DragAndDropSlot::item_visual(item, None, input.game_data, input.ui_resources),
        );
        panel.set_text(
            format!("personal-store-price-{slot}"),
            listing
                .as_ref()
                .map_or_else(String::new, |(_, price)| format_zulies(price.0)),
        );
        panel.set_class(
            format!("personal-store-slot-{slot}"),
            "for-sale",
            for_sale && listing.is_some() && view.order.is_none(),
        );
    }

    if let Some(mut order) = view.order.take() {
        draw_order(
            ctx,
            panel,
            &mut order,
            &input,
            enabled && input.dnd.dragged_item.is_none(),
        );
        let message = order.message(view, input.inventory);
        let error = message.as_ref().err().copied();
        panel.set_class("personal-store-confirm", "disabled", error.is_some());
        hidden(panel, "personal-store-order-error", error.is_none());
        panel.set_text("personal-store-order-error", error.unwrap_or_default());
        let done = match click.as_deref() {
            Some("personal-store-confirm") => {
                message.is_ok_and(|msg| input.connection.client_message_tx.send(msg).is_ok())
            }
            Some("personal-store-cancel") => true,
            _ => false,
        };
        if !done {
            view.order = Some(order);
        } else {
            blur_quantity(ctx);
        }
    }
    let ordering = view.order.is_some();
    for id in [
        "personal-store-for-sale",
        "personal-store-wanted",
        "personal-store-inventory",
    ] {
        panel.set_class(id, "disabled", ordering);
    }
    hidden(panel, ORDER, !ordering);
    hidden(panel, "personal-store-notice", view.notice.is_none());
    panel.set_text("personal-store-notice", view.notice.unwrap_or_default());
    true
}

fn listing_input(
    ctx: &egui::Context,
    panel: &Panel,
    view: &StoreView,
    input: &Inputs<'_, '_, '_>,
) -> Option<usize> {
    let id = panel.hovered()?;
    let slot = id
        .strip_prefix("personal-store-slot-")?
        .parse::<usize>()
        .ok()?
        .checked_sub(1)?;
    let (item, price) = view.listings().get(slot)?.as_ref()?;
    let rect = panel.scrolled_hit_rect(id, SCROLL)?;
    let response = with_hit_ui(ctx, id, rect, true, |ui| {
        ui.interact_with_hovered(
            rect,
            ui.rect_contains_pointer(rect),
            ui.id(),
            egui::Sense::click(),
        )
    });
    let clicked = response.double_clicked() && ctx.input(|i| plain_slot_gesture(i.modifiers));
    response.on_hover_ui(|ui| {
        ui_add_item_tooltip(ui, input.game_data, input.tooltip, item);
        ui.label(format!("{} Zuly each", format_zulies(price.0)));
    });
    clicked.then_some(slot)
}

fn draw_order(
    ctx: &egui::Context,
    panel: &mut Panel,
    order: &mut Order,
    input: &Inputs<'_, '_, '_>,
    enabled: bool,
) {
    let item = input
        .game_data
        .items
        .get_base_item(order.listed.get_item_reference());
    let (verb, confirm) = if order.source.is_some() {
        ("Sell", "Confirm sale")
    } else {
        ("Buy", "Confirm purchase")
    };
    panel.set_text(
        "personal-store-order-name",
        format!("{verb} {}", item.map_or("item", |data| data.name.as_str())),
    );
    panel.set_text("personal-store-confirm-label", confirm);

    let id = egui::Id::new(QUANTITY);
    let editable = order.max_quantity > 1;
    let rect = panel.rect(QUANTITY).filter(|rect| {
        editable && enabled && panel.scrolled_hit_rect(QUANTITY, ORDER) == Some(*rect)
    });
    let mut editing = false;
    if let Some(rect) = rect {
        let owns_pointer = panel.hovered() == Some(QUANTITY);
        if owns_pointer && ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary)) {
            ctx.memory_mut(|mem| mem.request_focus(id));
        } else if ctx.input(|i| i.pointer.any_pressed())
            && !ctx
                .pointer_latest_pos()
                .is_some_and(|pos| rect.contains(pos))
        {
            blur_quantity(ctx);
        }
        if ctx.memory(|mem| mem.has_focus(id)) {
            let value = order
                .quantity_input
                .get_or_insert_with(|| order.quantity.to_string());
            edit_in_box(
                ctx,
                id,
                rect,
                true,
                egui::TextEdit::singleline(value).char_limit(10),
            );
            order.quantity = value.trim().parse().unwrap_or(0);
            editing = true;
        }
    } else {
        blur_quantity(ctx);
    }
    panel.set_class(QUANTITY, "editable", editable);
    panel.set_class("personal-store-quantity-value", "editing", editing);
    panel.set_text(
        "personal-store-quantity-value",
        order
            .quantity_input
            .clone()
            .unwrap_or_else(|| order.quantity.to_string()),
    );
    let total = (1..=order.max_quantity)
        .contains(&order.quantity)
        .then(|| order.total())
        .flatten();
    panel.set_text(
        "personal-store-total",
        total.map_or_else(String::new, |total| {
            format!("Total: {} Zuly", format_zulies(total))
        }),
    );
}
