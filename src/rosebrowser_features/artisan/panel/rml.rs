use std::fmt::Write;

use crate::{
    rmlui::{edit_in_box, push_escaped_text, with_hit_ui, Panel, RmlUiPort, SlotVisual},
    ui::{ui_add_item_tooltip, DragAndDropSlot},
};

use super::*;

const TITLE: Field = Field(
    "artisan-shop-title-field",
    "artisan-shop-title-value",
    TITLE_LIMIT,
);
const PRICE: Field = Field("artisan-shop-price-field", "artisan-shop-price-value", 10);
const DETAIL: &str = "artisan-craft-detail";

impl ArtisanDialog {
    pub(in super::super) fn document(self, port: &mut RmlUiPort) -> &mut Panel {
        match self {
            Self::Workshop => &mut port.craft_shop_setup,
            Self::Craft => &mut port.craft,
            Self::Inscribe => &mut port.inscribe_scroll,
            Self::Disassemble => &mut port.disassemble,
        }
    }
}

pub(in super::super) fn hide(ctx: Option<&egui::Context>, doc: &mut Panel, dialog: ArtisanDialog) {
    if let Some(ctx) = ctx.filter(|_| dialog == ArtisanDialog::Workshop) {
        TITLE.blur(ctx);
        PRICE.blur(ctx);
    }
    doc.visible = false;
    doc.take_clicks();
    doc.take_form_changes();
}

pub(in super::super) fn hide_all(egui: &mut EguiContexts, port: &mut RmlUiPort) {
    for dialog in ArtisanDialog::ALL {
        let doc = dialog.document(port);
        hide(doc.visible.then(|| &*egui.ctx_mut()), doc, dialog);
    }
}

pub(in super::super) fn draw(
    ctx: &egui::Context,
    doc: &mut Panel,
    state: &mut ArtisanUi,
    input: &Inputs<'_>,
    mut ui: Interaction<'_>,
    dialog: ArtisanDialog,
    raised: bool,
) {
    // Reopening can replace a source or stack before a queued click is read.
    ui.enabled &= doc.visible && !raised;
    doc.raise_requested |= raised;
    doc.visible = true;
    let buttons = ui.enabled && ui.dnd.dragged_item.is_none();
    let click = doc
        .take_clicks()
        .into_iter()
        .find(|id| buttons && doc.hovered() == Some(id));
    let click = click.as_deref();
    let changes = doc.take_form_changes();
    let close = match dialog {
        ArtisanDialog::Workshop => "artisan-workshop-cancel",
        ArtisanDialog::Inscribe => "artisan-inscribe-close",
        _ => "artisan-close",
    };
    if click == Some("artisan-close") || click == Some(close) {
        *dialog.flag(ui.windows) = false;
        if dialog == ArtisanDialog::Workshop {
            state.confirm_offline = false;
        }
        hide(Some(ctx), doc, dialog);
        return;
    }
    doc.set_text("artisan-title", dialog.title(input.owner));
    match dialog {
        ArtisanDialog::Workshop => workshop(ctx, doc, state, input, click, buttons),
        ArtisanDialog::Craft => {
            let category = buttons
                .then(|| changes.get("artisan-craft-type"))
                .flatten()
                .and_then(|value| value.parse::<usize>().ok());
            crafting(ctx, doc, state, input, click, category, &mut ui);
        }
        ArtisanDialog::Inscribe => inscribe(doc, state, input, click),
        ArtisanDialog::Disassemble => disassemble(ctx, doc, state, input, click, &mut ui),
    }
    let message = status(state, dialog)
        .filter(|_| dialog != ArtisanDialog::Craft || !state.waiting_for(Action::Make));
    hidden(doc, "artisan-status", message.is_none());
    doc.set_text("artisan-status", message.unwrap_or_default());
}

fn hidden(doc: &mut Panel, id: &str, hidden: bool) {
    doc.set_class(id, "progression-hidden", hidden);
}

fn disabled(doc: &mut Panel, id: &str, disabled: bool) {
    doc.set_class(id, "disabled", disabled);
}

fn row(markup: &mut String, id: &str, label: &str, icon: bool, active: bool) {
    let active = if active { " active" } else { "" };
    let _ = write!(markup, r#"<button id="{id}" class="artisan-row{active}">"#);
    if icon {
        let _ = write!(
            markup,
            r#"<span id="{id}-art" class="artisan-row-icon progression-art"/>"#
        );
    }
    markup.push_str(r#"<span class="artisan-row-label">"#);
    push_escaped_text(markup, label);
    markup.push_str("</span></button>");
}

fn empty_list(markup: &mut String, text: &str) {
    markup.push_str(r#"<div class="artisan-empty">"#);
    push_escaped_text(markup, text);
    markup.push_str("</div>");
}

fn set_skill_icon(doc: &mut Panel, input: &Inputs<'_>, id: &str, skill: &SkillData) {
    doc.set_slot(
        format!("{id}-art"),
        SlotVisual {
            sprite: skill_sprite(input.resources, skill),
            ..Default::default()
        },
    );
}

fn workshop(
    ctx: &egui::Context,
    doc: &mut Panel,
    state: &mut ArtisanUi,
    input: &Inputs<'_>,
    click: Option<&str>,
    enabled: bool,
) {
    let model = Workshop::new(state, input);
    let view = input.view;
    let show_fields = model.show_fields();
    hidden(doc, "artisan-shop-fields", !show_fields);
    let edit = enabled && model.editing();
    TITLE.draw(ctx, doc, &mut state.draft.title, edit);
    PRICE.draw(ctx, doc, &mut state.draft.price, edit);
    let mut list = String::new();
    for offer in &model.offers {
        let id = format!("artisan-offer-row-{}", offer.skill.id.get());
        row(
            &mut list,
            &id,
            &skill_label(offer.skill),
            true,
            offer.picked,
        );
        disabled(doc, &id, !offer.enabled);
        set_skill_icon(doc, input, &id, offer.skill);
        if click == Some(id.as_str()) {
            model.toggle(state, offer.skill.id);
        }
    }
    if model.offers.is_empty() && show_fields {
        empty_list(&mut list, "You know no craft skill to offer yet.");
    }
    doc.set_structure("artisan-offer-list", list, Vec::new());
    hidden(
        doc,
        "artisan-shop-offers-label",
        !show_fields && !state.owns_workshop,
    );
    hidden(
        doc,
        "artisan-offer-list",
        !show_fields && !state.owns_workshop,
    );
    doc.set_text("artisan-shop-offers-label", model.offers_label(state));
    let can_stop = model.live && !state.busy(ArtisanDialog::Workshop);
    let can_offline = model.live && model.ready;
    let confirm = can_offline && state.confirm_offline;
    hidden(doc, "artisan-open-shop", !show_fields);
    hidden(doc, "artisan-stop-shop", !model.live || confirm);
    hidden(doc, "artisan-offline", !model.live || confirm);
    hidden(doc, "artisan-offline-confirm", !confirm);
    hidden(doc, "artisan-offline-cancel", !confirm);
    hidden(doc, "artisan-workshop-cancel", model.live);
    doc.set_text("artisan-workshop-note", model.note.as_str());
    let install = model.install(state, view);
    disabled(doc, "artisan-open-shop", install.is_none());
    disabled(doc, "artisan-stop-shop", !can_stop);
    disabled(doc, "artisan-offline", !can_offline);
    match click {
        Some("artisan-open-shop") => {
            if let Some(request) = install {
                state.request(view.conn, Action::Install, request, view.now);
            }
        }
        Some("artisan-stop-shop") if can_stop && !confirm => {
            state.request(
                view.conn,
                Action::Close,
                ClientMessage::PersonalStoreClose,
                view.now,
            );
        }
        Some("artisan-offline") if can_offline && !confirm => state.confirm_offline = true,
        Some("artisan-offline-cancel") if confirm => state.confirm_offline = false,
        Some("artisan-offline-confirm") if confirm => {
            state.confirm_offline = false;
            state.request(
                view.conn,
                Action::Offline,
                ClientMessage::OfflineVendingStart,
                view.now,
            );
        }
        _ => {}
    }
}

fn item_key(item: ItemReference) -> String {
    format!("{}-{}", item.item_type as u8, item.item_number)
}

fn picker(
    doc: &mut Panel,
    id: &str,
    label: &str,
    selected: &str,
    enabled: bool,
    options: impl Iterator<Item = (String, String)>,
) {
    // RmlUi retains its internal options when only a select's InnerRML changes.
    // Instead replace the control in its wrapper when the options change.
    let mut markup = format!(
        r#"<select id="{id}" aria-label="{label}"{}>"#,
        if enabled {
            ""
        } else {
            " disabled=\"disabled\""
        }
    );
    for (value, text) in options {
        let selected = if value == selected {
            " selected=\"selected\""
        } else {
            ""
        };
        let _ = write!(markup, r#"<option value="{value}"{selected}>"#);
        push_escaped_text(&mut markup, &text);
        markup.push_str("</option>");
    }
    markup.push_str(r#"</select><span class="artisan-select-chevron" aria-hidden="true">▾</span>"#);
    doc.set_markup(format!("{id}-host"), markup);
    doc.set_form_control(id.to_owned(), selected.to_owned(), !enabled);
}

fn crafting(
    ctx: &egui::Context,
    doc: &mut Panel,
    state: &mut ArtisanUi,
    input: &Inputs<'_>,
    click: Option<&str>,
    category: Option<usize>,
    ui: &mut Interaction<'_>,
) {
    let can_choose = !state.busy(ArtisanDialog::Craft);
    let buttons = ui.enabled && ui.dnd.dragged_item.is_none();
    if click == Some("artisan-inventory") {
        ui.windows.inventory_open = true;
    }
    let mut model = Craft::new(state, input);
    let category = category.filter(|&index| {
        can_choose && index < model.catalogue.groups.len() && index != model.category
    });
    if let Some(index) = category {
        state.craft.select_category(index);
        model = Craft::new(state, input);
    }
    let mut changed = category.is_some();
    let view = input.view;
    let items = &view.data.items;
    doc.set_text("artisan-craft-note", &model.note);
    let groups = &model.catalogue.groups;
    let options = groups
        .iter()
        .enumerate()
        .map(|(index, group)| (index.to_string(), group.label.clone()));
    let options = groups
        .is_empty()
        .then(|| (String::new(), "No crafting types".to_owned()))
        .into_iter()
        .chain(options);
    let selected = if groups.is_empty() {
        String::new()
    } else {
        model.category.to_string()
    };
    picker(
        doc,
        "artisan-craft-type",
        "Crafting type",
        &selected,
        buttons && can_choose && !groups.is_empty(),
        options,
    );

    if !changed && can_choose {
        if let Some(item) = model.recipes().iter().copied().find(|&item| {
            click.is_some_and(|id| id == format!("artisan-recipe-{}", item_key(item)))
        }) {
            state.craft.select_recipe(Some(item));
            model = Craft::new(state, input);
            changed = true;
        }
    }
    let mut list = String::new();
    for &item in model.recipes() {
        let id = format!("artisan-recipe-{}", item_key(item));
        row(
            &mut list,
            &id,
            &item_label(items, item),
            false,
            state.craft.recipe == Some(item),
        );
    }
    if model.recipes().is_empty() {
        empty_list(&mut list, model.empty);
    }
    doc.set_markup("artisan-recipe-list", list);
    let recipe = model.recipe.as_ref();
    let item = recipe.map(|recipe| recipe.selection.item);
    doc.set_slot(
        "artisan-item-art",
        SlotVisual {
            sprite: item.and_then(|item| item_sprite(input, item)),
            ..Default::default()
        },
    );
    doc.set_text(
        "artisan-item-name",
        item.map_or_else(
            || "No recipe selected".into(),
            |item| item_label(items, item),
        ),
    );
    doc.set_text(
        "artisan-item-level",
        recipe.map_or_else(String::new, |recipe| format!("Lv {}", recipe.level)),
    );
    doc.set_text(
        "artisan-success-rate",
        recipe.map_or("", |recipe| recipe.rate.as_str()),
    );
    doc.set_text(
        "artisan-craft-cost",
        recipe
            .and_then(|recipe| recipe.cost)
            .map_or_else(String::new, |mp| format!("Base cost: {mp} MP")),
    );
    hidden(doc, "artisan-materials", recipe.is_none());
    hidden(doc, "artisan-inventory", ui.windows.inventory_open);
    for index in 0..PRODUCT_MAKE_SLOTS {
        let n = index + 1;
        let row_id = format!("artisan-material-{n}");
        let slot_id = format!("artisan-mat-slot-{n}");
        let material = recipe.and_then(|recipe| recipe.materials.get(index));
        hidden(doc, &row_id, material.is_none());
        let Some(material) = material else { continue };
        doc.set_class(&row_id, "dungeon-material", material.dungeon);
        doc.set_text(format!("artisan-mat-name-{n}"), material.stock_label());
        doc.set_property(
            format!("artisan-mat-fill-{n}"),
            "width",
            format!("{:.1}%", 100.0 * material.ratio()),
        );
        let hovered = ui.enabled && doc.hovered_in_scroll(ctx, &slot_id, DETAIL);
        let selected = material.selected;
        let drop = ui
            .inventory_drag()
            .is_some_and(|slot| material.choice(slot).is_some());
        disabled(doc, &slot_id, !model.ready);
        doc.set_class(&slot_id, "drop-active", model.ready && hovered && drop);
        if model.ready && !changed {
            if let Some(source) = ui.drop_inventory(ctx, hovered && drop) {
                model.stage(state, index, Some(source));
                changed = true;
            } else if hovered && selected.is_some() && click == Some(&slot_id) {
                model.stage(state, index, None);
                changed = true;
            }
        }
        item_slot(
            doc,
            input,
            &slot_id,
            &format!("artisan-mat-art-{n}"),
            selected.map(|(_, item)| item),
            hovered,
            ctx,
            Some(DETAIL),
        );
    }
    let make = (!changed).then(|| model.make()).flatten();
    disabled(doc, "artisan-make", make.is_none());
    if let Some(request) = make.filter(|_| click == Some("artisan-make")) {
        state.request(view.conn, Action::Make, request, view.now);
    }
    hidden(doc, "artisan-progress", !state.waiting_for(Action::Make));
    doc.set_text("artisan-progress", "Crafting… waiting for the server.");
}

fn inscribe(doc: &mut Panel, state: &mut ArtisanUi, input: &Inputs<'_>, click: Option<&str>) {
    let view = input.view;
    let model = Inscribe::new(state, view);
    let mut list = String::new();
    for (_, skill) in &model.buffs {
        let id = format!("artisan-buff-row-{}", skill.id.get());
        if model.ready && click == Some(&id) {
            state.buff = Some(skill.id);
        }
        row(
            &mut list,
            &id,
            &skill_label(skill),
            true,
            state.buff == Some(skill.id),
        );
        disabled(doc, &id, !model.ready);
        set_skill_icon(doc, input, &id, skill);
    }
    doc.set_structure("artisan-buff-list", list, Vec::new());
    doc.set_text("artisan-inscribe-note", model.note());
    doc.set_text("artisan-inscribe-cost", model.cost(state));
    doc.set_text(
        "artisan-blank-count",
        format!("Blank scrolls: {}", model.blank_count),
    );
    let write = model.write(state);
    disabled(doc, "artisan-write", write.is_none());
    if let Some(request) = write.filter(|_| click == Some("artisan-write")) {
        state.request(view.conn, Action::Inscribe, request, view.now);
    }
}

fn disassemble(
    ctx: &egui::Context,
    doc: &mut Panel,
    state: &mut ArtisanUi,
    input: &Inputs<'_>,
    click: Option<&str>,
    ui: &mut Interaction<'_>,
) {
    const SLOT: &str = "artisan-disassemble-slot";
    let view = input.view;
    if click == Some("artisan-inventory") {
        ui.windows.inventory_open = true;
    }
    hidden(doc, "artisan-inventory", ui.windows.inventory_open);
    let mut model = Disassemble::new(state, input);
    let hovered = ui.enabled
        && doc.hovered() == Some(SLOT)
        && doc
            .rect(SLOT)
            .zip(ctx.pointer_latest_pos())
            .is_some_and(|(rect, pos)| rect.contains(pos));
    let drop = ui
        .inventory_drag()
        .is_some_and(|slot| model.can_stage(input, slot));
    disabled(doc, SLOT, !model.ready);
    doc.set_class(SLOT, "drop-active", hovered && drop);
    let changed = if let Some(source) = ui.drop_inventory(ctx, hovered && drop) {
        model.select(state, input, Some(source));
        true
    } else if model.ready && hovered && state.breakup_item.is_some() && click == Some(SLOT) {
        model.select(state, input, None);
        true
    } else {
        false
    };
    if changed {
        model = Disassemble::new(state, input);
    }
    let item = state.breakup_item.as_ref().map(|(_, item)| item);
    let label = item.map_or_else(
        || "No item selected".into(),
        |item| item_label(&view.data.items, item.get_item_reference()),
    );
    item_slot(
        doc,
        input,
        SLOT,
        "artisan-disassemble-art",
        item,
        hovered,
        ctx,
        None,
    );
    doc.set_text("artisan-disassemble-name", label);
    doc.set_text("artisan-disassemble-note", model.note(input));
    let mut markup = String::new();
    if let Some(preview) = &model.preview {
        for (index, &(item, quantity)) in preview.materials.iter().enumerate() {
            let art = format!("artisan-refund-art-{index}");
            let _ = write!(
                markup,
                r#"<div class="artisan-item-row"><div class="progression-slot artisan-item-slot"><div id="{art}" class="progression-art"/></div><span class="artisan-item-name">"#
            );
            let label = disassembly_material_label(&view.data.items, preview.gem, item, quantity);
            push_escaped_text(&mut markup, &label);
            markup.push_str("</span></div>");
            doc.set_slot(
                art,
                SlotVisual {
                    sprite: item_sprite(input, item),
                    ..Default::default()
                },
            );
        }
    }
    doc.set_text(
        "artisan-disassemble-preview-label",
        if model
            .preview
            .as_ref()
            .is_some_and(|p| !p.gem && !p.materials.is_empty())
        {
            DISASSEMBLE_PREVIEW_LABEL
        } else {
            ""
        },
    );
    doc.set_structure("artisan-disassemble-preview", markup, Vec::new());
    let request = model.request(state);
    disabled(doc, "artisan-break", request.is_none());
    doc.set_text("artisan-break-label", model.action_label());
    if let Some(request) = request.filter(|_| !changed && click == Some("artisan-break")) {
        state.request(view.conn, Action::Disassemble, request, view.now);
    }
}

#[allow(clippy::too_many_arguments)]
fn item_slot(
    doc: &mut Panel,
    input: &Inputs<'_>,
    slot: &str,
    art: &str,
    item: Option<&Item>,
    hovered: bool,
    ctx: &egui::Context,
    viewport: Option<&str>,
) {
    doc.set_slot(
        art,
        DragAndDropSlot::item_visual(item, None, input.view.data, input.resources),
    );
    if hovered {
        let rect = viewport.map_or_else(|| doc.rect(slot), |id| doc.scrolled_hit_rect(slot, id));
        if let Some((rect, item)) = rect.zip(item) {
            let response = with_hit_ui(ctx, slot, rect, true, |ui| {
                ui.interact_with_hovered(rect, true, ui.id(), egui::Sense::hover())
            });
            response.on_hover_ui(|ui| ui_add_item_tooltip(ui, input.view.data, None, item));
        }
    }
}

struct Field(&'static str, &'static str, usize);

impl Field {
    fn blur(&self, ctx: &egui::Context) {
        ctx.memory_mut(|mem| mem.surrender_focus(egui::Id::new(self.0)));
    }

    fn draw(&self, ctx: &egui::Context, doc: &mut Panel, text: &mut String, enabled: bool) {
        let id = egui::Id::new(self.0);
        let mut editing = false;
        if let Some(rect) = doc.rect(self.0).filter(|_| enabled) {
            let hovered = doc.hovered() == Some(self.0)
                && ctx
                    .pointer_latest_pos()
                    .is_some_and(|pos| rect.contains(pos));
            let (press, primary) = ctx.input(|i| {
                (
                    i.pointer.any_pressed(),
                    i.pointer.button_pressed(egui::PointerButton::Primary),
                )
            });
            if hovered && primary {
                ctx.memory_mut(|mem| mem.request_focus(id));
            } else if press && !hovered {
                self.blur(ctx);
            }
            if ctx.memory(|mem| mem.has_focus(id)) {
                editing = edit_in_box(
                    ctx,
                    id,
                    rect,
                    true,
                    egui::TextEdit::singleline(text).char_limit(self.2),
                )
                .has_focus();
            }
        } else {
            self.blur(ctx);
        }
        disabled(doc, self.0, !enabled);
        doc.set_class(self.1, "editing", editing);
        doc.set_text(self.1, text.as_str());
    }
}
