use bevy::{
    ecs::query::WorldQuery,
    input::keyboard::ScanCode,
    prelude::{EventWriter, Input, KeyCode, Local, Query, Res, ResMut, With},
};
use bevy_egui::{egui, EguiContexts};

use rose_game_common::components::{
    Equipment, Hotbar, HotbarSlot, Inventory, InventoryPageType, ItemSlot, SkillList,
    HOTBAR_PAGE_SIZE,
};

use crate::{
    components::{Cooldowns, Dead, PlayerCharacter},
    events::PlayerCommandEvent,
    resources::{GameConnection, GameData, UiResources},
    rmlui::{with_hit_ui, Panel, RmlUiPort},
    systems::can_activate_skill,
    ui::{
        rose_style::{button, panel},
        tooltips::{PlayerTooltipQuery, PlayerTooltipQueryItem, SkillTooltipType},
        ui_add_item_tooltip, ui_add_skill_tooltip, DragAndDropId, DragAndDropSlot,
        UiStateDragAndDrop, UiStateWindows,
    },
    Config,
};

use super::{
    ui_drag_and_drop_system::{
        hotbar_input_blocked, plain_slot_gesture, slot_context_menu, ui_modal_open,
    },
    ui_inventory_system::{
        can_store_item, ctrl_clicked_slot, item_activation, request_deposit, GetItem,
    },
};

const SLOTS_PER_BAR: usize = 12;
const BAR_KEYS: [[(KeyCode, &str); SLOTS_PER_BAR]; 2] = [
    [
        (KeyCode::Key1, "1"),
        (KeyCode::Key2, "2"),
        (KeyCode::Key3, "3"),
        (KeyCode::Key4, "4"),
        (KeyCode::Key5, "5"),
        (KeyCode::Key6, "6"),
        (KeyCode::Key7, "7"),
        (KeyCode::Key8, "8"),
        (KeyCode::Key9, "9"),
        (KeyCode::Key0, "0"),
        (KeyCode::Minus, "-"),
        (KeyCode::Equals, "="),
    ],
    [
        (KeyCode::F1, "F1"),
        (KeyCode::F2, "F2"),
        (KeyCode::F3, "F3"),
        (KeyCode::F4, "F4"),
        (KeyCode::F5, "F5"),
        (KeyCode::F6, "F6"),
        (KeyCode::F7, "F7"),
        (KeyCode::F8, "F8"),
        (KeyCode::F9, "F9"),
        (KeyCode::F10, "F10"),
        (KeyCode::F11, "F11"),
        (KeyCode::F12, "F12"),
    ],
];

const RML_BARS: [(&str, &str, &str); BAR_KEYS.len()] = [
    ("quickbar", "quickbar-drag", "quickbar-lock"),
    ("quickbar2", "quickbar2-drag", "quickbar2-lock"),
];

// Winit's desktop scan codes keep these on the same physical keys as
// KeyboardEvent.code, even when e.g. AZERTY sends a symbol for Digit1.
const PC_SCAN_CODES: [[u32; SLOTS_PER_BAR]; 2] = [
    [
        0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
    ],
    [
        0x3b, 0x3c, 0x3d, 0x3e, 0x3f, 0x40, 0x41, 0x42, 0x43, 0x44, 0x57, 0x58,
    ],
];
const MAC_SCAN_CODES: [[u32; SLOTS_PER_BAR]; 2] = [
    [
        0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1a, 0x1c, 0x19, 0x1d, 0x1b, 0x18,
    ],
    [
        0x7a, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6d, 0x67, 0x6f,
    ],
];

fn shortcut_pressed(
    scans: &Input<ScanCode>,
    keys: &Input<KeyCode>,
    bar: usize,
    slot: usize,
) -> bool {
    let codes = if cfg!(target_os = "macos") {
        &MAC_SCAN_CODES
    } else if cfg!(any(target_os = "windows", target_os = "linux")) {
        &PC_SCAN_CODES
    } else {
        return keys.just_pressed(BAR_KEYS[bar][slot].0);
    };
    scans.just_pressed(ScanCode(codes[bar][slot]))
}

fn desktop_slot_id(bar: usize, slot: usize) -> usize {
    bar * SLOTS_PER_BAR + slot
}

fn server_slot(bar: usize, slot: usize) -> (usize, usize) {
    // Web desktop hot icon ids are 0..12 and 12..24, not server page numbers.
    let id = desktop_slot_id(bar, slot);
    (id / HOTBAR_PAGE_SIZE, id % HOTBAR_PAGE_SIZE)
}

fn rml_slot_id(bar: usize, slot: usize) -> String {
    format!("quick-slot-{}", desktop_slot_id(bar, slot))
}

fn pressed_slots<'a>(
    visible: [bool; BAR_KEYS.len()],
    scans: &'a Input<ScanCode>,
    keys: &'a Input<KeyCode>,
) -> impl Iterator<Item = (usize, usize)> + 'a {
    (0..BAR_KEYS.len() * SLOTS_PER_BAR).filter_map(move |id| {
        let (bar, slot) = (id / SLOTS_PER_BAR, id % SLOTS_PER_BAR);
        (visible[bar] && shortcut_pressed(scans, keys, bar, slot)).then(|| server_slot(bar, slot))
    })
}

#[derive(Default)]
pub struct UiStateHotBar {
    locked: [bool; BAR_KEYS.len()],
    rml_positions: [Option<egui::Pos2>; BAR_KEYS.len()],
    rml_lock_input_enabled: [bool; BAR_KEYS.len()],
}

impl UiStateHotBar {
    fn update_rml_locks(&mut self, enabled: [bool; BAR_KEYS.len()], clicks: Vec<String>) {
        // RmlUi reports the previous frame's clicks; don't replay one from a hidden or disabled bar.
        let was_enabled = std::mem::replace(&mut self.rml_lock_input_enabled, enabled);
        for id in clicks {
            if let Some(bar) = RML_BARS.iter().position(|&(_, _, lock_id)| id == lock_id) {
                if enabled[bar] && was_enabled[bar] {
                    self.locked[bar] = !self.locked[bar];
                }
            }
        }
    }
}

#[derive(WorldQuery)]
pub struct PlayerQuery<'w> {
    hotbar: &'w Hotbar,
    cooldowns: &'w Cooldowns,
    equipment: &'w Equipment,
    inventory: &'w Inventory,
    skill_list: &'w SkillList,
    dead: Option<&'w Dead>,
}

fn hotbar_slot(hotbar: &Hotbar, (page, index): (usize, usize)) -> Option<&HotbarSlot> {
    hotbar.pages.get(page)?.get(index)?.as_ref()
}

fn slot_activation(
    player: &PlayerQueryItem,
    (page, index): (usize, usize),
    game_data: &GameData,
) -> Option<(&'static str, PlayerCommandEvent)> {
    match hotbar_slot(player.hotbar, (page, index))? {
        HotbarSlot::Skill(slot) => {
            let skill = game_data
                .skills
                .get_skill(player.skill_list.get_skill(*slot)?)?;
            can_activate_skill(skill).then_some(("Use", PlayerCommandEvent::UseHotbar(page, index)))
        }
        HotbarSlot::Inventory(slot) => {
            let item = (player.equipment, player.inventory).get_item(*slot)?;
            let (label, command) = item_activation(*slot, &item, game_data)?;
            // UseHotbar only handles skills and consumables in the native command system.
            if matches!(command, PlayerCommandEvent::UseItem(_)) {
                Some((label, PlayerCommandEvent::UseHotbar(page, index)))
            } else {
                Some((label, command))
            }
        }
        _ => None,
    }
}

fn dropped_hotbar_slot(player: &PlayerQueryItem, source: DragAndDropId) -> Option<HotbarSlot> {
    match source {
        DragAndDropId::Inventory(ItemSlot::Inventory(InventoryPageType::ItemMall, _)) => None,
        DragAndDropId::Inventory(slot) => (player.equipment, player.inventory)
            .get_item(slot)
            .map(|_| HotbarSlot::Inventory(slot)),
        DragAndDropId::Skill(slot) => player
            .skill_list
            .get_skill(slot)
            .map(|_| HotbarSlot::Skill(slot)),
        DragAndDropId::Hotbar(page, index) => hotbar_slot(player.hotbar, (page, index)).cloned(),
        _ => None,
    }
}

enum HotbarSlotView<'a> {
    Egui {
        key: &'a str,
        size: f32,
    },
    Rml {
        panel: &'a mut Panel,
        id: String,
        rect: Option<egui::Rect>,
    },
}

fn ui_add_hotbar_slot(
    ui: &mut egui::Ui,
    (page, index): (usize, usize),
    view: HotbarSlotView<'_>,
    player: &PlayerQueryItem,
    player_tooltip: Option<&PlayerTooltipQueryItem>,
    game_data: &GameData,
    ui_resources: &UiResources,
    dnd: &mut UiStateDragAndDrop,
    drag_enabled: bool,
    bank_open: bool,
    events: &mut EventWriter<PlayerCommandEvent>,
) {
    let entry = hotbar_slot(player.hotbar, (page, index));
    let item = match entry {
        Some(HotbarSlot::Inventory(slot)) => (player.equipment, player.inventory).get_item(*slot),
        _ => None,
    };
    let skill = match entry {
        Some(HotbarSlot::Skill(slot)) => player.skill_list.get_skill(*slot),
        _ => None,
    };
    let id = DragAndDropId::Hotbar(page, index);
    let size = match &view {
        HotbarSlotView::Egui { size, .. } => egui::vec2(*size, *size),
        HotbarSlotView::Rml { rect, .. } => rect.map_or(egui::Vec2::ZERO, |rect| rect.size()),
    };
    let mut dropped_item = None;
    let slot = if skill.is_some() {
        DragAndDropSlot::with_skill(
            id,
            skill.as_ref(),
            Some(player.cooldowns),
            game_data,
            ui_resources,
            |_| true,
            &mut dnd.dragged_item,
            &mut dropped_item,
            size,
        )
    } else {
        DragAndDropSlot::with_item(
            id,
            item.as_ref(),
            Some(player.cooldowns),
            game_data,
            ui_resources,
            |_| true,
            &mut dnd.dragged_item,
            &mut dropped_item,
            size,
        )
    };
    let plain_gesture = ui.input(|input| plain_slot_gesture(input.modifiers));
    let drag_enabled = drag_enabled && plain_gesture;
    let accepts = |source: &DragAndDropId| {
        !matches!(source, DragAndDropId::Hotbar(p, i) if (*p, *i) == (page, index))
            && dropped_hotbar_slot(player, *source).is_some()
    };
    let response = match view {
        HotbarSlotView::Egui { key, .. } => {
            let response = slot.native(drag_enabled).show_filtered(ui, accepts);
            let hint = egui::pos2(response.rect.center().x, response.rect.max.y - 2.0);
            let font = egui::FontId::proportional(10.0);
            ui.painter().text(
                hint + egui::vec2(1.0, 1.0),
                egui::Align2::CENTER_BOTTOM,
                key,
                font.clone(),
                egui::Color32::BLACK,
            );
            ui.painter().text(
                hint,
                egui::Align2::CENTER_BOTTOM,
                key,
                font,
                egui::Color32::WHITE,
            );
            response
        }
        HotbarSlotView::Rml { panel, id, rect } => {
            let level = skill
                .and_then(|skill_id| game_data.skills.get_skill(skill_id))
                .filter(|skill_data| skill_data.level > 1)
                .map_or_else(String::new, |skill_data| {
                    format!("Lv. {}", skill_data.level)
                });
            let hovered = panel.hovered() == Some(id.as_str());
            panel.set_text(format!("{id}-level"), level);
            panel.set_slot(id, slot.rml_visual());
            let Some(rect) = rect else {
                return;
            };
            ui.allocate_ui_at_rect(rect, |ui| {
                ui.push_id((page, index), |ui| {
                    slot.rml_hit_only(drag_enabled, hovered)
                        .show_filtered(ui, accepts)
                })
                .inner
            })
            .inner
        }
    };

    if let Some(source) = dropped_item {
        if let Some(slot) = dropped_hotbar_slot(player, source) {
            // Copy both entries before queueing the server writes; neither bar owns local slots.
            events.send(PlayerCommandEvent::SetHotbar(page, index, Some(slot)));
            if let DragAndDropId::Hotbar(src_page, src_index) = source {
                events.send(PlayerCommandEvent::SetHotbar(
                    src_page,
                    src_index,
                    entry.cloned(),
                ));
            }
        }
    }

    if ui.is_enabled() && entry.is_some() {
        let activation = slot_activation(player, (page, index), game_data);
        let bank_deposit = match (entry, &item) {
            (Some(HotbarSlot::Inventory(slot)), Some(item))
                if bank_open && can_store_item(*slot, item, game_data) =>
            {
                Some((*slot, item))
            }
            _ => None,
        };
        if let Some((slot, item)) = bank_deposit.filter(|_| ctrl_clicked_slot(ui, &response)) {
            request_deposit(slot, item, dnd, events);
        } else if response.double_clicked() && plain_gesture {
            if let Some((_, command)) = activation {
                events.send(command);
            }
        } else if slot_context_menu(&response) {
            response.clone().context_menu(|ui| {
                dnd.slot_menu_drawn = true;
                if let Some((label, command)) = activation {
                    if ui.add(button(label)).clicked() {
                        events.send(command);
                        ui.close_menu();
                    }
                }
                if ui.add(button("Clear shortcut")).clicked() {
                    events.send(PlayerCommandEvent::SetHotbar(page, index, None));
                    ui.close_menu();
                }
            });
        }
    }

    if let Some(item) = &item {
        response.on_hover_ui(|ui| ui_add_item_tooltip(ui, game_data, player_tooltip, item));
    } else if let Some(skill) = skill {
        response.on_hover_ui(|ui| {
            ui_add_skill_tooltip(
                ui,
                SkillTooltipType::Simple,
                game_data,
                player_tooltip,
                skill,
            );
        });
    }
}

fn position_rml_hotbar(
    panel: &mut Panel,
    id: &str,
    position: &mut Option<egui::Pos2>,
    screen: egui::Rect,
    rect: egui::Rect,
    delta: egui::Vec2,
) {
    if !screen.is_positive() {
        return;
    }
    if delta != egui::Vec2::ZERO {
        *position = Some(position.unwrap_or(rect.min) + delta);
    }
    let Some(position) = position.as_mut() else {
        return;
    };
    let max = screen.max - rect.size();
    position.x = position.x.clamp(screen.min.x, max.x.max(screen.min.x));
    position.y = position.y.clamp(screen.min.y, max.y.max(screen.min.y));

    // Percentages keep the offsets in the viewport's coordinate space across UI scales.
    let offset = *position - screen.min;
    let left = 100.0 * offset.x / screen.width();
    let top = 100.0 * offset.y / screen.height();
    // The wrapped layout uses auto width with both edges set; move both to retain its width.
    let right = 100.0 * (screen.width() - offset.x - rect.width()) / screen.width();
    panel.set_property(id, "margin-left", "0");
    panel.set_property(id, "bottom", "auto");
    panel.set_property(id, "left", format!("{left:.4}%"));
    panel.set_property(id, "top", format!("{top:.4}%"));
    panel.set_property(id, "right", format!("{right:.4}%"));
}

fn show_rml_hotbars(
    ctx: &egui::Context,
    panel: &mut Panel,
    state: &mut UiStateHotBar,
    visible: [bool; BAR_KEYS.len()],
    enabled: bool,
    player: &PlayerQueryItem,
    player_tooltip: Option<&PlayerTooltipQueryItem>,
    game_data: &GameData,
    ui_resources: &UiResources,
    dnd: &mut UiStateDragAndDrop,
    bank_open: bool,
    events: &mut EventWriter<PlayerCommandEvent>,
) {
    let screen = ctx.screen_rect();
    for (bar, (id, drag_id, _)) in RML_BARS.into_iter().enumerate() {
        panel.set_class(id, "quick-hidden", !visible[bar]);
        if !visible[bar] {
            continue;
        }
        let locked = state.locked[bar];
        panel.set_class(id, "quick-locked", locked);
        let rect = panel.rect(id);
        let drag_rect = panel.rect(drag_id);
        let slot_area =
            rect.unwrap_or_else(|| egui::Rect::from_min_size(screen.min, egui::Vec2::ZERO));
        let delta = with_hit_ui(ctx, id, slot_area, enabled, |ui| {
            let delta = if ui.is_enabled() && !locked && dnd.dragged_item.is_none() {
                drag_rect
                    .map(|rect| {
                        ui.interact_with_hovered(
                            rect,
                            panel.hovered() == Some(drag_id) && ui.rect_contains_pointer(rect),
                            ui.id().with(drag_id),
                            egui::Sense::drag(),
                        )
                    })
                    .filter(|response| response.dragged_by(egui::PointerButton::Primary))
                    .map_or(egui::Vec2::ZERO, |response| response.drag_delta())
            } else {
                egui::Vec2::ZERO
            };
            for slot in 0..SLOTS_PER_BAR {
                let id = rml_slot_id(bar, slot);
                let rect = panel.rect(&id).filter(|rect| rect.is_positive());
                ui_add_hotbar_slot(
                    ui,
                    server_slot(bar, slot),
                    HotbarSlotView::Rml { panel, id, rect },
                    player,
                    player_tooltip,
                    game_data,
                    ui_resources,
                    dnd,
                    !locked,
                    bank_open,
                    events,
                );
            }
            delta
        });
        if let Some(rect) = rect {
            position_rml_hotbar(
                panel,
                id,
                &mut state.rml_positions[bar],
                screen,
                rect,
                delta,
            );
        }
    }
}

pub fn ui_hotbar_system(
    mut egui_context: EguiContexts,
    mut state: Local<UiStateHotBar>,
    mut dnd: ResMut<UiStateDragAndDrop>,
    windows: Res<UiStateWindows>,
    keys: Res<Input<KeyCode>>,
    scans: Res<Input<ScanCode>>,
    player: Query<PlayerQuery, With<PlayerCharacter>>,
    player_tooltip: Query<PlayerTooltipQuery, With<PlayerCharacter>>,
    mut events: EventWriter<PlayerCommandEvent>,
    game_data: Res<GameData>,
    ui_resources: Res<UiResources>,
    game_connection: Option<Res<GameConnection>>,
    mut rml_port: Option<ResMut<RmlUiPort>>,
    config: Res<Config>,
) {
    let Ok(player) = player.get_single() else {
        if let Some(port) = rml_port.as_deref_mut() {
            port.quickbars.visible = false;
            let _ = port.quickbars.take_clicks();
        }
        state.rml_lock_input_enabled.fill(false);
        return;
    };
    let visible = [
        config.interface.quickbar_enabled,
        config.interface.quickbar2_enabled,
    ];
    let player_tooltip = player_tooltip.get_single().ok();
    let ctx = egui_context.ctx_mut();
    let connected = game_connection.is_some_and(|conn| !conn.client_message_tx.is_closed());
    let enabled = connected
        && player.dead.is_none()
        && !ui_modal_open(ctx, &windows)
        && dnd.inventory_transfer.is_none();

    if enabled
        && !hotbar_input_blocked(ctx, &windows, &dnd)
        && ctx.input(|input| input.raw.focused && plain_slot_gesture(input.raw.modifiers))
        && !keys.any_pressed([KeyCode::SuperLeft, KeyCode::SuperRight])
    {
        for slot in pressed_slots(visible, &scans, &keys) {
            if let Some((_, command)) = slot_activation(&player, slot, &game_data) {
                dnd.hotbar_shortcuts.push(command);
            }
        }
    }

    if let Some(port) = rml_port.as_deref_mut() {
        let native_pointer_blocked = port.native_pointer_blocked();
        let quickbars = &mut port.quickbars;
        if !quickbars.visible {
            state.rml_lock_input_enabled.fill(false);
        }
        quickbars.visible = quickbars.ready && visible.into_iter().any(|shown| shown);
        // Slot clicks go through the hit-only widgets, not the RmlUi click queue.
        let clicks = quickbars.take_clicks();
        if quickbars.ready {
            let enabled = enabled && ctx.input(|input| input.raw.focused);
            state.update_rml_locks(
                visible.map(|shown| shown && enabled && !native_pointer_blocked),
                clicks,
            );
            show_rml_hotbars(
                ctx,
                quickbars,
                &mut state,
                visible,
                enabled,
                &player,
                player_tooltip.as_ref(),
                &game_data,
                &ui_resources,
                &mut dnd,
                windows.bank_open,
                &mut events,
            );
            return;
        }
    }
    state.rml_lock_input_enabled.fill(false);

    const GAP: f32 = 4.0;
    const LOCK_WIDTH: f32 = 62.0;
    let screen = ctx.screen_rect();
    let frame = panel();
    let margin = frame.inner_margin.sum() + frame.outer_margin.sum();
    let extra_width = LOCK_WIDTH + GAP * SLOTS_PER_BAR as f32 + margin.x;
    let size = ((screen.width() - extra_width - 12.0) / SLOTS_PER_BAR as f32).clamp(22.0, 40.0);
    let width = size * SLOTS_PER_BAR as f32 + extra_width;
    let height = size + margin.y;
    for (bar, bindings) in BAR_KEYS.iter().enumerate() {
        if !visible[bar] {
            continue;
        }
        let locked = &mut state.locked[bar];
        egui::Window::new(if bar == 0 { "Quickbar 1" } else { "Quickbar 2" })
            .frame(frame)
            .title_bar(false)
            .auto_sized()
            .movable(!*locked)
            .enabled(enabled)
            .default_pos(egui::pos2(
                screen.center().x - width / 2.0,
                screen.bottom() - 10.0 - height - (height + 6.0) * bar as f32,
            ))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                ui.horizontal(|ui| {
                    for (slot, &(_, key)) in bindings.iter().enumerate() {
                        ui_add_hotbar_slot(
                            ui,
                            server_slot(bar, slot),
                            HotbarSlotView::Egui { key, size },
                            &player,
                            player_tooltip.as_ref(),
                            &game_data,
                            &ui_resources,
                            &mut dnd,
                            !*locked,
                            windows.bank_open,
                            &mut events,
                        );
                    }
                    let label = if *locked { "Unlock" } else { "Lock" };
                    if ui
                        .add(button(label).min_size(egui::vec2(LOCK_WIDTH, size)))
                        .clicked()
                    {
                        *locked = !*locked;
                    }
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_game_common::components::HOTBAR_NUM_PAGES;

    #[test]
    fn desktop_bars_match_the_web_ids_across_server_page_boundaries() {
        assert_eq!((HOTBAR_NUM_PAGES, HOTBAR_PAGE_SIZE), (4, 8));
        assert_eq!(server_slot(0, 7), (0, 7));
        assert_eq!(server_slot(0, 8), (1, 0));
        assert_eq!(server_slot(0, 11), (1, 3));
        assert_eq!(server_slot(1, 0), (1, 4));
        assert_eq!(server_slot(1, 3), (1, 7));
        assert_eq!(server_slot(1, 4), (2, 0));
        assert_eq!(server_slot(1, 11), (2, 7));

        let mut hotbar = Hotbar::new();
        for id in 0..(HOTBAR_NUM_PAGES * HOTBAR_PAGE_SIZE) {
            hotbar
                .set_slot(id, Some(HotbarSlot::Command(id as u16)))
                .unwrap();
        }
        for id in 0..24 {
            assert!(
                matches!(hotbar_slot(&hotbar, server_slot(id / 12, id % 12)),
                Some(HotbarSlot::Command(value)) if usize::from(*value) == id)
            );
        }
        assert!(matches!(hotbar.pages[3][0], Some(HotbarSlot::Command(24))));
        assert!(matches!(hotbar.pages[3][7], Some(HotbarSlot::Command(31))));
    }

    #[test]
    fn rml_document_matches_desktop_slot_ids_and_key_labels() {
        let document = include_str!("../rmlui/documents/quickbars.rml");
        for (bar, bindings) in BAR_KEYS.iter().enumerate() {
            let (root, drag, lock) = RML_BARS[bar];
            for id in [root, drag, lock] {
                assert!(document.contains(&format!("id=\"{id}\"")), "missing {id}");
            }
            for (slot, &(_, key)) in bindings.iter().enumerate() {
                let id = rml_slot_id(bar, slot);
                assert!(document.contains(&format!("id=\"{id}\"")), "missing {id}");
                let label = document
                    .split_once(format!("id=\"{id}-key\"").as_str())
                    .and_then(|(_, tail)| tail.split_once('>'))
                    .and_then(|(_, tail)| tail.split_once("</div>"))
                    .map(|(label, _)| label.trim());
                assert_eq!(label, Some(key), "key label for {id}");
            }
        }
    }

    #[test]
    fn rml_clicks_toggle_only_the_named_lock_while_input_stays_enabled() {
        let mut state = UiStateHotBar::default();
        state.update_rml_locks([true, true], vec!["quickbar-lock".into()]);
        assert_eq!(state.locked, [false, false]); // No enabled native input on the previous frame.

        state.update_rml_locks(
            [true, true],
            vec!["quick-slot-0".into(), "quickbar2-lock".into()],
        );
        assert_eq!(state.locked, [false, true]);
        state.update_rml_locks(
            [true, false],
            vec!["quickbar-lock".into(), "quickbar2-lock".into()],
        );
        assert_eq!(state.locked, [true, true]);
        state.update_rml_locks([true, true], vec!["quickbar2-lock".into()]);
        assert_eq!(state.locked, [true, true]); // No stale click when the second bar reopens.

        state.update_rml_locks([false, false], vec!["quickbar-lock".into()]);
        state.update_rml_locks([true, true], vec!["quickbar-lock".into()]);
        assert_eq!(state.locked, [true, true]);
        state.update_rml_locks([true, true], vec!["quickbar2-lock".into()]);
        assert_eq!(state.locked, [true, false]);
    }

    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    #[test]
    fn desktop_number_row_does_not_depend_on_the_layout_keycode() {
        let mut scans = Input::default();
        let mut keys = Input::default();
        let (digit1, numpad1) = if cfg!(target_os = "macos") {
            (0x12, 0x53)
        } else {
            (0x02, 0x4f)
        };
        scans.press(ScanCode(numpad1));
        keys.press(KeyCode::Numpad1);
        assert!(!shortcut_pressed(&scans, &keys, 0, 0));
        scans.press(ScanCode(digit1));
        assert!(shortcut_pressed(&scans, &keys, 0, 0));
        assert!(!shortcut_pressed(&scans, &keys, 1, 0));
    }

    #[test]
    fn hidden_bars_do_not_activate_their_keyboard_shortcuts() {
        let mut scans = Input::default();
        let mut keys = Input::default();
        for (bar, bindings) in BAR_KEYS.iter().enumerate() {
            keys.press(bindings[0].0);
            scans.press(ScanCode(PC_SCAN_CODES[bar][0]));
            scans.press(ScanCode(MAC_SCAN_CODES[bar][0]));
        }
        let pressed = |visible| pressed_slots(visible, &scans, &keys).collect::<Vec<_>>();
        assert!(pressed([false, false]).is_empty());
        assert_eq!(pressed([true, false]), [server_slot(0, 0)]);
        assert_eq!(pressed([false, true]), [server_slot(1, 0)]);
        assert_eq!(
            pressed([true, true]),
            [server_slot(0, 0), server_slot(1, 0)]
        );
    }

    #[test]
    fn desktop_key_bindings_follow_slot_order() {
        assert_eq!(
            BAR_KEYS[0].map(|(key, _)| key),
            [
                KeyCode::Key1,
                KeyCode::Key2,
                KeyCode::Key3,
                KeyCode::Key4,
                KeyCode::Key5,
                KeyCode::Key6,
                KeyCode::Key7,
                KeyCode::Key8,
                KeyCode::Key9,
                KeyCode::Key0,
                KeyCode::Minus,
                KeyCode::Equals
            ]
        );
        assert_eq!(
            BAR_KEYS[1].map(|(key, _)| key),
            [
                KeyCode::F1,
                KeyCode::F2,
                KeyCode::F3,
                KeyCode::F4,
                KeyCode::F5,
                KeyCode::F6,
                KeyCode::F7,
                KeyCode::F8,
                KeyCode::F9,
                KeyCode::F10,
                KeyCode::F11,
                KeyCode::F12
            ]
        );
    }
}
