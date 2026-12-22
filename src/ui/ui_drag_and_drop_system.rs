use bevy::{
    prelude::{EventWriter, Query, Res, ResMut, Resource, State, With},
    window::{PrimaryWindow, Window},
};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::components::{Inventory, ItemSlot};

use crate::{
    components::PlayerCharacter,
    events::{NpcStoreEvent, PlayerCommandEvent},
    resources::{AppState, GameConnection, GameData},
    rmlui::RmlUiPort,
    ui::{DragAndDropId, UiStateWindows},
};

use super::{
    drag_and_drop_slot::primary_drag_released, ui_inventory_system::InventoryTransfer,
    ui_message_box_system::modal_message_box_open, ui_npc_store_system::SellShortcutRequest,
};

#[derive(Default, Resource)]
pub struct UiStateDragAndDrop {
    pub dragged_item: Option<DragAndDropId>,
    pub(super) inventory_transfer: Option<InventoryTransfer>,
    pub(super) npc_store_open: bool,
    pub(super) npc_sell_request: Option<SellShortcutRequest>,
    pub(crate) trade_open: bool,
    pub(crate) trade_stack_request: Option<ItemSlot>,
    pub(super) hotbar_shortcuts: Vec<PlayerCommandEvent>,
    pub(super) slot_menu_drawn: bool,
}

impl UiStateDragAndDrop {
    pub(crate) fn transfer_in_progress(&self) -> bool {
        self.inventory_transfer.is_some()
    }
}

pub(crate) fn plain_slot_gesture(modifiers: egui::Modifiers) -> bool {
    // Shift by itself is allowed (the number row may require it). Ctrl/Alt
    // belong to item shortcuts; Super/Command combinations are not game input.
    !modifiers.ctrl && !modifiers.alt && !modifiers.mac_cmd
}

pub(super) fn whole_stack_click(response: &egui::Response) -> bool {
    // Like item preview, read modifiers on the press so changing them on
    // release cannot turn a context-menu click or preview into a sale.
    response.enabled()
        && response.hovered()
        && response.ctx.input(|input| {
            input.raw.focused
                && input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::PointerButton {
                            button: egui::PointerButton::Secondary,
                            pressed: true,
                            pos,
                            modifiers,
                        } if modifiers.ctrl && !modifiers.shift && !modifiers.alt
                            && !modifiers.mac_cmd && response.rect.contains(*pos)
                    )
                })
        })
}

pub(super) fn slot_context_menu(response: &egui::Response) -> bool {
    response.ctx.input(|input| {
        // egui 0.22 opens context menus on the press. Modified right-clicks
        // belong to slot shortcuts such as preview and full-stack transfers.
        !input.pointer.button_pressed(egui::PointerButton::Secondary) || input.modifiers.is_none()
    })
}

pub(crate) fn ui_modal_open(ctx: &egui::Context, windows: &UiStateWindows) -> bool {
    windows.menu_open || native_modal_open(ctx, windows)
}

pub(super) fn native_modal_open(ctx: &egui::Context, windows: &UiStateWindows) -> bool {
    windows.settings_open || windows.exit_open || other_native_modal_open(ctx, windows)
}

fn other_native_modal_open(ctx: &egui::Context, windows: &UiStateWindows) -> bool {
    modal_message_box_open(ctx)
        || windows.create_clan_open
        || windows.party_options_open
        || number_modal_open(ctx)
}

fn number_modal_open(ctx: &egui::Context) -> bool {
    let rect = ctx.screen_rect().shrink(1.0);
    [
        rect.left_top(),
        rect.right_top(),
        rect.left_bottom(),
        rect.right_bottom(),
    ]
    .into_iter()
    .any(|corner| {
        ctx.layer_id_at(corner)
            .is_some_and(|layer| layer.id == egui::Id::new("modal_ninput"))
    })
}

pub(super) fn hotbar_input_blocked(
    ctx: &egui::Context,
    windows: &UiStateWindows,
    dnd: &UiStateDragAndDrop,
) -> bool {
    dnd.inventory_transfer.is_some()
        || dnd.slot_menu_drawn
        || dnd.dragged_item.is_some()
        || ui_modal_open(ctx, windows)
        || ctx.wants_keyboard_input()
        || ctx.data(|data| {
            data.get_temp::<bool>(egui::Id::new("rose_npc_conversation_open"))
                .unwrap_or(false)
        })
        || ctx.memory(|memory| memory.any_popup_open())
        || foreground_popup_open(ctx)
}

#[cfg(feature = "rmlui")]
pub(crate) fn native_ui_blocks_rml_pointer(
    ctx: &egui::Context,
    windows: &UiStateWindows,
    dnd: &UiStateDragAndDrop,
    port: &RmlUiPort,
) -> bool {
    other_native_modal_open(ctx, windows)
        || (windows.settings_open && !(port.settings.ready && port.settings.visible))
        || (windows.exit_open && !(port.system_menu.ready && port.system_menu.visible))
        || dnd.transfer_in_progress()
        || dnd.slot_menu_drawn
        || (!(port.conversation.ready && port.conversation.visible)
            && ctx.data(|data| {
                data.get_temp(egui::Id::new("rose_npc_conversation_open"))
                    .unwrap_or(false)
            }))
        || ctx.memory(|memory| memory.any_popup_open())
        || foreground_popup_open(ctx)
}

fn foreground_popup_open(ctx: &egui::Context) -> bool {
    let screen = ctx.screen_rect();
    // The old number input is a foreground area, not an egui Memory popup.
    // Expand the hit-test to cover any such area, even with no focused field.
    ctx.memory(|memory| {
        memory
            .layer_id_at(screen.center(), screen.width().max(screen.height()))
            .is_some_and(|layer| layer.order == egui::Order::Foreground)
    })
}

pub fn ui_drag_and_drop_system(
    mut egui_context: EguiContexts,
    mut dnd: ResMut<UiStateDragAndDrop>,
    state: Res<State<AppState>>,
    windows: Res<UiStateWindows>,
    window: Query<&Window, With<PrimaryWindow>>,
    player: Query<&Inventory, With<PlayerCharacter>>,
    connection: Option<Res<GameConnection>>,
    game_data: Res<GameData>,
    mut player_commands: EventWriter<PlayerCommandEvent>,
    mut npc_store_events: EventWriter<NpcStoreEvent>,
    rml_ui: Option<Res<RmlUiPort>>,
) {
    let inventory = player.get_single().ok().filter(|_| {
        *state.get() == AppState::Game
            && connection.is_some_and(|conn| !conn.client_message_tx.is_closed())
    });
    let Some(inventory) = inventory else {
        *dnd = UiStateDragAndDrop::default();
        return;
    };
    let ctx = egui_context.ctx_mut();

    // This system runs in PostUpdate, after the chat field, popups and other
    // UI have had a chance to take focus in the same frame as the key press.
    let window_focused = window.get_single().is_ok_and(|window| window.focused);
    let blocked = !window_focused || hotbar_input_blocked(ctx, &windows, &dnd);
    if blocked {
        dnd.hotbar_shortcuts.clear();
    } else {
        player_commands.send_batch(dnd.hotbar_shortcuts.drain(..));
    }

    let modal = ui_modal_open(ctx, &windows) || dnd.inventory_transfer.is_some();
    let (focused, pointer_down, released_in_window) = ctx.input(|input| {
        let released = primary_drag_released(input);
        let inside = input
            .pointer
            .interact_pos()
            .is_some_and(|pos| input.screen_rect().contains(pos));
        (
            input.raw.focused,
            input.pointer.primary_down(),
            released && inside,
        )
    });
    if modal
        || !focused
        || !window_focused
        || (!windows.inventory_open && matches!(dnd.dragged_item, Some(DragAndDropId::Costume(_))))
    {
        dnd.dragged_item = None;
    } else if !pointer_down {
        let dropped = dnd.dragged_item.take();
        if released_in_window
            && !dnd.slot_menu_drawn
            && !ctx.memory(|m| m.any_popup_open())
            && !foreground_popup_open(ctx)
            && !ctx.is_pointer_over_area()
            && !rml_ui.is_some_and(|ui| ui.pointer_over_ui())
        {
            match dropped {
                // Only bag items may be dropped on the ground, not worn gear or costumes.
                Some(DragAndDropId::Inventory(slot @ ItemSlot::Inventory(..))) => {
                    dnd.inventory_transfer = inventory
                        .get_item(slot)
                        .and_then(|item| InventoryTransfer::drop_item(slot, item, &game_data));
                }
                Some(DragAndDropId::Hotbar(page, slot)) => {
                    player_commands.send(PlayerCommandEvent::SetHotbar(page, slot, None));
                }
                Some(DragAndDropId::NpcStoreBuyList(index)) => {
                    npc_store_events.send(NpcStoreEvent::RemoveFromBuyList(index));
                }
                Some(DragAndDropId::NpcStoreSellList(index)) => {
                    npc_store_events.send(NpcStoreEvent::RemoveFromSellList(index));
                }
                _ => {}
            }
        }
    }
    dnd.slot_menu_drawn = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_stack_shortcut_requires_a_ctrl_secondary_press_over_an_enabled_slot() {
        use egui::{Modifiers, PointerButton};

        let rect = egui::Rect::from_min_size(egui::pos2(16.0, 20.0), egui::vec2(40.0, 40.0));
        let pos = rect.center();
        for (button, modifiers, pressed, hovered, enabled, expected) in [
            (PointerButton::Secondary, Modifiers::CTRL, true, true, true, true),
            (PointerButton::Secondary, Modifiers::CTRL, false, true, true, false),
            (PointerButton::Primary, Modifiers::CTRL, true, true, true, false),
            (PointerButton::Secondary, Modifiers::NONE, true, true, true, false),
            (PointerButton::Secondary, Modifiers::CTRL | Modifiers::SHIFT, true, true, true, false),
            (PointerButton::Secondary, Modifiers::CTRL | Modifiers::ALT, true, true, true, false),
            (PointerButton::Secondary, Modifiers::CTRL, true, false, true, false),
            (PointerButton::Secondary, Modifiers::CTRL, true, true, false, false),
        ] {
            let ctx = egui::Context::default();
            let events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button, pressed, modifiers },
            ];
            let _ = ctx.run(egui::RawInput { events, modifiers, ..Default::default() }, |ctx| {
                crate::rmlui::with_hit_ui(ctx, "test_slot", rect, enabled, |ui| {
                    let response = ui.interact_with_hovered(rect, hovered, ui.id(), egui::Sense::click());
                    assert_eq!(whole_stack_click(&response), expected);
                });
            });
        }
    }

    #[test]
    fn hotbar_shortcuts_respect_text_and_popups_without_closing_the_inventory() {
        let ctx = egui::Context::default();
        let windows = UiStateWindows {
            inventory_open: true,
            ..Default::default()
        };
        let mut dnd = UiStateDragAndDrop::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(!hotbar_input_blocked(ctx, &windows, &dnd));
            dnd.slot_menu_drawn = true;
            assert!(hotbar_input_blocked(ctx, &windows, &dnd));
            dnd.slot_menu_drawn = false;
            ctx.memory_mut(|memory| memory.open_popup(egui::Id::new("test_popup")));
            assert!(hotbar_input_blocked(ctx, &windows, &dnd));
            ctx.memory_mut(|memory| memory.close_popup());
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.text_edit_singleline(&mut String::new()).request_focus();
            });
            assert!(hotbar_input_blocked(ctx, &windows, &dnd));
        });
    }

    #[test]
    fn foreground_quantity_dialog_blocks_even_without_text_focus() {
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::Area::new(egui::Id::new("test_quantity"))
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| ui.label("Amount"));
            });
        }
        assert!(foreground_popup_open(&ctx));
    }
}
