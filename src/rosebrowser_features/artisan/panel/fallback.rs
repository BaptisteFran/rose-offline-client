use std::hash::Hash;

use crate::ui::{plain_slot_gesture, ui_add_item_tooltip};

use super::*;

use egui::{vec2, Align, Button, Color32, Frame, Layout, RichText, Sense, Stroke, Ui, Vec2};

const ROW: f32 = 24.0;
const WINDOW_PAD: f32 = 8.0;
const WELL_PAD: f32 = 4.0;
const GOLD: Color32 = Color32::from_rgb(255, 230, 150);

pub(in super::super) fn draw(
    ctx: &egui::Context,
    state: &mut ArtisanUi,
    input: &Inputs<'_>,
    mut interaction: Interaction<'_>,
    dialog: ArtisanDialog,
    raised: bool,
) -> bool {
    if !*dialog.flag(interaction.windows) {
        return false;
    }

    let id = egui::Id::new(("rose_artisan", dialog.key()));
    if raised {
        ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, id));
        interaction.enabled = false;
    }
    let screen = ctx.screen_rect();
    let size = match dialog {
        ArtisanDialog::Workshop => WORKSHOP_SIZE,
        ArtisanDialog::Craft => CRAFT_SIZE,
        ArtisanDialog::Inscribe => INSCRIBE_SIZE,
        ArtisanDialog::Disassemble => DISASSEMBLE_SIZE,
    };
    let size = Vec2::from(size).min(screen.size() - Vec2::splat(12.0));
    let inner = (size - vec2(2.0 * WINDOW_PAD, 40.0)).max(Vec2::splat(1.0));
    let modern = input.theme == UiTheme::Modern;
    let frame = window_frame(modern);
    let edge = frame.stroke;
    let controls = interaction.enabled && interaction.dnd.dragged_item.is_none();
    let mut open = true;
    let title = RichText::new(dialog.title(input.owner))
        .size(16.0)
        .color(text_color(modern));
    let shown = egui::Window::new(title)
        .id(id)
        .frame(frame)
        .default_pos(screen.center() - size / 2.0)
        .fixed_size(inner)
        .collapsible(false)
        .enabled(interaction.enabled)
        .open(&mut open)
        .show(ctx, |ui| {
            style(ui, modern, edge);
            ui.set_width(inner.x);
            ui.set_min_height(ui.available_height());
            let message = status(state, dialog)
                .filter(|_| dialog != ArtisanDialog::Craft || !state.waiting_for(Action::Make));
            let reserve = if message.is_some() { 34.0 } else { 0.0 };
            let body = vec2(
                ui.available_width(),
                (ui.available_height() - reserve).max(0.0),
            );
            ui.allocate_ui_with_layout(body, Layout::top_down(Align::Min), |ui| {
                ui.set_min_height(body.y);
                match dialog {
                    ArtisanDialog::Workshop => {
                        workshop(ui, state, input, &mut interaction, controls)
                    }
                    ArtisanDialog::Craft => craft(ui, state, input, &mut interaction, controls),
                    ArtisanDialog::Inscribe => {
                        inscribe(ui, state, input, &mut interaction, controls)
                    }
                    ArtisanDialog::Disassemble => {
                        disassemble(ui, state, input, &mut interaction, controls)
                    }
                }
            });
            if let Some(message) = message {
                ui.colored_label(Color32::from_rgb(255, 206, 153), message);
            }
        })
        .is_some();

    let visible = dialog.flag(interaction.windows);
    *visible &= open;
    if dialog == ArtisanDialog::Workshop && !*visible {
        state.confirm_offline = false;
    }
    shown && *visible
}

fn workshop(
    ui: &mut Ui,
    state: &mut ArtisanUi,
    input: &Inputs<'_>,
    interaction: &mut Interaction<'_>,
    controls: bool,
) {
    let view = input.view;
    let model = Workshop::new(state, input);
    note(ui, &model.note);
    ui.add_enabled_ui(controls && model.editing(), |ui| {
        let mut live_title = view.own_store.map(|store| store.title.clone());
        let title = live_title.as_mut().unwrap_or(&mut state.draft.title);
        field(ui, "Title:", title, "", TITLE_LIMIT);
        if !model.live || state.owns_workshop {
            field(ui, "Price per craft:", &mut state.draft.price, "Zuly", 10);
        }
    });
    if !model.live {
        note(ui, SHOP_HINT);
    }
    ui.colored_label(GOLD, model.offers_label(state));
    let height = list_height(ui, 1);
    well(ui, "offers", height, |ui| {
        if model.offers.is_empty() && model.max_offers > 0 && !model.live {
            note(ui, "You know no craft skill to offer yet.");
        }
        let mut choice = None;
        for offer in &model.offers {
            let icon = skill_sprite(input.resources, offer.skill);
            let label = skill_label(offer.skill);
            if row(ui, label, icon, offer.picked, controls && offer.enabled) {
                choice = Some(offer.skill.id);
            }
        }
        if let Some(skill) = choice {
            model.toggle(state, skill);
        }
    });
    ui.horizontal_wrapped(|ui| {
        if !model.live {
            let request = model.install(state, view);
            if let Some(request) = request_click(ui, "Open Shop", controls, request) {
                state.request(view.conn, Action::Install, request, view.now);
            }
        } else if state.confirm_offline {
            let confirm = clicked(ui, "Confirm Offline", controls && model.ready);
            let back = clicked(ui, "Back", controls);
            if confirm {
                let request = ClientMessage::OfflineVendingStart;
                state.request(view.conn, Action::Offline, request, view.now);
            }
            if confirm || back {
                state.confirm_offline = false;
            }
        } else {
            if clicked(ui, "Offline Vending", controls && model.ready) {
                state.confirm_offline = true;
            }
            if clicked(
                ui,
                "Close Shop",
                controls && !state.busy(ArtisanDialog::Workshop),
            ) {
                let request = ClientMessage::PersonalStoreClose;
                state.request(view.conn, Action::Close, request, view.now);
            }
        }
        if clicked(ui, "Cancel", controls) {
            *ArtisanDialog::Workshop.flag(interaction.windows) = false;
        }
    });
}

fn craft(
    ui: &mut Ui,
    state: &mut ArtisanUi,
    input: &Inputs<'_>,
    interaction: &mut Interaction<'_>,
    controls: bool,
) {
    let model = Craft::new(state, input);
    let items = &input.view.data.items;
    note(ui, &model.note);
    let editable = controls && model.ready;
    let groups = &model.catalogue.groups;
    let mut category = model.category;
    ui.horizontal(|ui| {
        ui.label("Type");
        let label = groups
            .get(category)
            .map_or("No crafting types", |group| group.label.as_str());
        picker(
            ui,
            "craft_type",
            label,
            editable && !groups.is_empty(),
            |ui| {
                for (index, group) in groups.iter().enumerate() {
                    ui.selectable_value(&mut category, index, group.label.as_str());
                }
            },
        );
    });
    let mut changed = category != model.category;
    if changed {
        state.craft.select_category(category);
    }

    let height = list_height(ui, 2);
    let recipe = model.recipe.as_ref();
    let selection = recipe.map(|recipe| recipe.selection.item);
    ui.horizontal_top(|ui| {
        let left = (ui.available_width() - ui.spacing().item_spacing.x).max(0.0) * 0.4;
        let list = |ui: &mut Ui| {
            well(ui, ("recipes", model.category), height, |ui| {
                let mut picked = selection;
                if model.recipes().is_empty() {
                    note(ui, model.empty);
                }
                for &item in model.recipes() {
                    if row(
                        ui,
                        item_label(items, item),
                        None,
                        selection == Some(item),
                        editable && !changed,
                    ) {
                        picked = Some(item);
                    }
                }
                picked
            })
        };
        let picked = ui
            .allocate_ui_with_layout(vec2(left, height), Layout::top_down(Align::Min), list)
            .inner;
        if picked != selection {
            state.craft.select_recipe(picked);
            changed = true;
        }
        ui.vertical(|ui| {
            let recipe = recipe.filter(|_| !changed);
            let staged = well(ui, "recipe_detail", height, |ui| {
                detail(ui, input, recipe, interaction, model.ready)
            });
            if let Some((index, stack)) = staged {
                model.stage(state, index, stack);
                changed = true;
            }
        });
    });
    let footer = Layout::right_to_left(Align::Min);
    ui.with_layout(footer, |ui| {
        open_inventory(ui, interaction, controls);
        note(
            ui,
            "Drag materials to their slots. Click a staged slot to clear it.",
        );
    });
    ui.with_layout(footer, |ui| {
        // Make uses the snapshot that was built before this frame's edits.
        let request = if changed { None } else { model.make() };
        if let Some(request) = request_click(ui, "Begin Crafting", controls, request) {
            let view = input.view;
            state.request(view.conn, Action::Make, request, view.now);
        }
        if state.waiting_for(Action::Make) {
            note(ui, "Crafting… waiting for the server.");
        }
    });
}

fn detail(
    ui: &mut Ui,
    input: &Inputs<'_>,
    recipe: Option<&Recipe<'_>>,
    interaction: &mut Interaction<'_>,
    ready: bool,
) -> Option<(usize, Option<ItemSlot>)> {
    let data = input.view.data;
    ui.colored_label(GOLD, "Item");
    ui.horizontal(|ui| {
        let item = recipe.map(|recipe| recipe.selection.item);
        item_slot(ui, input, item, Sense::hover());
        let name = item.map_or_else(
            || "No recipe selected".into(),
            |item| item_label(&data.items, item),
        );
        ui.colored_label(GOLD, name);
    });
    let recipe = recipe?;
    ui.horizontal_wrapped(|ui| {
        note(ui, &format!("Required level: {}", recipe.level));
        ui.colored_label(GOLD, &recipe.rate);
    });
    if let Some(cost) = recipe.cost {
        ui.colored_label(GOLD, format!("Base cost: {cost} MP"));
    }
    ui.colored_label(GOLD, "Materials");
    let mut change = None;
    for (index, material) in recipe.materials.iter().enumerate() {
        ui.horizontal(|ui| {
            let current = material.selected.map(|(source, _)| source.slot);
            let staged = staging_slot(
                ui,
                input,
                interaction,
                material.selected.map(|(_, item)| item),
                ready && change.is_none(),
                |slot| material.choice(slot).is_some(),
            );
            if let Some(slot) = staged.filter(|slot| *slot != current) {
                change = Some((index, slot));
            }
            ui.vertical(|ui| {
                let mut label = RichText::new(material.stock_label()).size(11.0);
                if material.dungeon {
                    label = label.color(Color32::from_rgb(200, 160, 255));
                }
                ui.label(label);
                stock_bar(ui, material.ratio());
            });
        });
    }
    change
}

fn inscribe(
    ui: &mut Ui,
    state: &mut ArtisanUi,
    input: &Inputs<'_>,
    interaction: &mut Interaction<'_>,
    controls: bool,
) {
    let view = input.view;
    let model = Inscribe::new(state, view);
    let editable = controls && model.ready && model.blank_count > 0;
    note(
        ui,
        "Choose the buff to write on the blank scroll. Writing it costs the buff's MP.",
    );
    let height = list_height(ui, 2 + u8::from(!model.note().is_empty()));
    well(ui, "buffs", height, |ui| {
        for (_, skill) in &model.buffs {
            let icon = skill_sprite(input.resources, skill);
            if row(
                ui,
                skill_label(skill),
                icon,
                state.buff == Some(skill.id),
                editable,
            ) {
                state.buff = Some(skill.id);
            }
        }
    });
    note(ui, model.note());
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.colored_label(GOLD, format!("Blank scrolls: {}", model.blank_count));
        let cost = model.cost(state);
        if !cost.is_empty() {
            ui.colored_label(GOLD, cost);
        }
    });
    ui.horizontal_wrapped(|ui| {
        if let Some(request) = request_click(ui, "Write", controls, model.write(state)) {
            state.request(view.conn, Action::Inscribe, request, view.now);
        }
        if clicked(ui, "Close", controls) {
            interaction.windows.inscribe_scroll_open = false;
        }
    });
}

fn disassemble(
    ui: &mut Ui,
    state: &mut ArtisanUi,
    input: &Inputs<'_>,
    interaction: &mut Interaction<'_>,
    controls: bool,
) {
    let model = Disassemble::new(state, input);
    let view = input.view;
    let items = &view.data.items;
    let current = state.breakup_item.as_ref().map(|(slot, _)| *slot);
    note(
        ui,
        "Drag an item here. If it holds a gem, the gem is extracted first.",
    );
    let change = ui
        .horizontal(|ui| {
            let item = state.breakup_item.as_ref().map(|(_, item)| item);
            let change = staging_slot(ui, input, interaction, item, model.ready, |slot| {
                model.can_stage(input, slot)
            });
            let name = item.map_or_else(
                || "No item selected".into(),
                |item| item_label(items, item.get_item_reference()),
            );
            ui.colored_label(GOLD, name);
            change.filter(|slot| *slot != current)
        })
        .inner;
    note(ui, &model.note(input));
    let height = list_height(ui, 1);
    well(ui, "disassembly_preview", height, |ui| {
        if let Some(preview) = &model.preview {
            if !preview.gem && !preview.materials.is_empty() {
                ui.colored_label(GOLD, DISASSEMBLE_PREVIEW_LABEL);
            }
            for &(item, qty) in &preview.materials {
                ui.horizontal(|ui| {
                    item_slot(ui, input, Some(item), Sense::hover());
                    ui.label(disassembly_material_label(items, preview.gem, item, qty));
                });
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        open_inventory(ui, interaction, controls);
        if let Some(request) = request_click(
            ui,
            model.action_label(),
            controls && change.is_none(),
            model.request(state),
        ) {
            state.request(view.conn, Action::Disassemble, request, view.now);
        }
    });
    if let Some(slot) = change {
        model.select(state, input, slot);
    }
}

fn staging_slot(
    ui: &mut Ui,
    input: &Inputs<'_>,
    interaction: &mut Interaction<'_>,
    item: Option<&Item>,
    ready: bool,
    accepts: impl FnOnce(ItemSlot) -> bool,
) -> Option<Option<ItemSlot>> {
    let controls = interaction.enabled && interaction.dnd.dragged_item.is_none();
    let clearable = ready && controls && item.is_some();
    let sense = if clearable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = item_slot(ui, input, item.map(Item::get_item_reference), sense);
    let rect = response.rect;
    if let Some(Item::Stackable(stack)) = item.filter(|_| ui.is_rect_visible(rect)) {
        let painter = ui.painter();
        let count = painter.layout_no_wrap(
            stack.quantity.to_string(),
            egui::FontId::monospace(11.0),
            Color32::WHITE,
        );
        let position = rect.right_top() + vec2(-3.0 - count.size().x, 3.0);
        let count_rect = egui::Rect::from_min_size(position, count.size()).expand(1.0);
        painter.rect_filled(count_rect, 1.0, Color32::from_black_alpha(200));
        painter.galley(position, count);
    }
    // Check clipping and window stacking even while an inventory widget owns the drag.
    let hovered = ui.is_enabled() && ui.rect_contains_pointer(rect);
    let active = ready
        && hovered
        && ui.input(|input| plain_slot_gesture(input.modifiers))
        && !ui.memory(|memory| memory.any_popup_open());
    let over = active && interaction.inventory_drag().is_some_and(accepts);
    if over {
        let outline = Stroke::new(2.0_f32, Color32::LIGHT_GREEN);
        ui.painter().rect_stroke(rect, 3.0_f32, outline);
    }
    let dropped = interaction.drop_inventory(ui.ctx(), over);
    let cleared = active && clearable && response.clicked_by(egui::PointerButton::Primary);
    if let Some(item) = item.filter(|_| controls && hovered) {
        response.on_hover_ui(|ui| ui_add_item_tooltip(ui, input.view.data, None, item));
    }
    dropped.map(Some).or_else(|| cleared.then_some(None))
}

fn picker(ui: &mut Ui, id: impl Hash, label: &str, enabled: bool, menu: impl FnOnce(&mut Ui)) {
    let style = ui.style().clone();
    ui.add_enabled_ui(enabled, |ui| {
        if !ui.is_enabled() {
            // ComboBox menus live on a separate layer from the disabled widget.
            let popup = ui.make_persistent_id(egui::Id::new(&id)).with("popup");
            ui.memory_mut(|mem| {
                if mem.is_popup_open(popup) {
                    mem.close_popup();
                }
            });
        }
        egui::ComboBox::from_id_source(id)
            .wrap(true)
            .selected_text(label)
            .show_ui(ui, |ui| {
                ui.set_style(style);
                menu(ui);
            });
    });
}

fn open_inventory(ui: &mut Ui, interaction: &mut Interaction<'_>, controls: bool) {
    if !interaction.windows.inventory_open && clicked(ui, "Open Inventory", controls) {
        interaction.windows.inventory_open = true;
    }
}

fn field(ui: &mut Ui, label: &str, value: &mut String, unit: &str, limit: usize) {
    ui.horizontal(|ui| {
        ui.add_sized([90.0, ROW], egui::Label::new(label));
        let end = if unit.is_empty() { 0.0 } else { 32.0 };
        let width = (ui.available_width() - end).max(0.0);
        let edit = egui::TextEdit::singleline(value)
            .desired_width(width)
            .char_limit(limit);
        ui.add_sized([width, ROW], edit);
        if !unit.is_empty() {
            ui.label(unit);
        }
    });
}

fn clicked(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    ui.add_enabled(enabled, Button::new(label)).clicked()
}

fn request_click(
    ui: &mut Ui,
    label: &str,
    enabled: bool,
    request: Option<ClientMessage>,
) -> Option<ClientMessage> {
    let pressed = clicked(ui, label, enabled && request.is_some());
    request.filter(|_| pressed)
}

fn note(ui: &mut Ui, text: &str) {
    if !text.is_empty() {
        ui.label(RichText::new(text).size(11.0).weak());
    }
}

fn item_slot(
    ui: &mut Ui,
    input: &Inputs<'_>,
    item: Option<ItemReference>,
    sense: Sense,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(40.0), sense);
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        ui.painter().rect(
            rect,
            3.0_f32,
            v.extreme_bg_color,
            v.widgets.noninteractive.bg_stroke,
        );
        if let Some(sprite) = item.and_then(|item| item_sprite(input, item)) {
            ui.painter().image(
                sprite.texture_id,
                rect.shrink(2.0),
                sprite.uv,
                Color32::WHITE,
            );
        }
    }
    response
}

fn stock_bar(ui: &mut Ui, ratio: f32) {
    let (track, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
    let mut fill = track;
    fill.max.x = track.min.x + track.width() * ratio;
    ui.painter()
        .rect_filled(track, 1.0_f32, Color32::from_white_alpha(38));
    ui.painter()
        .rect_filled(fill, 1.0_f32, Color32::from_rgb(120, 200, 120));
}

fn row(ui: &mut Ui, label: String, icon: Option<UiSprite>, selected: bool, enabled: bool) -> bool {
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            let (height, icon_clicked) = if let Some(icon) = icon {
                let icon = egui::ImageButton::new(icon.texture_id, [32.0, 32.0])
                    .uv(icon.uv)
                    .frame(false);
                (32.0, ui.add(icon).clicked())
            } else {
                (ROW, false)
            };
            let label = egui::SelectableLabel::new(selected, RichText::new(label).size(12.0));
            ui.add_sized([ui.available_width(), height], label)
                .clicked()
                || icon_clicked
        })
        .inner
    })
    .inner
}

fn list_height(ui: &Ui, footer_rows: u8) -> f32 {
    let footer = f32::from(footer_rows) * (ROW + ui.spacing().item_spacing.y);
    (ui.available_height() - footer - 2.0 * WELL_PAD).max(ROW)
}

fn well<R>(ui: &mut Ui, id: impl Hash, height: f32, contents: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::none()
        .fill(ui.visuals().extreme_bg_color)
        .inner_margin(WELL_PAD)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_source(id)
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| {
                    // ScrollArea can skip clipping until it sees overflow on the next frame.
                    let clip = viewport.translate(ui.max_rect().min.to_vec2());
                    ui.set_clip_rect(clip.intersect(ui.clip_rect()));
                    contents(ui)
                })
                .inner
        })
        .inner
}

fn window_frame(modern: bool) -> Frame {
    let (fill, edge, rounding) = if modern {
        (
            Color32::from_rgb(13, 52, 58),
            Color32::from_rgb(153, 143, 111),
            8.0_f32,
        )
    } else {
        (Color32::from_gray(50), Color32::from_gray(111), 5.0_f32)
    };
    Frame::none()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, edge))
        .rounding(rounding)
        .inner_margin(WINDOW_PAD)
}

fn style(ui: &mut Ui, modern: bool, edge: Stroke) {
    let (well, button, hover, selected) = if modern {
        (
            Color32::from_rgb(7, 34, 39),
            Color32::from_rgb(22, 75, 79),
            Color32::from_rgb(42, 105, 99),
            Color32::from_rgb(47, 105, 92),
        )
    } else {
        (
            Color32::from_gray(35),
            Color32::from_rgb(105, 52, 38),
            Color32::from_rgb(130, 73, 56),
            Color32::from_rgb(141, 64, 46),
        )
    };
    let style = ui.style_mut();
    style.wrap = Some(true);
    style.spacing.item_spacing = vec2(5.0, 4.0);
    style.spacing.button_padding = vec2(5.0, 3.0);
    style.spacing.interact_size.y = ROW;
    let v = &mut style.visuals;
    v.extreme_bg_color = well;
    v.selection.bg_fill = selected;
    v.selection.stroke = Stroke::new(1.0_f32, GOLD);
    v.widgets.noninteractive.bg_stroke = edge;
    let text = text_color(modern);
    v.widgets.noninteractive.fg_stroke.color = text;
    for (widget, color) in [
        (&mut v.widgets.inactive, button),
        (&mut v.widgets.hovered, hover),
        (&mut v.widgets.active, selected),
        (&mut v.widgets.open, selected),
    ] {
        widget.bg_fill = color;
        widget.weak_bg_fill = color;
        widget.bg_stroke = edge;
        widget.fg_stroke.color = text;
    }
}

fn text_color(modern: bool) -> Color32 {
    if modern {
        Color32::from_rgb(245, 237, 218)
    } else {
        Color32::WHITE
    }
}
