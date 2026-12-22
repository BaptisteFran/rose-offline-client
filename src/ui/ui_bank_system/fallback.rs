use crate::ui::rose_style::{button, panel};

use super::*;

const HINT: &str = "Drag items between your inventory and storage to deposit or withdraw them, or between storage slots to reorder them.";
const KEYPAD: [[(&str, AmountAction); 3]; 4] = [
    [
        ("7", AmountAction::Digit('7')),
        ("8", AmountAction::Digit('8')),
        ("9", AmountAction::Digit('9')),
    ],
    [
        ("4", AmountAction::Digit('4')),
        ("5", AmountAction::Digit('5')),
        ("6", AmountAction::Digit('6')),
    ],
    [
        ("1", AmountAction::Digit('1')),
        ("2", AmountAction::Digit('2')),
        ("3", AmountAction::Digit('3')),
    ],
    [
        ("0", AmountAction::Digit('0')),
        ("DEL", AmountAction::Delete),
        ("MAX", AmountAction::Max),
    ],
];

pub(super) fn show(
    ctx: &egui::Context,
    state: &mut UiStateBank,
    bank: &mut BankUi<'_, '_, '_, '_>,
    enabled: bool,
) -> bool {
    let mut open = true;
    let mut action = None;
    let pane_enabled = enabled && state.amount.is_none();
    let buttons_enabled = pane_enabled && bank.dnd.dragged_item.is_none();
    let can_drag = pane_enabled && ctx.input(|i| plain_slot_gesture(i.modifiers));
    let screen = ctx.screen_rect();
    let width = (screen.width() - 24.0).clamp(1.0, 372.0);
    let grid_height = (screen.height() - 178.0).clamp(30.0, 220.0);
    let window = egui::Window::new("Storage")
        .id(egui::Id::new("native_bank"))
        .frame(panel())
        .default_pos(egui::pos2(32.0, 80.0))
        .default_width(width)
        .min_width(0.0)
        .resizable(false)
        .collapsible(false)
        .enabled(pane_enabled)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.weak(HINT);
            ui.add_enabled_ui(buttons_enabled, |ui| {
                ui.columns(TAB_LABELS.len(), |cols| {
                    for (page, (col, label)) in cols.iter_mut().zip(TAB_LABELS).enumerate() {
                        if col
                            .add_sized(
                                [col.available_width(), 22.0],
                                egui::SelectableLabel::new(state.current_page == page, label),
                            )
                            .clicked()
                        {
                            action = Some(Action::Page(page));
                        }
                    }
                });
            });

            egui::ScrollArea::vertical()
                .id_source(("bank_grid", state.current_page))
                .max_height(grid_height)
                .auto_shrink([false, true])
                .enable_scrolling(pane_enabled)
                .drag_to_scroll(false)
                .show(ui, |ui| {
                    ui.set_enabled(pane_enabled && action.is_none());
                    ui.push_id(state.input_generation, |ui| {
                        let gap = 4.0;
                        let gaps = gap * (BANK_SLOTS_PER_ROW - 1) as f32;
                        let size = ((ui.available_width() - gaps) / BANK_SLOTS_PER_ROW as f32)
                            .clamp(1.0, SLOT_SIZE);
                        let offset =
                            ((ui.available_width() - gaps - size * BANK_SLOTS_PER_ROW as f32)
                                / 2.0)
                                .max(0.0);
                        ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                        for row in 0..BANK_SLOTS_PER_PAGE / BANK_SLOTS_PER_ROW {
                            ui.horizontal(|ui| {
                                ui.add_space(offset);
                                for column in 0..BANK_SLOTS_PER_ROW {
                                    let index = row * BANK_SLOTS_PER_ROW + column;
                                    bank.slot(state, index, SlotLayout::Egui(ui, size), can_drag);
                                }
                            });
                        }
                    });
                });

            ui.add_enabled_ui(buttons_enabled && state.amount.is_none(), |ui| {
                ui.vertical_centered(|ui| {
                    if ui.add_sized([60.0, 22.0], button("Sort")).clicked() {
                        action = Some(Action::Sort);
                    }
                });
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label("Storage zulies:");
                ui.colored_label(ZULY_COLOR, balance_label(state.bank_money));
            });
            ui.add_enabled_ui(buttons_enabled && state.amount.is_none(), |ui| {
                ui.columns(2, |cols| {
                    for (col, (label, event)) in cols
                        .iter_mut()
                        .zip([("Deposit", Action::Deposit), ("Withdraw", Action::Withdraw)])
                    {
                        if col
                            .add_sized([col.available_width(), 22.0], button(label))
                            .clicked()
                        {
                            action = Some(event);
                        }
                    }
                });
                if ui
                    .add_sized([ui.available_width(), 22.0], button("Close"))
                    .clicked()
                {
                    action = Some(Action::Close);
                }
            });
        });
    if !open || action.is_some_and(|action| !bank.action(ctx, state, action)) {
        return false;
    }

    if let Some(window) = window {
        let active =
            enabled && bank.dnd.dragged_item.is_none() && bank.dnd.inventory_transfer.is_none();
        let live = bank.amounts(state.bank_money);
        if let Some(amount) = state.amount.as_mut() {
            if let Some(action) = show_amount(ctx, window.response.rect, amount, live, bank, active)
            {
                bank.action(ctx, state, Action::Amount(action));
            }
        }
    }
    true
}

fn show_amount(
    ctx: &egui::Context,
    anchor: egui::Rect,
    amount: &mut AmountPrompt,
    live: BankAmounts<'_>,
    bank: &BankUi<'_, '_, '_, '_>,
    enabled: bool,
) -> Option<AmountAction> {
    let mut action = None;
    let mut open = true;
    let opening = amount.focus_on_show;
    if !enabled {
        blur_amount(ctx);
    }
    let width = (anchor.width() - 28.0).clamp(1.0, 212.0);
    let scroll_height = (ctx.screen_rect().height() - 105.0).clamp(30.0, 278.0);
    let target_height = if ctx.screen_rect().height() <= 390.0 {
        30.0
    } else {
        40.0
    };
    let window = egui::Window::new(amount.title())
        .id(egui::Id::new("native_bank_amount"))
        .frame(panel())
        .default_width(width)
        .min_width(0.0)
        .pivot(egui::Align2::CENTER_CENTER)
        .fixed_pos(anchor.center())
        .collapsible(false)
        .resizable(false)
        .enabled(enabled)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.set_width(width);
            let mut scroll = egui::ScrollArea::vertical()
                .id_source("bank_amount_controls")
                .max_height(scroll_height)
                .enable_scrolling(enabled)
                .auto_shrink([false, true]);
            if opening {
                scroll = scroll.vertical_scroll_offset(0.0);
            }
            scroll.show(ui, |ui| {
                if let Some(item) = amount.item(live) {
                    ui.horizontal(|ui| {
                        if let Some(sprite) = DragAndDropSlot::item_visual(
                            Some(item),
                            None,
                            bank.game_data,
                            bank.ui_resources,
                        )
                        .sprite
                        {
                            ui.add(
                                egui::Image::new(sprite.texture_id, egui::Vec2::splat(32.0))
                                    .uv(sprite.uv),
                            );
                        }
                        ui.label(item_name(bank.game_data, item)).on_hover_ui(|ui| {
                            ui_add_item_tooltip(ui, bank.game_data, bank.tooltip, item);
                        });
                    });
                }
                let had_focus = ctx.memory(|mem| mem.has_focus(egui::Id::new(AMOUNT_FIELD)));
                if opening && enabled {
                    amount.focus(ctx);
                }
                let field_width = ui.available_width();
                let field = ui.add_sized(
                    [field_width, target_height],
                    amount.text_edit().desired_width(field_width),
                );
                if enabled
                    && had_focus
                    && field.lost_focus()
                    && ctx.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    action = Some(AmountAction::Confirm);
                }
                ui.weak(amount.help(live));
                for row in KEYPAD {
                    ui.columns(row.len(), |cols| {
                        for (col, (label, key)) in cols.iter_mut().zip(row) {
                            if col
                                .add_sized([col.available_width(), target_height], button(label))
                                .clicked()
                            {
                                action = Some(key);
                            }
                        }
                    });
                }
            });
            ui.columns(2, |cols| {
                let can_confirm = amount.confirmed_amount(live).is_some();
                if cols[0]
                    .add_enabled_ui(can_confirm, |col| {
                        col.add_sized([col.available_width(), target_height], button("OK"))
                            .clicked()
                    })
                    .inner
                {
                    action = Some(AmountAction::Confirm);
                }
                let cancel = &mut cols[1];
                if cancel
                    .add_sized([cancel.available_width(), target_height], button("Cancel"))
                    .clicked()
                {
                    action = Some(AmountAction::Cancel);
                }
            });
        });
    if opening && enabled {
        if let Some(window) = window {
            ctx.move_to_top(window.response.layer_id);
        }
    }
    if !open {
        return Some(AmountAction::Cancel);
    }
    enabled.then_some(action).flatten()
}
