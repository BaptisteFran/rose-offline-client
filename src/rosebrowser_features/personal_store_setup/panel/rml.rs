use crate::rmlui::{edit_in_box, with_hit_ui, Panel as Document};

use super::*;

const SCROLL: &str = "store-setup-scroll";
const EDITOR_SCROLL: &str = "store-setup-editor-scroll";
const TITLE: Field = Field("store-setup-name", "store-setup-name-value");
const PRICE: Field = Field("store-setup-editor-price", "store-setup-editor-price-value");
const QUANTITY: Field = Field(
    "store-setup-editor-quantity",
    "store-setup-editor-quantity-value",
);

pub(in super::super) fn hide(ctx: Option<&egui::Context>, doc: &mut Document) {
    if doc.visible {
        if let Some(ctx) = ctx {
            for field in [TITLE, PRICE, QUANTITY] {
                field.blur(ctx);
            }
        }
    }
    doc.visible = false;
    doc.take_clicks();
}

pub(in super::super) fn draw(
    ctx: &egui::Context,
    doc: &mut Document,
    state: &mut SetupUi,
    view: &View<'_>,
    input: Inputs<'_>,
) {
    let enabled = input.enabled && doc.visible;
    let buttons_enabled = enabled && input.dnd.dragged_item.is_none();
    let click = doc
        .take_clicks()
        .into_iter()
        .find(|action| buttons_enabled && doc.hovered() == Some(action.as_str()));
    let click = click.as_deref();
    doc.visible = true;
    doc.set_text("store-setup-title", input.title);
    let active = view.live.is_some();
    let owned = active && state.owned == view.live.map(|live| live.stamp);
    if state.panel.editor.is_none() && state.confirm.is_none() {
        match click {
            Some("store-setup-cancel") if !active => {
                close(ctx, doc, state, input);
                return;
            }
            Some("store-setup-close") => {
                close(ctx, doc, state, input);
                return;
            }
            Some("store-setup-sell") => state.panel.tab = Tab::Sell,
            Some("store-setup-buy") => state.panel.tab = Tab::Buy,
            Some("store-setup-inventory") if !active => input.windows.inventory_open = true,
            _ => {
                for (id, action) in ACTIONS {
                    if click == Some(id) {
                        action.run(state, view);
                    }
                }
            }
        }
    }

    let editing_or_confirming = state.panel.editor.is_some() || state.confirm.is_some();
    let editable = enabled && !editing_or_confirming && view.can_configure(state);
    TITLE.draw(
        ctx,
        doc,
        &mut state.title,
        editable && buttons_enabled,
        None,
        false,
    );
    hidden(doc, "store-setup-name-row", active);
    hidden(doc, "store-setup-hint", active);
    hidden(
        doc,
        "store-setup-inventory",
        active || input.windows.inventory_open,
    );
    hidden(
        doc,
        "store-setup-buy-edit",
        active || state.panel.tab != Tab::Buy,
    );
    hidden(doc, "store-setup-start", active);
    hidden(doc, "store-setup-cancel", active);
    hidden(doc, "store-setup-offline", !owned);
    hidden(doc, "store-setup-stop", !owned);
    doc.set_class("store-setup-sell", "active", state.panel.tab == Tab::Sell);
    doc.set_class("store-setup-buy", "active", state.panel.tab == Tab::Buy);
    doc.set_text("store-setup-hint", state.panel.tab.hint());

    let target = doc.hovered().and_then(|id| {
        let slot = id
            .strip_prefix("store-setup-slot-")?
            .parse::<usize>()
            .ok()?
            .checked_sub(1)?;
        (slot < STORE_SLOTS && doc.hovered_in_scroll(ctx, id, SCROLL)).then_some(slot)
    });
    finish_drag(ctx, state, view, input.dnd, target, editable);
    let editable = editable && state.panel.editor.is_none();
    grid(
        ctx,
        doc,
        state,
        view,
        input.resources,
        input.dnd,
        editable,
        target,
    );

    for (id, action) in ACTIONS {
        doc.set_class(id, "disabled", !action.enabled(state, view));
    }
    let notice = notice(state, view);
    hidden(doc, "store-setup-notice", notice.is_none());
    doc.set_text("store-setup-notice", notice.unwrap_or_default());

    if state.panel.editor.is_some() {
        editor(
            ctx,
            doc,
            state,
            view,
            input.resources,
            buttons_enabled,
            click,
        );
    } else {
        PRICE.blur(ctx);
        QUANTITY.blur(ctx);
        if let Some(action) = &state.confirm {
            let can_confirm = confirm_enabled(state, view);
            doc.set_text("store-setup-confirmation-text", confirmation_text(action));
            doc.set_text(
                "store-setup-confirmation-total",
                confirmation_total(state, view),
            );
            doc.set_class("store-setup-confirmation-ok", "disabled", !can_confirm);
            match click {
                Some("store-setup-confirmation-ok") if can_confirm => {
                    if let Some(action) = state.confirm.take() {
                        state.commit(action, view);
                    }
                }
                Some("store-setup-confirmation-cancel") => state.confirm = None,
                _ => {}
            }
        }
    }
    hidden(doc, "store-setup-editor", state.panel.editor.is_none());
    hidden(doc, "store-setup-confirmation", state.confirm.is_none());
}

const ACTIONS: [(&str, Action); 5] = [
    ("store-setup-reset", Action::Reset),
    ("store-setup-start", Action::Start),
    ("store-setup-stop", Action::Stop),
    ("store-setup-offline", Action::Offline),
    ("store-setup-buy-edit", Action::EditWish),
];

fn hidden(doc: &mut Document, id: &str, hidden: bool) {
    doc.set_class(id, "progression-hidden", hidden);
}

fn close(ctx: &egui::Context, doc: &mut Document, state: &mut SetupUi, input: Inputs<'_>) {
    input.windows.personal_store_setup_open = false;
    dismiss(state, input.dnd);
    hide(Some(ctx), doc);
}

fn grid(
    ctx: &egui::Context,
    doc: &mut Document,
    state: &mut SetupUi,
    view: &View<'_>,
    resources: &UiResources,
    dnd: &mut UiStateDragAndDrop,
    editable: bool,
    target: Option<usize>,
) {
    let drop_active = editable
        && matches!(dnd.dragged_item, Some(DragAndDropId::Inventory(source)) if inventory_slot(source));
    let can_drag = editable && ctx.input(|i| plain_slot_gesture(i.modifiers));
    for index in 0..STORE_SLOTS {
        let n = index + 1;
        let id = format!("store-setup-slot-{n}");
        let entry = entry(state, view, index);
        let hovered = target == Some(index);
        if let Some((entry, rect)) = entry.as_ref().zip(doc.scrolled_hit_rect(&id, SCROLL)) {
            if hovered || editable {
                let mut unused_drop = None;
                let response = with_hit_ui(ctx, &id, rect, true, |ui| {
                    ui.add(
                        DragAndDropSlot::with_item(
                            DragAndDropId::PersonalStoreSetup,
                            Some(&entry.item),
                            None,
                            view.data,
                            resources,
                            |_| false,
                            &mut dnd.dragged_item,
                            &mut unused_drop,
                            rect.size(),
                        )
                        .rml_hit_only(can_drag, hovered),
                    )
                });
                slot_response(state, dnd, &response, index, editable);
                tooltip(response, view, entry);
            }
        }
        doc.set_class(&id, "editable", editable && entry.is_some());
        doc.set_class(&id, "drop-active", drop_active && hovered);
        doc.set_class(
            &id,
            "invalid",
            entry.as_ref().is_some_and(|entry| entry.invalid),
        );
        doc.set_class(
            &id,
            "selected",
            state.panel.tab == Tab::Buy && selected_wish(state) == Some(index),
        );
        doc.set_text(
            format!("store-setup-price-{n}"),
            entry
                .as_ref()
                .map_or_else(String::new, |entry| format_zulies(entry.price.0)),
        );
        doc.set_slot(
            format!("store-setup-art-{n}"),
            DragAndDropSlot::item_visual(
                entry.as_ref().map(|listing| &listing.item),
                None,
                view.data,
                resources,
            ),
        );
    }
}

fn editor(
    ctx: &egui::Context,
    doc: &mut Document,
    state: &mut SetupUi,
    view: &View<'_>,
    resources: &UiResources,
    enabled: bool,
    click: Option<&str>,
) {
    let editable = enabled && view.can_configure(state);
    let mut editor = state.panel.editor.take().unwrap();
    doc.set_text("store-setup-editor-item", item_name(view, &editor.item));
    let mut icon = DragAndDropSlot::item_visual(Some(&editor.item), None, view.data, resources);
    icon.quantity = None;
    doc.set_slot("store-setup-editor-art", icon);
    let max = editor.max_quantity(view);
    let show_qty = editor.show_quantity(max);
    let focus_price = editor.focus_price && doc.rect(PRICE.0).is_some() && editable;
    editor.focus_price &= !focus_price;
    let submit_price = PRICE.draw(
        ctx,
        doc,
        &mut editor.price,
        editable,
        Some(EDITOR_SCROLL),
        focus_price,
    );
    let submit_qty = QUANTITY.draw(
        ctx,
        doc,
        &mut editor.quantity,
        editable && show_qty,
        Some(EDITOR_SCROLL),
        false,
    );
    hidden(doc, "store-setup-editor-quantity-row", !show_qty);
    hidden(doc, "store-setup-editor-numpad", !show_qty);
    if editable && show_qty {
        let key = match click {
            Some("store-setup-editor-max") => Some("MAX"),
            Some("store-setup-editor-del") => Some("DEL"),
            Some(id) => id.strip_prefix("store-setup-digit-"),
            None => None,
        };
        if let Some(key) = key {
            editor.quantity_key(key, max);
            doc.set_text(QUANTITY.1, editor.quantity.as_str());
        }
    }
    let offer = editor.offer(max);
    doc.set_text("store-setup-editor-total", editor_total(offer));
    doc.set_class(
        "store-setup-editor-ok",
        "disabled",
        !editable || offer.is_none(),
    );
    doc.set_text(
        "store-setup-editor-note",
        if max == 0 {
            "The inventory item in this slot changed."
        } else {
            ""
        },
    );
    if let Some((quantity, price)) = offer.filter(|_| {
        editable && (submit_price || submit_qty || click == Some("store-setup-editor-ok"))
    }) {
        editor.apply(state, view, quantity, price);
    } else if !matches!(
        click,
        Some("store-setup-editor-cancel" | "store-setup-editor-close")
    ) {
        state.panel.editor = Some(editor);
    }
    if state.panel.editor.is_none() {
        PRICE.blur(ctx);
        QUANTITY.blur(ctx);
    }
}

struct Field(&'static str, &'static str);

impl Field {
    fn blur(&self, ctx: &egui::Context) {
        ctx.memory_mut(|mem| mem.surrender_focus(egui::Id::new(self.0)));
    }

    fn draw(
        &self,
        ctx: &egui::Context,
        doc: &mut Document,
        text: &mut String,
        enabled: bool,
        viewport: Option<&str>,
        focus: bool,
    ) -> bool {
        let id = egui::Id::new(self.0);
        let mut editing = false;
        let mut enter = false;
        if let Some(rect) = doc.rect(self.0).filter(|rect| {
            enabled
                && viewport
                    .is_none_or(|viewport| doc.scrolled_hit_rect(self.0, viewport) == Some(*rect))
        }) {
            let hovered = doc.hovered() == Some(self.0)
                && ctx
                    .pointer_latest_pos()
                    .is_some_and(|pos| rect.contains(pos));
            let (press, primary, return_key) = ctx.input(|i| {
                (
                    i.pointer.any_pressed(),
                    i.pointer.button_pressed(egui::PointerButton::Primary),
                    i.key_pressed(egui::Key::Enter),
                )
            });
            if focus || (hovered && primary) {
                ctx.memory_mut(|mem| mem.request_focus(id));
            } else if press && !hovered {
                self.blur(ctx);
            }
            if ctx.memory(|mem| mem.has_focus(id)) {
                let limit = if self.0 == TITLE.0 {
                    super::super::TITLE_BYTES
                } else {
                    10
                };
                let response = edit_in_box(
                    ctx,
                    id,
                    rect,
                    true,
                    egui::TextEdit::singleline(text).char_limit(limit),
                );
                editing = response.has_focus();
                enter = return_key && response.lost_focus();
            }
        } else {
            self.blur(ctx);
        }
        doc.set_class(self.0, "disabled", !enabled);
        doc.set_class(self.1, "editing", editing);
        doc.set_text(self.1, text.as_str());
        enter
    }
}
