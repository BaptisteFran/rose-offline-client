use std::{path::Path, time::Duration};

use bevy::{
    input::{keyboard::ScanCode, Input},
    math::Vec3Swizzles,
    prelude::{
        Camera3d, DetectChanges, Entity, EventReader, EventWriter, Events, KeyCode, Local,
        MouseButton, Query, Res, ResMut, Resource, State, Time, Transform, Vec2, Vec3, With,
        Without,
    },
    window::{CursorGrabMode, PrimaryWindow, Window, WindowFocused},
};
use bevy_egui::{egui, EguiContext, EguiContexts, EguiInput};
use rose_game_common::{
    components::{HealthPoints, MoveMode, Team},
    messages::client::ClientMessage,
};

use crate::{
    components::{ClientEntity, ClientEntityType, Dead, PlayerCharacter, Position},
    events::{MoveDestinationEffectEvent, PlayerCommandEvent},
    player_audit::{self, LocalPlayerAction},
    resources::{AppState, GameConnection, SelectedTarget},
    rmlui::RmlUiPort,
    save_config,
    ui::{is_chat_input, UiStateDragAndDrop, UiStateWindows},
    Config,
};

#[path = "ground_targeting.rs"]
pub(super) mod ground_targeting;
#[path = "touch_stick.rs"]
mod touch_stick;

use ground_targeting::GroundTargeting;
use touch_stick::{stick_rect, TouchStick};

const CTRL: [KeyCode; 2] = [KeyCode::ControlLeft, KeyCode::ControlRight];
const ALT: [KeyCode; 2] = [KeyCode::AltLeft, KeyCode::AltRight];
const SUPER: [KeyCode; 2] = [KeyCode::SuperLeft, KeyCode::SuperRight];

#[derive(Default, Resource)]
pub struct RoseBrowserInput {
    before_ui: UiCapture,
    pub(crate) pointer_blocked: bool,
    pub(crate) keyboard_blocked: bool,
    pub(crate) mouse_command: bool,
    pub(crate) ground: GroundTargeting,
    wasd_active: Option<Entity>,
    touch: TouchStick,
}

impl RoseBrowserInput {
    pub(crate) fn touch_blocks_pointer(&self) -> bool {
        self.touch.blocks_pointer()
    }
}

#[derive(Default)]
struct UiCapture {
    keyboard_focus: Option<egui::Id>,
    popup: bool,
    modal: bool,
    dialogs: bool,
    exit: bool,
    dragging: bool,
}

impl UiCapture {
    fn read(ctx: &egui::Context, windows: &UiStateWindows) -> Self {
        let screen = ctx.screen_rect();
        let inset = egui::vec2(1.0, 1.0);
        let corners = [
            screen.left_top() + inset,
            screen.right_bottom() - inset,
            screen.right_top() + egui::vec2(-1.0, 1.0),
            screen.left_bottom() + egui::vec2(1.0, -1.0),
        ];
        // These dialogs expose a full-screen backdrop, so they also capture
        // gameplay when the pointer or keyboard focus is elsewhere.
        let backdrop_ids = ["modal_ninput", "inventory_transfer_backdrop"].map(egui::Id::new);
        let has_backdrop = corners.iter().any(|&pos| {
            ctx.layer_id_at(pos)
                .is_some_and(|layer| backdrop_ids.contains(&layer.id))
        });
        let message_modal = ctx.data(|data| {
            ["rose_message_box_modal", "rose_npc_conversation_open"]
                .into_iter()
                .any(|id| data.get_temp::<bool>(egui::Id::new(id)).unwrap_or(false))
        });
        let disconnecting = ctx.layer_id_at(screen.center()).is_some_and(|layer| {
            layer.id == egui::Id::new("Disconnecting…")
                || layer.id == egui::Id::new("Disconnecting...")
        });
        let (keyboard_focus, popup, dragging) = ctx.memory(|memory| {
            (
                memory.focus(),
                memory.any_popup_open(),
                memory.is_anything_being_dragged(),
            )
        });
        Self {
            keyboard_focus,
            popup,
            modal: has_backdrop || message_modal || disconnecting,
            dialogs: windows.settings_open
                || windows.create_clan_open
                || windows.party_options_open,
            exit: windows.exit_open,
            dragging,
        }
    }

    fn blocks_pointer(&self) -> bool {
        self.popup || self.modal || self.dialogs || self.exit || self.dragging
    }
}

fn touch_hud_visible(windows: &UiStateWindows) -> bool {
    !windows.menu_open && (windows.minimap_hidden || !windows.minimap_expanded)
}

pub(crate) fn sync_native_keyboard_focus(
    mut windows: Query<(&Window, Option<&mut EguiInput>, Option<&PrimaryWindow>)>,
    mut focus_events: EventReader<WindowFocused>,
    mut keys: ResMut<Input<KeyCode>>,
    mut scans: ResMut<Input<ScanCode>>,
) {
    for (window, input, _) in &mut windows {
        if let Some(mut input) = input {
            input.0.focused = window.focused;
        }
    }
    for event in focus_events.iter() {
        let Ok((_, input, primary)) = windows.get_mut(event.window) else {
            continue;
        };
        if !event.focused && primary.is_some() {
            // A release can be delivered to the next window, leaving Alt or
            // Ctrl pressed in Bevy even after egui clears its own key state.
            keys.reset_all();
            scans.reset_all();
        }
        if let Some(mut input) = input {
            let raw = &mut input.0;
            if !event.focused {
                // Bevy batches keyboard and focus events separately. Don't
                // dispatch keys from the handoff as if we knew their order.
                raw.modifiers = egui::Modifiers::NONE;
                raw.events.retain(|event| {
                    !matches!(
                        event,
                        egui::Event::Key { .. }
                            | egui::Event::Text(_)
                            | egui::Event::Copy
                            | egui::Event::Cut
                            | egui::Event::Paste(_)
                    )
                });
            }
            // bevy_egui doesn't forward this event, which clears held keys
            // even if the window lost and regained focus in the same frame.
            raw.events.push(egui::Event::WindowFocused(event.focused));
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn rosebrowser_prepare_input_system(
    mut window: Query<(&Window, &mut EguiContext, &mut EguiInput), With<PrimaryWindow>>,
    windows: Res<UiStateWindows>,
    config: Res<Config>,
    mouse: Res<Input<MouseButton>>,
    player: Query<Entity, (With<PlayerCharacter>, With<ClientEntity>, Without<Dead>)>,
    connection: Option<Res<GameConnection>>,
    rml: Option<Res<RmlUiPort>>,
    mut controls: ResMut<RoseBrowserInput>,
) {
    let Ok((window, mut ctx, mut raw_input)) = window.get_single_mut() else {
        controls.touch = TouchStick::default();
        return;
    };
    let ctx = ctx.get_mut();
    controls.before_ui = UiCapture::read(ctx, &windows);
    let player = player.get_single().ok();
    let can_control = window.focused
        && !controls.before_ui.blocks_pointer()
        && player.is_some()
        && connection.is_some_and(|connection| !connection.client_message_tx.is_closed());
    if can_control && controls.before_ui.keyboard_focus.is_none() {
        reserve_gameplay_tab(&mut raw_input.0);
    }

    if !window.focused {
        controls.touch = TouchStick::default();
        return;
    }
    controls.touch.set_player(player);
    let placement = if can_control
        && config.interface.touch_ui_enabled
        && touch_hud_visible(&windows)
        && window.cursor.grab_mode == CursorGrabMode::None
    {
        let screen = raw_input.0.screen_rect.unwrap_or_else(|| ctx.screen_rect());
        controls
            .touch
            .held_rect(screen)
            .or_else(|| stick_rect(ctx, screen, rml.as_deref()))
    } else {
        None
    };
    controls.touch.filter_input(
        &mut raw_input.0,
        placement,
        mouse.pressed(MouseButton::Left),
    );
}

fn reserve_gameplay_tab(raw_input: &mut egui::RawInput) {
    // Even Ctrl+Tab can give an idle widget focus during egui's begin_frame
    // and swallow later game shortcuts. The game still ignores Ctrl/Alt/Super+Tab.
    raw_input.events.retain(|event| {
        !matches!(
            event,
            egui::Event::Key {
                key: egui::Key::Tab,
                pressed: true,
                ..
            }
        )
    });
}

pub(crate) fn ctrl_or_mac_cmd(keyboard: &Input<KeyCode>) -> bool {
    keyboard.any_pressed(CTRL) || (cfg!(target_os = "macos") && keyboard.any_pressed(SUPER))
}

pub(crate) fn shortcut_modifier(keyboard: &Input<KeyCode>) -> bool {
    keyboard.any_pressed(CTRL.into_iter().chain(ALT).chain(SUPER))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemNameTap {
    Show,
    Hide,
}

impl ItemNameTap {
    fn keys(self) -> [KeyCode; 2] {
        match self {
            Self::Show => ALT,
            Self::Hide => CTRL,
        }
    }
}

fn item_name_tap(
    pending: &mut Option<ItemNameTap>,
    keyboard: &Input<KeyCode>,
    mouse: &Input<MouseButton>,
) -> Option<bool> {
    if ALT.into_iter().any(|key| keyboard.just_pressed(key)) {
        *pending = Some(ItemNameTap::Show);
    } else if CTRL.into_iter().any(|key| keyboard.just_pressed(key)) {
        *pending = Some(ItemNameTap::Hide);
    }
    let action = (*pending)?;
    let keys = action.keys();
    // Windows can emit a synthetic left Ctrl alongside right Alt (AltGr).
    let alt_graph = cfg!(target_os = "windows")
        && action == ItemNameTap::Show
        && (keyboard.pressed(KeyCode::AltRight) || keyboard.just_released(KeyCode::AltRight));
    let is_chord = keyboard
        .get_pressed()
        .chain(keyboard.get_just_pressed())
        .any(|key| !(keys.contains(key) || (alt_graph && *key == KeyCode::ControlLeft)))
        || mouse.get_pressed().len() != 0
        || mouse.get_just_pressed().len() != 0;
    if is_chord {
        *pending = None;
    } else if !keyboard.any_pressed(keys) && keys.into_iter().any(|key| keyboard.just_released(key))
    {
        *pending = None;
        return Some(action == ItemNameTap::Show);
    }
    None
}

fn take_fresh_shortcut(input: &mut egui::InputState, shortcut: egui::KeyboardShortcut) -> bool {
    // The game menu already consumes its bindings. Look at the remaining egui
    // events, not a second raw input path that could trigger the same binding.
    let fresh = input.events.iter().any(|event| {
        matches!(event, egui::Event::Key { key, pressed: true, repeat: false, modifiers }
            if *key == shortcut.key && modifiers.matches(shortcut.modifiers))
    });
    fresh && input.consume_shortcut(&shortcut)
}

fn game_menu_escape(windows: &mut UiStateWindows, target: &mut SelectedTarget) {
    if windows.menu_open {
        windows.menu_open = false;
    } else if target.selected.take().is_none() {
        windows.exit_open = true;
    }
}

fn camera_forward(camera: &Transform) -> Vec2 {
    let forward = camera.forward();
    Vec2::new(forward.x, -forward.z).normalize_or_zero()
}

fn target_distance(offset: Vec2, forward: Vec2) -> Option<f32> {
    let distance = offset.length_squared();
    // The web client uses a horizontal 120-degree cone and no distance cap.
    (distance.is_finite() && (distance <= 1e-6 || offset.dot(forward) >= 0.5 * distance.sqrt()))
        .then_some(distance)
}

fn next_monster(
    candidates: &mut [(Entity, usize, f32)],
    selected: Option<Entity>,
) -> Option<Entity> {
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_unstable_by(|a, b| a.2.total_cmp(&b.2).then(a.1.cmp(&b.1)));
    let next = candidates
        .iter()
        .position(|&(entity, _, _)| Some(entity) == selected)
        .map_or(0, |index| (index + 1) % candidates.len());
    Some(candidates[next].0)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn rosebrowser_controls_system(
    mut controls: ResMut<RoseBrowserInput>,
    mut config: ResMut<Config>,
    mut windows: ResMut<UiStateWindows>,
    mut ui_drag: ResMut<UiStateDragAndDrop>,
    mut selected_target: ResMut<SelectedTarget>,
    mut egui: EguiContexts,
    keyboard: Res<Input<KeyCode>>,
    mouse: Res<Input<MouseButton>>,
    window: Query<(Entity, &Window), With<PrimaryWindow>>,
    player: Query<
        (Entity, &Position, &Team, &MoveMode),
        (With<PlayerCharacter>, With<ClientEntity>, Without<Dead>),
    >,
    targets: Query<(
        Entity,
        &ClientEntity,
        &Position,
        &Team,
        Option<&Dead>,
        Option<&HealthPoints>,
    )>,
    camera: Query<&Transform, With<Camera3d>>,
    connection: Option<Res<GameConnection>>,
    app_state: Option<Res<State<AppState>>>,
    mut item_tap: Local<Option<ItemNameTap>>,
    mut audit: Option<ResMut<Events<LocalPlayerAction>>>,
) {
    controls.pointer_blocked = true;
    controls.keyboard_blocked = true;
    controls.mouse_command = false;
    let before = std::mem::take(&mut controls.before_ui);
    let ctx_and_window = window
        .get_single()
        .ok()
        .and_then(|(entity, window)| egui.try_ctx_for_window_mut(entity).map(|ctx| (ctx, window)));
    let Some((ctx, window)) = ctx_and_window.filter(|(_, window)| window.focused) else {
        controls.touch.hide();
        controls.ground.begin_frame(None, true);
        *item_tap = None;
        return;
    };
    let now = UiCapture::read(ctx, &windows);
    let ui_blocks_pointer =
        before.blocks_pointer() || now.blocks_pointer() || ui_drag.dragged_item.is_some();
    let player = player.get_single().ok();
    let connection = connection.filter(|connection| !connection.client_message_tx.is_closed());
    let escape = keyboard.just_pressed(KeyCode::Escape) && !shortcut_modifier(&keyboard);
    let changed_state = app_state.is_some_and(|state| state.is_changed());
    if changed_state {
        // PreUpdate skips game input in other states and may not see the release there.
        controls.touch.reset_gesture();
    }
    let right_click = mouse.just_pressed(MouseButton::Right)
        && !controls.touch_blocks_pointer()
        && !ctx
            .pointer_hover_pos()
            .is_some_and(|pos| controls.touch.contains(pos));
    if !config.interface.touch_ui_enabled
        || !touch_hud_visible(&windows)
        || ui_blocks_pointer
        || player.is_none()
        || connection.is_none()
        || escape
    {
        controls.touch.hide();
    } else {
        controls.touch.draw(ctx);
    }
    controls.ground.begin_frame(
        connection.as_ref().and(player.map(|(entity, ..)| entity)),
        escape || right_click,
    );
    if right_click || changed_state {
        if controls.ground.cancel() && right_click {
            player_audit::record(&mut audit, "target.ground_cancel");
        }
    }
    if selected_target
        .selected
        .is_some_and(|entity| targets.get(entity).is_err())
    {
        selected_target.selected = None;
    }

    let keyboard_focus = [before.keyboard_focus, now.keyboard_focus];
    if escape {
        *item_tap = None;
        if before.modal || now.modal {
            // The dialog owns Escape; it must not affect the world underneath.
        } else if before.popup || now.popup {
            ctx.memory_mut(|memory| memory.close_popup());
        } else if keyboard_focus
            .into_iter()
            .flatten()
            .any(|id| !is_chat_input(id))
        {
            ctx.memory_mut(|memory| memory.stop_text_input());
        } else if before.dragging || now.dragging || ui_drag.dragged_item.is_some() {
            ctx.memory_mut(|memory| memory.stop_dragging());
            ui_drag.dragged_item = None;
        } else if before.dialogs || now.dialogs {
            if windows.settings_open {
                windows.settings_open = false;
            } else if windows.create_clan_open {
                windows.create_clan_open = false;
            } else {
                windows.party_options_open = false;
            }
        } else if before.exit || now.exit {
            windows.exit_open = false;
        } else if !windows.menu_open && windows.minimap_expanded && !windows.minimap_hidden {
            windows.minimap_expanded = false;
        } else {
            let chat = keyboard_focus.into_iter().flatten().next();
            if controls.ground.cancel() {
                player_audit::record(&mut audit, "target.ground_cancel");
                // The web cancels aim before touching chat. egui already blurred it.
                if let Some(chat) = chat.filter(|_| !windows.chat_hidden) {
                    ctx.memory_mut(|memory| memory.request_focus(chat));
                }
            } else {
                if let Some(chat) = chat {
                    ctx.memory_mut(|memory| memory.surrender_focus(chat));
                }
                if player.is_some_and(|(entity, ..)| {
                    chat.is_some()
                        || (controls.wasd_active != Some(entity)
                            && window.cursor.grab_mode == CursorGrabMode::None)
                }) {
                    game_menu_escape(&mut windows, &mut selected_target);
                }
            }
        }
        return;
    }

    let (Some((player_entity, position, team, move_mode)), Some(connection)) = (player, connection)
    else {
        *item_tap = None;
        return;
    };
    // Typing owns the keys for the whole frame, not clicks outside the UI.
    controls.pointer_blocked = ui_blocks_pointer;
    controls.keyboard_blocked = ui_blocks_pointer || keyboard_focus.iter().any(Option::is_some);
    if controls.keyboard_blocked {
        *item_tap = None;
        return;
    }

    if let Some(visible) = item_name_tap(&mut item_tap, &keyboard, &mouse) {
        if config.interface.item_names_always_visible != visible {
            player_audit::record(&mut audit, "settings.change.gameplay");
            config.interface.item_names_always_visible = visible;
            save_config(&config, Path::new(&config.filesystem.config_path));
        }
    }

    if keyboard.just_pressed(KeyCode::Tab)
        && !shortcut_modifier(&keyboard)
        && *move_mode != MoveMode::Drive
    {
        // The server already rejects attempts to change mode while overweight.
        connection
            .client_message_tx
            .send(ClientMessage::RunToggle)
            .ok();
    }

    let select_self = egui::KeyboardShortcut::new(egui::Modifiers::CTRL, egui::Key::Space);
    let select_next = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::T);
    let (select_self, select_next) = ctx.input_mut(|input| {
        let windows = &mut *windows;
        for (binding, window_flag) in [
            (config.hotkeys.inventory_alt, &mut windows.inventory_open),
            (config.hotkeys.friends, &mut windows.friends_open),
            (config.hotkeys.minimap, &mut windows.minimap_hidden),
            (config.hotkeys.pet, &mut windows.pet_open),
        ] {
            if take_fresh_shortcut(input, binding) {
                *window_flag = !*window_flag;
            }
        }
        (
            take_fresh_shortcut(input, select_self),
            take_fresh_shortcut(input, select_next),
        )
    });
    if select_self {
        selected_target.selected = Some(player_entity);
    } else if select_next {
        player_audit::record(&mut audit, "target.next_monster");
        let Ok(camera) = camera.get_single() else {
            return;
        };
        let forward = camera_forward(camera);
        if forward == Vec2::ZERO {
            return;
        }
        let mut candidates: Vec<_> = targets
            .iter()
            .filter_map(|(entity, client, target_pos, target_team, dead, hp)| {
                (client.entity_type == ClientEntityType::Monster
                    && dead.is_none()
                    && hp.is_none_or(|hp| hp.hp > 0)
                    && target_team.id != team.id
                    && target_team.id != Team::DEFAULT_NPC_TEAM_ID)
                    .then(|| target_distance(target_pos.xy() - position.xy(), forward))
                    .flatten()
                    .map(|distance| (entity, client.id.0, distance))
            })
            .collect();
        if let Some(next) = next_monster(&mut candidates, selected_target.selected) {
            selected_target.selected = Some(next);
        } else if selected_target
            .selected
            .and_then(|selected| targets.get(selected).ok())
            .is_some_and(|(_, client, ..)| client.entity_type == ClientEntityType::Monster)
        {
            selected_target.selected = None;
        }
    }
}

#[derive(Default)]
pub(crate) struct DirectionKeys([bool; 4]);

impl DirectionKeys {
    // A key held while typing or switching windows cannot start moving the
    // camera/character until it is pressed again in the world.
    pub(crate) fn axes(
        &mut self,
        keyboard: &Input<KeyCode>,
        keys: [KeyCode; 4],
        enabled: bool,
    ) -> Vec2 {
        for (held, key) in self.0.iter_mut().zip(keys) {
            *held = enabled && keyboard.pressed(key) && (*held || keyboard.just_pressed(key));
        }
        let [positive_x, negative_x, positive_y, negative_y] =
            self.0.map(|held| if held { 1.0 } else { 0.0 });
        Vec2::new(positive_x - negative_x, positive_y - negative_y)
    }
}

#[derive(Default)]
pub(crate) struct WasdMovement {
    player: Option<Entity>,
    keys: DirectionKeys,
    last_move: Option<(Vec3, Duration)>,
    input: Option<MovementInput>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MovementInput {
    Keyboard,
    Touch,
}

impl WasdMovement {
    fn audit_input(
        &mut self,
        next: Option<MovementInput>,
        audit: &mut Option<ResMut<Events<LocalPlayerAction>>>,
    ) {
        if self.input == next {
            return;
        }
        if let Some(input) = self.input {
            player_audit::record(
                audit,
                match input {
                    MovementInput::Keyboard => "movement.keyboard_stop",
                    MovementInput::Touch => "movement.touch_stop",
                },
            );
        }
        if let Some(input) = next {
            player_audit::record(
                audit,
                match input {
                    MovementInput::Keyboard => "movement.keyboard_start",
                    MovementInput::Touch => "movement.touch_start",
                },
            );
        }
        self.input = next;
    }

    fn destination(&mut self, now: Duration, position: Vec3, direction: Vec2) -> Option<Vec3> {
        if direction == Vec2::ZERO {
            // There is no separate stop packet in the native movement path.
            return self.last_move.take().map(|_| position);
        }
        const REPATH_INTERVAL: Duration = Duration::from_millis(150);
        const LOOK_AHEAD: f32 = 600.0; // 6 world units, in native Position coordinates.
        let destination = position + (direction * LOOK_AHEAD).extend(0.0);
        if let Some((last_destination, last_sent)) = self.last_move {
            if now.saturating_sub(last_sent) < REPATH_INTERVAL
                || destination.xy().distance_squared(last_destination.xy()) < 15.0_f32.powi(2)
            {
                return None;
            }
        }
        self.last_move = Some((destination, now));
        Some(destination)
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn rosebrowser_wasd_system(
    mut state: Local<WasdMovement>,
    mut controls: ResMut<RoseBrowserInput>,
    config: Res<Config>,
    keyboard: Res<Input<KeyCode>>,
    time: Res<Time>,
    player: Query<(Entity, &Position), (With<PlayerCharacter>, With<ClientEntity>, Without<Dead>)>,
    camera: Query<&Transform, With<Camera3d>>,
    connection: Option<Res<GameConnection>>,
    mut commands: EventWriter<PlayerCommandEvent>,
    mut move_effect: EventWriter<MoveDestinationEffectEvent>,
    mut audit: Option<ResMut<Events<LocalPlayerAction>>>,
) {
    controls.wasd_active = None;
    let Ok((player, position)) = player.get_single() else {
        *state = WasdMovement::default();
        return;
    };
    if controls.mouse_command
        || connection.is_none_or(|connection| connection.client_message_tx.is_closed())
    {
        state.audit_input(None, &mut audit);
        // Do not send a stop that would overwrite a newer click-to-move/attack.
        *state = WasdMovement::default();
        return;
    }
    if state.player != Some(player) {
        *state = WasdMovement {
            player: Some(player),
            ..Default::default()
        };
    }
    let (forward_key, left_key) = if config.interface.azerty_movement {
        (KeyCode::Z, KeyCode::Q)
    } else {
        (KeyCode::W, KeyCode::A)
    };
    let axes = state.keys.axes(
        &keyboard,
        [KeyCode::D, left_key, forward_key, KeyCode::S],
        config.interface.wasd_movement
            && !controls.keyboard_blocked
            && !shortcut_modifier(&keyboard),
    );
    let stick = if config.interface.touch_ui_enabled && !controls.pointer_blocked {
        controls.touch.axes()
    } else {
        Vec2::ZERO
    };
    let forward = camera.get_single().map(camera_forward).unwrap_or_default();
    let right = Vec2::new(forward.y, -forward.x);
    // The stick uses the same repath/stop path as WASD, with analog look-ahead.
    let direction = if stick != Vec2::ZERO {
        stick.x * right + stick.y * forward
    } else {
        (axes.x * right + axes.y * forward).normalize_or_zero()
    };
    let active_input = (direction != Vec2::ZERO).then_some(if stick == Vec2::ZERO {
        MovementInput::Keyboard
    } else {
        MovementInput::Touch
    });
    state.audit_input(active_input, &mut audit);
    let starting = state.last_move.is_none();
    if let Some(destination) = state.destination(time.elapsed(), position.position, direction) {
        commands.send(PlayerCommandEvent::Move(Position::new(destination), None));
        if starting {
            move_effect.send(MoveDestinationEffectEvent::Hide);
        }
    }
    controls.wasd_active = state.last_move.is_some().then_some(player);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rosebrowser_chat_capture_preserves_click_to_move_in_the_schedule() {
        use bevy::{
            asset::AssetPlugin,
            input::mouse::{MouseMotion, MouseWheel},
            prelude::{
                AddAsset, App, Camera3dBundle, Events, Image, IntoSystemConfigs, MinimalPlugins,
                PreUpdate, Update,
            },
            render::camera::{camera_system, ManualTextureViews, Projection},
            window::{WindowCreated, WindowResized, WindowResolution},
        };
        use bevy_egui::EguiUserTextures;
        use bevy_rapier3d::{prelude::RapierContext, rapier::geometry::ColliderBuilder};
        use rose_data::SkillId;
        use rose_data_irose::IroseSkillPageType;
        use rose_game_common::components::SkillSlot;

        use crate::{
            components::{ClientEntityId, ZoneObject},
            events::ChatboxEvent,
            resources::UiRequestedCursor,
            rosebrowser_features::RoseBrowserEvent,
            systems::{game_mouse_input_system, orbit_camera_system},
            ui::ui_chatbox_system,
        };

        fn begin_frame(mut window: Query<(&mut EguiContext, &mut EguiInput), With<PrimaryWindow>>) {
            let (mut ctx, mut input) = window.single_mut();
            let mut raw = std::mem::take(&mut input.0);
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 600.0),
            ));
            ctx.get_mut().begin_frame(raw);
        }

        let mut app = App::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut config = Config::default();
        config.interface.wasd_movement = true;
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .add_asset::<Image>()
            .add_event::<WindowCreated>()
            .add_event::<WindowResized>()
            .init_resource::<ManualTextureViews>()
            .insert_resource(GameConnection {
                client_message_tx: tx,
                server_message_rx: crossbeam_channel::unbounded().1,
            })
            .insert_resource(config)
            .init_resource::<RoseBrowserInput>()
            .init_resource::<UiStateWindows>()
            .init_resource::<UiStateDragAndDrop>()
            .init_resource::<UiRequestedCursor>()
            .init_resource::<SelectedTarget>()
            .init_resource::<Input<KeyCode>>()
            .init_resource::<Input<MouseButton>>()
            .init_resource::<EguiUserTextures>()
            .init_resource::<RapierContext>()
            .add_event::<MouseMotion>()
            .add_event::<MouseWheel>()
            .add_event::<ChatboxEvent>()
            .add_event::<RoseBrowserEvent>()
            .add_event::<PlayerCommandEvent>()
            .add_event::<MoveDestinationEffectEvent>()
            .add_systems(
                PreUpdate,
                (
                    rosebrowser_prepare_input_system,
                    begin_frame,
                    camera_system::<Projection>,
                )
                    .chain(),
            )
            .add_systems(
                Update,
                (
                    ui_chatbox_system,
                    rosebrowser_controls_system,
                    orbit_camera_system,
                    game_mouse_input_system,
                    rosebrowser_wasd_system,
                )
                    .chain(),
            );

        let mut context = EguiContext::default();
        let ctx = context.get_mut().clone();
        let mut window = Window {
            focused: true,
            resolution: WindowResolution::new(1000.0, 600.0),
            ..Default::default()
        };
        window.set_cursor_position(Some(Vec2::new(500.0, 300.0)));
        let window = app
            .world
            .spawn((window, PrimaryWindow, context, EguiInput::default()))
            .id();
        let transform =
            Transform::from_xyz(0.0, 4.0, 0.0).looking_at(Vec3::new(4.0, 0.0, -7.0), Vec3::Y);
        app.world.spawn(Camera3dBundle {
            transform,
            global_transform: transform.into(),
            ..Default::default()
        });
        let floor = app
            .world
            .spawn(ZoneObject::Terrain(Default::default()))
            .id();
        let mut rapier = app.world.resource_mut::<RapierContext>();
        rapier.colliders.insert(
            ColliderBuilder::cuboid(50.0, 1.0, 50.0)
                .translation([0.0, -1.0, 0.0].into())
                .user_data(floor.to_bits().into())
                .build(),
        );
        rapier.update_query_pipeline();
        let player = app
            .world
            .spawn((
                PlayerCharacter,
                ClientEntity::new(ClientEntityId(1), ClientEntityType::Character),
                Position::new(Vec3::ZERO),
                Team::default_character(),
                MoveMode::Walk,
            ))
            .id();
        app.world.resource_mut::<SelectedTarget>().selected = Some(player);

        let press_with = |app: &mut App, key_code, key, modifiers: egui::Modifiers| {
            let mut keyboard = app.world.resource_mut::<Input<KeyCode>>();
            keyboard.reset_all();
            if modifiers.ctrl {
                keyboard.press(KeyCode::ControlLeft);
            }
            keyboard.press(key_code);
            app.world
                .get_mut::<EguiInput>(window)
                .unwrap()
                .0
                .events
                .push(egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                });
            app.update();
            let _ = ctx.end_frame();
            (
                app.world.resource::<SelectedTarget>().selected,
                app.world.resource::<UiStateWindows>().exit_open,
            )
        };

        let press =
            |app: &mut App, key_code, key| press_with(app, key_code, key, egui::Modifiers::NONE);
        let enter = |app: &mut App| press(app, KeyCode::Return, egui::Key::Enter);
        let tab = |app: &mut App| press(app, KeyCode::Tab, egui::Key::Tab);
        let escape = |app: &mut App| press(app, KeyCode::Escape, egui::Key::Escape);
        let take_commands = |app: &mut App| {
            app.world
                .resource_mut::<Events<PlayerCommandEvent>>()
                .drain()
                .collect::<Vec<_>>()
        };
        let click_ground = |app: &mut App| {
            app.world.resource_mut::<Input<KeyCode>>().reset_all();
            app.world
                .resource_mut::<Input<MouseButton>>()
                .press(MouseButton::Left);
            let pos = egui::pos2(500.0, 300.0);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            app.world
                .get_mut::<EguiInput>(window)
                .unwrap()
                .0
                .events
                .extend([egui::Event::PointerMoved(pos), button(true), button(false)]);
            app.update();
            let _ = ctx.end_frame();
            app.world.resource_mut::<Input<MouseButton>>().reset_all();
            take_commands(app)
        };
        let arm = |app: &mut App| {
            app.world.resource_mut::<RoseBrowserInput>().ground.arm(
                SkillSlot(IroseSkillPageType::Active as usize, 0),
                SkillId::new(1091).unwrap(),
                1200,
                Vec3::ZERO,
            );
        };
        let is_armed = |app: &App| app.world.resource::<RoseBrowserInput>().ground.is_active();

        enter(&mut app);
        assert!(ctx.wants_keyboard_input());
        press(&mut app, KeyCode::W, egui::Key::W);
        assert!(
            take_commands(&mut app).is_empty(),
            "typing must not move the player"
        );

        assert_eq!(tab(&mut app), (Some(player), false));
        assert!(rx.try_recv().is_err());
        assert!(ctx.wants_keyboard_input());
        assert!(
            matches!(
                click_ground(&mut app).as_slice(),
                [PlayerCommandEvent::Move(p, None)]
                    if p.position.distance(Vec3::new(400.0, 700.0, 0.0)) < 0.01
            ),
            "the focused editor must not swallow a click in the world"
        );
        assert!(ctx.wants_keyboard_input(), "world clicks keep chat focused");
        app.world.resource_mut::<SelectedTarget>().selected = Some(player);

        arm(&mut app);
        assert_eq!(escape(&mut app), (Some(player), false));
        assert!(!is_armed(&app), "Escape cancels aim first");
        assert!(
            ctx.wants_keyboard_input(),
            "canceling aim leaves chat focused"
        );
        assert_eq!(escape(&mut app), (None, false));
        assert!(
            !ctx.wants_keyboard_input(),
            "Escape leaves chat and drops the target"
        );
        assert_eq!(escape(&mut app), (None, true));
        assert_eq!(tab(&mut app), (None, true));
        assert!(
            click_ground(&mut app).is_empty(),
            "a modal still blocks world clicks"
        );
        assert!(rx.try_recv().is_err());
        assert_eq!(escape(&mut app), (None, false));
        press_with(
            &mut app,
            KeyCode::Tab,
            egui::Key::Tab,
            egui::Modifiers::CTRL,
        );
        assert!(
            !ctx.wants_keyboard_input(),
            "Ctrl+Tab must not give an idle UI focus"
        );
        assert!(rx.try_recv().is_err(), "Ctrl+Tab must not toggle running");
        press(&mut app, KeyCode::V, egui::Key::V);
        assert!(app.world.resource::<UiStateWindows>().inventory_open);
        tab(&mut app);
        assert!(matches!(rx.try_recv(), Ok(ClientMessage::RunToggle)));

        arm(&mut app);
        app.world.resource_mut::<Input<KeyCode>>().reset_all();
        app.world
            .resource_mut::<Input<MouseButton>>()
            .press(MouseButton::Right);
        app.update();
        let _ = ctx.end_frame();
        assert!(!is_armed(&app));

        arm(&mut app);
        app.world.resource_mut::<Input<MouseButton>>().reset_all();
        app.world.get_mut::<Window>(window).unwrap().focused = false;
        app.update();
        let _ = ctx.end_frame();
        assert!(!is_armed(&app));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn rosebrowser_target_cycles_in_the_forward_cone_by_distance_and_server_id() {
        let forward = Vec2::Y;
        assert_eq!(target_distance(Vec2::ZERO, forward), Some(0.0));
        assert_eq!(target_distance(Vec2::new(0.0, -1.0), forward), None);
        assert_eq!(target_distance(Vec2::new(2.0, 1.0), forward), None);
        assert_eq!(target_distance(Vec2::new(1.0, 1.0), forward), Some(2.0));
        assert_eq!(target_distance(Vec2::splat(f32::NAN), forward), None);

        let (a, b, c) = (
            Entity::from_raw(1),
            Entity::from_raw(2),
            Entity::from_raw(3),
        );
        let mut candidates = [(c, 1, 4.0), (b, 8, 2.0), (a, 3, 2.0)];
        assert_eq!(next_monster(&mut candidates, None), Some(a));
        assert_eq!(next_monster(&mut candidates, Some(a)), Some(b));
        assert_eq!(next_monster(&mut candidates, Some(b)), Some(c));
        assert_eq!(next_monster(&mut candidates, Some(c)), Some(a));
        assert_eq!(next_monster(&mut [], Some(c)), None);
    }

    #[test]
    fn rosebrowser_escape_closes_menu_before_deselecting_and_only_reopens_once_clear() {
        let mut windows = UiStateWindows {
            menu_open: true,
            ..Default::default()
        };
        let target = Entity::from_raw(1);
        let mut selected = SelectedTarget {
            selected: Some(target),
            ..Default::default()
        };
        game_menu_escape(&mut windows, &mut selected);
        assert!(!windows.menu_open);
        assert_eq!(selected.selected, Some(target));
        game_menu_escape(&mut windows, &mut selected);
        assert!(!windows.menu_open);
        assert_eq!(selected.selected, None);
        game_menu_escape(&mut windows, &mut selected);
        assert!(windows.exit_open);
    }

    #[test]
    fn rosebrowser_modifier_taps_do_not_steal_ctrl_click_or_ctrl_space() {
        let mut keyboard = Input::default();
        let mut mouse = Input::default();
        let mut pending = None;

        keyboard.press(KeyCode::AltLeft);
        assert_eq!(item_name_tap(&mut pending, &keyboard, &mouse), None);
        keyboard.clear();
        keyboard.release(KeyCode::AltLeft);
        assert_eq!(item_name_tap(&mut pending, &keyboard, &mouse), Some(true));

        for chord in [None, Some(KeyCode::Space)] {
            keyboard.clear();
            keyboard.press(KeyCode::ControlLeft);
            assert_eq!(item_name_tap(&mut pending, &keyboard, &mouse), None);
            keyboard.clear();
            if let Some(key) = chord {
                keyboard.press(key);
            } else {
                mouse.press(MouseButton::Left);
            }
            assert_eq!(item_name_tap(&mut pending, &keyboard, &mouse), None);
            keyboard.reset_all();
            mouse.reset_all();
            assert_eq!(item_name_tap(&mut pending, &keyboard, &mouse), None);
        }

        keyboard.press(KeyCode::ControlLeft);
        assert_eq!(item_name_tap(&mut pending, &keyboard, &mouse), None);
        keyboard.clear();
        keyboard.release(KeyCode::ControlLeft);
        assert_eq!(item_name_tap(&mut pending, &keyboard, &mouse), Some(false));
    }

    #[test]
    fn rosebrowser_gameplay_tab_does_not_focus_egui_and_extra_shortcut_is_consumed_once() {
        let mut input = egui::RawInput {
            events: vec![
                egui::Event::Key {
                    key: egui::Key::Tab,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::V,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        reserve_gameplay_tab(&mut input);
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let _ = ctx.run(input.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = ui.button("Focusable");
            });
            assert!(!ctx.wants_keyboard_input());
            ctx.input_mut(|input| {
                let binding = egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::V);
                assert!(take_fresh_shortcut(input, binding));
                assert!(!take_fresh_shortcut(input, binding));
            });
        });
        let _ = ctx.run(input, |ctx| {
            ctx.input_mut(|input| {
                assert!(!take_fresh_shortcut(
                    input,
                    egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::V)
                ));
            });
        });
    }

    fn keyboard_test_app() -> (bevy::prelude::App, Entity) {
        use bevy::{
            asset::AssetPlugin,
            input::InputPlugin,
            prelude::{AddAsset, App, Image, IntoSystemConfigs, MinimalPlugins, PreUpdate, Shader},
            window::{WindowCreated, WindowPlugin},
        };

        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            WindowPlugin::default(),
            InputPlugin,
        ))
        .add_asset::<Image>()
        .add_asset::<Shader>()
        .add_plugins(bevy_egui::EguiPlugin)
        .add_systems(
            PreUpdate,
            sync_native_keyboard_focus
                .after(bevy_egui::EguiSet::ProcessInput)
                .before(bevy_egui::EguiSet::BeginFrame),
        );
        let window = app
            .world
            .query_filtered::<Entity, With<PrimaryWindow>>()
            .single(&app.world);
        app.world.send_event(WindowCreated { window });
        (app, window)
    }

    fn set_window_focus(app: &mut bevy::prelude::App, window: Entity, focused: bool) {
        app.world.get_mut::<Window>(window).unwrap().focused = focused;
        app.world.send_event(WindowFocused { window, focused });
    }

    fn send_window_key(
        app: &mut bevy::prelude::App,
        window: Entity,
        (key_code, scan_code): (KeyCode, u32),
        state: bevy::input::ButtonState,
    ) {
        app.world.send_event(bevy::input::keyboard::KeyboardInput {
            window,
            scan_code,
            key_code: Some(key_code),
            state,
        });
    }

    #[test]
    fn shortcut_is_fresh_after_the_window_loses_keyboard_focus() {
        use bevy::{input::ButtonState, prelude::App};

        let (mut app, window) = keyboard_test_app();
        let set_focus = |app: &mut App, focused| set_window_focus(app, window, focused);
        let send_key =
            |app: &mut App, state| send_window_key(app, window, (KeyCode::V, 0x2f), state);
        let take_inventory = |app: &mut App| {
            app.world
                .get_mut::<EguiContext>(window)
                .unwrap()
                .get_mut()
                .input_mut(|input| {
                    take_fresh_shortcut(
                        input,
                        egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::V),
                    )
                })
        };

        set_focus(&mut app, true);
        app.update();
        send_key(&mut app, ButtonState::Pressed);
        app.update();
        assert!(take_inventory(&mut app));

        for refocus_in_same_frame in [false, true] {
            // X11 releases held keys on focus loss. The adapter only
            // forwards that release if the frame ends with a focused window.
            set_focus(&mut app, false);
            if !refocus_in_same_frame {
                send_key(&mut app, ButtonState::Released);
                app.update();
                assert!(!app.world.resource::<Input<KeyCode>>().pressed(KeyCode::V));
                let mut ctx = app.world.get_mut::<EguiContext>(window).unwrap();
                assert!(!ctx.get_mut().input(|input| input.raw.focused));
            }
            set_focus(&mut app, true);
            app.update();
            send_key(&mut app, ButtonState::Pressed);
            app.update();
            assert!(
                take_inventory(&mut app),
                "the first tap after refocusing must not be a repeat"
            );
        }
        send_key(&mut app, ButtonState::Pressed);
        app.update();
        assert!(
            !take_inventory(&mut app),
            "holding the key must not toggle again"
        );
    }

    #[test]
    fn missed_alt_release_does_not_disable_world_shortcuts() {
        use bevy::{
            input::ButtonState,
            prelude::{IntoSystemConfigs, PreUpdate, Update},
        };

        use crate::components::ClientEntityId;

        let (mut app, window) = keyboard_test_app();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.insert_resource(GameConnection {
            client_message_tx: tx,
            server_message_rx: crossbeam_channel::never(),
        })
        .init_resource::<Config>()
        .init_resource::<RoseBrowserInput>()
        .init_resource::<SelectedTarget>()
        .init_resource::<UiStateWindows>()
        .init_resource::<UiStateDragAndDrop>()
        .add_systems(
            PreUpdate,
            rosebrowser_prepare_input_system
                .after(sync_native_keyboard_focus)
                .before(bevy_egui::EguiSet::BeginFrame),
        )
        .add_systems(Update, rosebrowser_controls_system);
        app.world.spawn((
            PlayerCharacter,
            ClientEntity::new(ClientEntityId(1), ClientEntityType::Character),
            Position::new(Vec3::ZERO),
            Team::default_character(),
            MoveMode::Walk,
        ));
        app.update();
        send_window_key(
            &mut app,
            window,
            (KeyCode::AltLeft, 0x38),
            ButtonState::Pressed,
        );
        app.update();
        assert!(shortcut_modifier(app.world.resource::<Input<KeyCode>>()));

        // The release went to another application and the windowing backend
        // did not synthesize a replacement for the game window.
        set_window_focus(&mut app, window, false);
        app.update();
        set_window_focus(&mut app, window, true);
        app.update();
        for key in [
            (KeyCode::V, 0x2f),
            (KeyCode::Tab, 0x0f),
            (KeyCode::Key1, 0x02),
        ] {
            send_window_key(&mut app, window, key, ButtonState::Pressed);
        }
        app.update();
        let inventory_open = app.world.resource::<UiStateWindows>().inventory_open;
        let run_toggle = matches!(rx.try_recv(), Ok(ClientMessage::RunToggle));
        let scans = app.world.resource::<Input<ScanCode>>();
        let slot_pressed = scans.just_pressed(ScanCode(0x02));
        let alt_pressed = scans.pressed(ScanCode(0x38));
        let mut ctx = app.world.get_mut::<EguiContext>(window).unwrap();
        let plain_number =
            ctx.get_mut().input(|input| input.raw.modifiers.is_none()) && slot_pressed;
        assert_eq!(
            (inventory_open, run_toggle, plain_number),
            (true, true, true)
        );
        assert!(!alt_pressed);
    }

    #[test]
    fn focus_round_trip_does_not_dispatch_buffered_presses() {
        let (mut app, window) = keyboard_test_app();
        app.update();
        send_window_key(
            &mut app,
            window,
            (KeyCode::V, 0x2f),
            bevy::input::ButtonState::Pressed,
        );
        set_window_focus(&mut app, window, false);
        set_window_focus(&mut app, window, true);
        app.update();

        let mut ctx = app.world.get_mut::<EguiContext>(window).unwrap();
        assert!(ctx.get_mut().input(|input| input.raw.focused));
        assert!(!ctx.get_mut().input(|input| input.key_pressed(egui::Key::V)));
        assert!(!app
            .world
            .resource::<Input<KeyCode>>()
            .just_pressed(KeyCode::V));
        assert!(!app
            .world
            .resource::<Input<ScanCode>>()
            .just_pressed(ScanCode(0x2f)));
    }

    #[test]
    fn rosebrowser_ui_capture_blocks_typing_and_pointerless_modals() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let windows = UiStateWindows::default();
        let _ = ctx.run(input, |ctx| {
            assert!(!UiCapture::read(ctx, &windows).blocks_pointer());
            ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("chat")));
            let capture = UiCapture::read(ctx, &windows);
            assert!(capture.keyboard_focus.is_some());
            assert!(!capture.blocks_pointer());
            ctx.memory_mut(|memory| memory.stop_text_input());
            egui::Area::new("modal_ninput")
                .fixed_pos(egui::Pos2::ZERO)
                .show(ctx, |ui| {
                    ui.allocate_response(egui::vec2(800.0, 600.0), egui::Sense::click_and_drag());
                });
            let capture = UiCapture::read(ctx, &windows);
            assert!(capture.modal);
            assert!(capture.blocks_pointer());
        });
    }

    #[test]
    fn rosebrowser_direction_requires_a_fresh_press_after_focus_is_lost() {
        let mut state = DirectionKeys::default();
        let mut input = Input::default();
        let keys = [KeyCode::D, KeyCode::Q, KeyCode::Z, KeyCode::S];
        input.press(KeyCode::Z);
        assert_eq!(state.axes(&input, keys, true), Vec2::Y);
        input.clear();
        assert_eq!(state.axes(&input, keys, true), Vec2::Y);
        assert_eq!(state.axes(&input, keys, false), Vec2::ZERO);
        assert_eq!(state.axes(&input, keys, true), Vec2::ZERO);
        input.release(KeyCode::Z);
        input.press(KeyCode::Z);
        input.press(KeyCode::D);
        assert_eq!(state.axes(&input, keys, true), Vec2::ONE);
    }

    #[test]
    fn touch_stick_uses_the_movement_path_without_enabling_wasd() {
        use bevy::prelude::{App, Events, Update};

        use crate::components::ClientEntityId;

        let mut app = App::new();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        app.init_resource::<Config>()
            .init_resource::<RoseBrowserInput>()
            .init_resource::<Input<KeyCode>>()
            .init_resource::<Time>()
            .insert_resource(GameConnection {
                client_message_tx: tx,
                server_message_rx: crossbeam_channel::never(),
            })
            .add_event::<PlayerCommandEvent>()
            .add_event::<MoveDestinationEffectEvent>()
            .add_systems(Update, rosebrowser_wasd_system);
        app.world
            .resource_mut::<Config>()
            .interface
            .touch_ui_enabled = true;
        let origin = Vec3::new(700.0, 800.0, 10.0);
        app.world.spawn((
            PlayerCharacter,
            ClientEntity::new(ClientEntityId(1), ClientEntityType::Character),
            Position::new(origin),
        ));
        app.world.spawn((Camera3d::default(), Transform::IDENTITY));

        let center = egui::pos2(45.0, 220.0);
        let placement = Some(egui::Rect::from_center_size(
            center,
            egui::Vec2::splat(60.0),
        ));
        let mut update = |phase: egui::TouchPhase| {
            let mut input = egui::RawInput {
                events: vec![egui::Event::Touch {
                    device_id: egui::TouchDeviceId(0),
                    id: egui::TouchId(1),
                    phase,
                    pos: center - egui::vec2(0.0, 9.3),
                    force: 0.0,
                }],
                ..Default::default()
            };
            app.world
                .resource_mut::<RoseBrowserInput>()
                .touch
                .filter_input(&mut input, placement, false);
            app.update();
            app.world
                .resource_mut::<Events<PlayerCommandEvent>>()
                .drain()
                .collect::<Vec<_>>()
        };
        assert!(matches!(update(egui::TouchPhase::Start).as_slice(),
            [PlayerCommandEvent::Move(p, None)] if p.position.distance(origin + Vec3::Y * 300.0) < 0.01));
        assert!(matches!(update(egui::TouchPhase::End).as_slice(),
            [PlayerCommandEvent::Move(p, None)] if p.position == origin));
        assert!(update(egui::TouchPhase::Move).is_empty());
    }

    #[test]
    fn rosebrowser_wasd_repaths_at_most_every_150_ms_and_stops_once() {
        let mut state = WasdMovement::default();
        let moved = Vec3::new(50.0, 0.0, 10.0);
        assert_eq!(
            state.destination(Duration::ZERO, Vec3::ZERO, Vec2::X),
            Some(Vec3::X * 600.0)
        );
        assert_eq!(
            state.destination(Duration::from_millis(149), moved, Vec2::X),
            None
        );
        assert_eq!(
            state.destination(Duration::from_millis(150), Vec3::ZERO, Vec2::X),
            None
        );
        assert_eq!(
            state.destination(Duration::from_millis(150), moved, Vec2::X),
            Some(moved + Vec3::X * 600.0)
        );
        assert_eq!(
            state.destination(Duration::from_millis(151), moved, Vec2::ZERO),
            Some(moved)
        );
        assert_eq!(
            state.destination(Duration::from_millis(152), moved, Vec2::ZERO),
            None
        );
    }
}
