use crate::ui::rose_style::{button, panel};

use super::*;

const COLUMNS: usize = 5;

pub(in super::super) fn draw(
    ctx: &egui::Context,
    state: &mut SetupUi,
    view: &View<'_>,
    input: Inputs<'_>,
) {
    let mut open = true;
    let mut target = None;
    let overlay_open = state.panel.editor.is_some() || state.confirm.is_some();
    let buttons_enabled = input.enabled && !overlay_open && input.dnd.dragged_item.is_none();
    let edit_slots = input.enabled && !overlay_open && view.can_configure(state);
    let screen = ctx.screen_rect();
    let grid_height = (screen.height() - 166.0).clamp(60.0, 260.0);
    egui::Window::new(input.title)
        .id(egui::Id::new("rose_personal_store_setup"))
        .frame(panel())
        .default_pos(screen.center() - egui::vec2(180.0, 192.0))
        .default_width(250.0)
        .resizable(false)
        .collapsible(false)
        .enabled(input.enabled)
        .open(&mut open)
        .show(ctx, |ui| {
            let active = view.live.is_some();
            ui.set_width(250.0);
            if !active {
                ui.horizontal(|ui| {
                    ui.label("Title:");
                    ui.add_enabled(
                        buttons_enabled && view.can_configure(state),
                        egui::TextEdit::singleline(&mut state.title)
                            .desired_width(ui.available_width())
                            .hint_text(super::super::DEFAULT_TITLE),
                    );
                });
            }
            ui.add_enabled_ui(buttons_enabled, |ui| {
                ui.columns(2, |cols| {
                    cols[0].selectable_value(&mut state.panel.tab, Tab::Sell, "Sell");
                    cols[1].selectable_value(&mut state.panel.tab, Tab::Buy, "Buy");
                });
                if !active {
                    ui.weak(state.panel.tab.hint());
                    if !input.windows.inventory_open && ui.add(button("Open inventory")).clicked() {
                        input.windows.inventory_open = true;
                    }
                }
            });
            target = grid(
                ui,
                state,
                view,
                input.resources,
                input.dnd,
                grid_height,
                edit_slots,
            );
            if !active && state.panel.tab == Tab::Buy {
                let size = egui::vec2(ui.available_width(), 22.0);
                ui.add_enabled_ui(
                    buttons_enabled && Action::EditWish.enabled(state, view),
                    |ui| {
                        if ui
                            .add_sized(size, button("Edit Selected (Price/Qty)"))
                            .clicked()
                        {
                            Action::EditWish.run(state, view);
                        }
                    },
                );
            }
            if let Some(notice) = notice(state, view) {
                ui.weak(notice);
            }
            ui.separator();
            ui.add_enabled_ui(buttons_enabled, |ui| {
                ui.horizontal(|ui| {
                    action_button(ui, state, view, Action::Reset, "Reset");
                    if active {
                        if state.owned == view.live.map(|live| live.stamp) {
                            action_button(ui, state, view, Action::Offline, "Offline Vending");
                            action_button(ui, state, view, Action::Stop, "Stop");
                        }
                    } else {
                        action_button(ui, state, view, Action::Start, "Start");
                        if ui.add(button("Cancel")).clicked() {
                            input.windows.personal_store_setup_open = false;
                        }
                    }
                });
            });
        });
    input.windows.personal_store_setup_open &= open;
    if !input.windows.personal_store_setup_open {
        dismiss(state, input.dnd);
        return;
    }
    finish_drag(ctx, state, view, input.dnd, target, edit_slots);
    let enabled = input.enabled && input.dnd.dragged_item.is_none();
    if state.panel.editor.is_some() {
        editor(ctx, state, view, input.resources, enabled);
    } else if state.confirm.is_some() {
        confirmation(ctx, state, view, enabled);
    }
}

fn action_button(
    ui: &mut egui::Ui,
    state: &mut SetupUi,
    view: &View<'_>,
    action: Action,
    label: &str,
) {
    if ui
        .add_enabled(action.enabled(state, view), button(label))
        .clicked()
    {
        action.run(state, view);
    }
}

fn grid(
    ui: &mut egui::Ui,
    state: &mut SetupUi,
    view: &View<'_>,
    resources: &UiResources,
    dnd: &mut UiStateDragAndDrop,
    height: f32,
    editable: bool,
) -> Option<usize> {
    let mut target = None;
    let can_drag = editable && ui.input(|input| plain_slot_gesture(input.modifiers));
    let selected = selected_wish(state);
    let sale_tab = state.panel.tab == Tab::Sell;
    egui::ScrollArea::vertical()
        .id_source("store_setup_slots")
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let gap = 4.0;
            let grid_width = COLUMNS as f32 * (SLOT_SIZE + gap) - gap;
            let offset = ((ui.available_width() - grid_width) / 2.0).max(0.0);
            ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
            for row in 0..STORE_SLOTS.div_ceil(COLUMNS) {
                ui.horizontal(|ui| {
                    ui.add_space(offset);
                    for index in row * COLUMNS..((row + 1) * COLUMNS).min(STORE_SLOTS) {
                        let entry = entry(state, view, index);
                        let mut unused_drop = None;
                        let response = ui.add(
                            DragAndDropSlot::with_item(
                                DragAndDropId::PersonalStoreSetup,
                                entry.as_ref().map(|listing| &listing.item),
                                None,
                                view.data,
                                resources,
                                |_| false,
                                &mut dnd.dragged_item,
                                &mut unused_drop,
                                egui::Vec2::splat(SLOT_SIZE),
                            )
                            .native(can_drag && entry.is_some()),
                        );
                        if ui.rect_contains_pointer(response.rect) {
                            target = Some(index);
                            if editable && matches!(dnd.dragged_item, Some(DragAndDropId::Inventory(source)) if inventory_slot(source)) {
                                ui.painter().rect_stroke(response.rect, 2.0, egui::Stroke::new(1.0_f32, egui::Color32::LIGHT_GREEN));
                            }
                        }
                        if let Some(entry) = entry {
                            let price = format_zulies(entry.price.0);
                            ui.painter()
                                .with_clip_rect(response.rect.intersect(ui.clip_rect()))
                                .text(
                                    response.rect.center_bottom() - egui::vec2(0.0, 2.0),
                                    egui::Align2::CENTER_BOTTOM,
                                    price,
                                    egui::FontId::proportional(10.0),
                                    egui::Color32::from_rgb(255, 230, 150),
                                );
                            let highlight = if entry.invalid {
                                Some(egui::Color32::LIGHT_RED)
                            } else if !sale_tab && selected == Some(index) {
                                Some(egui::Color32::GOLD)
                            } else {
                                None
                            };
                            if let Some(color) = highlight {
                                ui.painter().rect_stroke(
                                    response.rect,
                                    2.0,
                                    egui::Stroke::new(1.0_f32, color),
                                );
                            }
                            slot_response(state, dnd, &response, index, editable);
                            tooltip(response, view, &entry);
                        }
                    }
                });
            }
        });
    target
}

fn editor(
    ctx: &egui::Context,
    state: &mut SetupUi,
    view: &View<'_>,
    resources: &UiResources,
    enabled: bool,
) {
    let editable = enabled && view.can_configure(state);
    let mut editor = state.panel.editor.take().unwrap();
    let max = editor.max_quantity(view);
    let mut open = true;
    let mut submitted = None;
    let mut cancel = false;
    egui::Window::new("Set Price")
        .id(egui::Id::new("rose_personal_store_price"))
        .frame(panel())
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .default_width(212.0)
        .resizable(false)
        .collapsible(false)
        .enabled(enabled)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(sprite) =
                    DragAndDropSlot::item_visual(Some(&editor.item), None, view.data, resources)
                        .sprite
                {
                    ui.add(
                        egui::Image::new(sprite.texture_id, egui::Vec2::splat(32.0)).uv(sprite.uv),
                    );
                }
                ui.label(item_name(view, &editor.item)).on_hover_ui(|ui| {
                    ui_add_item_tooltip(ui, view.data, None, &editor.item);
                });
            });
            let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
            let price = ui
                .horizontal(|ui| {
                    ui.label("Price:");
                    ui.add_enabled(
                        editable,
                        egui::TextEdit::singleline(&mut editor.price)
                            .char_limit(10)
                            .hint_text("price"),
                    )
                })
                .inner;
            if editable && std::mem::take(&mut editor.focus_price) {
                price.request_focus();
            }
            let mut enter = enter && price.lost_focus();
            if editor.show_quantity(max) {
                let qty = ui
                    .horizontal(|ui| {
                        ui.label("Qty:");
                        ui.add_enabled(
                            editable,
                            egui::TextEdit::singleline(&mut editor.quantity).desired_width(60.0),
                        )
                        .on_hover_text(format!("Maximum: {max}"))
                    })
                    .inner;
                enter |= qty.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                ui.add_enabled_ui(editable, |ui| {
                    for row in KEYPAD {
                        ui.columns(3, |cols| {
                            for (col, key) in cols.iter_mut().zip(row) {
                                if col
                                    .add_sized([col.available_width(), 18.0], button(key))
                                    .clicked()
                                {
                                    editor.quantity_key(key, max);
                                }
                            }
                        });
                    }
                });
            }
            if max == 0 {
                ui.weak("The inventory item in this slot changed.");
            }
            let offer = editor.offer(max);
            if offer.is_some() {
                ui.label(editor_total(offer));
            }
            ui.horizontal(|ui| {
                let save = ui
                    .add_enabled(editable && offer.is_some(), button("OK"))
                    .clicked();
                if editable && (save || enter) {
                    submitted = offer;
                }
                cancel = ui.add(button("Cancel")).clicked();
            });
        });
    if let Some((quantity, price)) = submitted {
        editor.apply(state, view, quantity, price);
    } else if open && !cancel {
        state.panel.editor = Some(editor);
    }
}

fn confirmation(ctx: &egui::Context, state: &mut SetupUi, view: &View<'_>, enabled: bool) {
    let Some(action) = state.confirm.as_ref() else {
        return;
    };
    let mut open = true;
    let text = confirmation_text(action);
    let total = confirmation_total(state, view);
    egui::Window::new("Confirm")
        .id(egui::Id::new("rose_personal_store_confirmation"))
        .frame(panel())
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .default_width(250.0)
        .resizable(false)
        .collapsible(false)
        .enabled(enabled)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.label(text);
            if !total.is_empty() {
                ui.label(total);
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(confirm_enabled(state, view), button("Confirm"))
                    .clicked()
                {
                    if let Some(action) = state.confirm.take() {
                        state.commit(action, view);
                    }
                }
                if ui.add(button("Cancel")).clicked() {
                    state.confirm = None;
                }
            });
        });
    if !open {
        state.confirm = None;
    }
}
