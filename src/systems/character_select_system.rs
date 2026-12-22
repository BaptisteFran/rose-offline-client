use std::time::{Duration, Instant};

use bevy::{
    input::Input,
    prelude::{
        AssetServer, Camera, Camera3d, Commands, Component, ComputedVisibility,
        DespawnRecursiveExt, Entity, EventReader, EventWriter, GlobalTransform, Handle, Local,
        MouseButton, NextState, Query, Res, ResMut, Resource, State, Visibility, With,
    },
    render::mesh::skinning::SkinnedMesh,
    window::{CursorGrabMode, PrimaryWindow, Window},
};
use bevy_egui::{egui, EguiContexts};
use bevy_rapier3d::prelude::{CollisionGroups, QueryFilter, RapierContext};

use rose_data::{CharacterMotionAction, EquipmentIndex, ZoneId};
use rose_game_common::messages::{
    client::ClientMessage,
    server::{CreateCharacterError, ServerMessage},
};

use crate::{
    animation::{CameraAnimation, SkeletalAnimation, ZmoAsset},
    components::{
        CharacterModel, ColliderParent, COLLISION_FILTER_CLICKABLE, COLLISION_GROUP_CHARACTER,
        COLLISION_GROUP_PLAYER,
    },
    events::{
        CharacterSelectEvent, GameConnectionEvent, LoadZoneEvent, MessageBoxEvent, NetworkEvent,
        WorldConnectionEvent,
    },
    resources::{
        AppState, AutoLogin, CharacterList, CharacterSelectState, CurrentZone, GameConnection,
        GameData, NameTagCache, WorldConnection,
    },
    rosebrowser_features::RoseBrowserEvent,
    systems::{
        login_system::{entry_error, ENTRY_TIMEOUT, ZONE_LOGIN},
        FreeCamera, OrbitCamera,
    },
};

pub struct CharacterSelect {
    initial_load: bool,
    join_zone_id: Option<ZoneId>,
    wait_since: Option<Instant>,
    game_connect_requested: bool,
}

impl Default for CharacterSelect {
    fn default() -> Self {
        Self {
            initial_load: true,
            join_zone_id: None,
            wait_since: None,
            game_connect_requested: false,
        }
    }
}

impl CharacterSelect {
    fn receive_rename(&mut self, state: &mut CharacterSelectState, message: &ServerMessage) {
        match (state, message) {
            (
                state @ CharacterSelectState::ConnectingGameServer,
                ServerMessage::RenameCharacterRequired { current_name },
            ) => {
                *state = CharacterSelectState::RenameRequired {
                    current_name: current_name.clone(),
                    error: None,
                };
                self.game_connect_requested = true;
                self.wait_since = None;
            }
            (state, ServerMessage::RenameCharacterResult { error }) => {
                let CharacterSelectState::RenamingCharacter { current_name } = state else {
                    return;
                };
                *state = if let Some(error) = *error {
                    CharacterSelectState::RenameRequired {
                        current_name: std::mem::take(current_name),
                        error: Some(error),
                    }
                } else {
                    // The server sends CharacterData separately on success.
                    CharacterSelectState::ConnectingGameServer
                };
                self.wait_since = None;
            }
            _ => {}
        }
    }

    fn entry_status(
        &mut self,
        state: &CharacterSelectState,
        requested_game_connection: bool,
        has_game_connection: bool,
    ) -> Result<Option<&'static str>, &'static str> {
        if matches!(
            state,
            CharacterSelectState::ConnectingGameServer
                | CharacterSelectState::RenameRequired { .. }
                | CharacterSelectState::RenamingCharacter { .. }
        ) {
            if self.game_connect_requested && !has_game_connection {
                return Err("Could not connect to the game server. Please log in again.");
            }
            self.game_connect_requested |= requested_game_connection;
        } else {
            self.game_connect_requested = false;
        }

        let status = match state {
            CharacterSelectState::CharacterCreating => "Creating character…",
            CharacterSelectState::ConnectingGameServer => "Connecting to game…",
            CharacterSelectState::RenamingCharacter { .. } => "Renaming character…",
            _ => {
                self.wait_since = None;
                return Ok(None);
            }
        };
        if self.wait_since.get_or_insert_with(Instant::now).elapsed() >= ENTRY_TIMEOUT {
            Err("The server did not respond in time. Please log in again.")
        } else {
            Ok(Some(status))
        }
    }
}

#[derive(Component)]
pub struct CharacterSelectCharacter {
    pub index: usize,
}

#[derive(Resource)]
pub struct CharacterSelectModelList {
    models: Vec<(Option<String>, Entity)>,
    select_motion: Handle<ZmoAsset>,
}

pub fn character_select_enter_system(
    mut commands: Commands,
    mut query_window: Query<&mut Window, With<PrimaryWindow>>,
    mut loaded_zone: EventWriter<LoadZoneEvent>,
    query_cameras: Query<Entity, With<Camera3d>>,
    asset_server: Res<AssetServer>,
    game_data: Res<GameData>,
    world_connection: Res<WorldConnection>,
    current_zone: Option<Res<CurrentZone>>,
) {
    // Ensure cursor is not locked
    if let Ok(mut window) = query_window.get_single_mut() {
        window.cursor.grab_mode = CursorGrabMode::None;
        window.cursor.visible = true;
    }

    // Reset camera
    for entity in query_cameras.iter() {
        commands
            .entity(entity)
            .remove::<FreeCamera>()
            .remove::<OrbitCamera>()
            .insert(CameraAnimation::once(
                asset_server.load("3DDATA/TITLE/CAMERA01_INSELECT01.ZMO"),
            ));
    }

    // Reset state
    commands.insert_resource(CharacterSelectState::Entering);

    // Spawn entities to use for character list models
    let mut models = Vec::with_capacity(game_data.character_select_positions.len());
    for (index, transform) in game_data.character_select_positions.iter().enumerate() {
        let entity = commands
            .spawn((
                CharacterSelectCharacter { index },
                *transform,
                GlobalTransform::default(),
                Visibility::default(),
                ComputedVisibility::default(),
            ))
            .id();
        models.push((None, entity));
    }

    commands.insert_resource(CharacterSelectModelList {
        models,
        select_motion: asset_server.load("3DDATA/MOTION/AVATAR/EVENT_SELECT_M1.ZMO"),
    });

    world_connection
        .client_message_tx
        .send(ClientMessage::GetCharacterList)
        .ok();

    if !current_zone.is_some_and(|zone| zone.id.get() == ZONE_LOGIN) {
        loaded_zone.send(LoadZoneEvent::new(ZoneId::new(ZONE_LOGIN).unwrap()));
    }
}

pub fn character_select_exit_system(
    mut commands: Commands,
    model_list: Res<CharacterSelectModelList>,
    mut name_tag_cache: ResMut<NameTagCache>,
    app_state: Res<State<AppState>>,
    world_connection: Option<Res<WorldConnection>>,
    mut message_box_events: EventWriter<MessageBoxEvent>,
) {
    if matches!(app_state.get(), AppState::GameLogin) {
        commands.remove_resource::<GameConnection>();
        // A world-server failure may switch app state before Update runs.
        // Deliberate disconnects and errors already reported clear this resource first.
        if world_connection.is_some() {
            message_box_events.send(entry_error(
                "The character session ended unexpectedly. Please log in again.",
            ));
        }
    }
    // Despawn character models
    for (_, entity) in model_list.models.iter() {
        commands.entity(*entity).despawn_recursive();
    }

    commands.remove_resource::<CharacterList>();
    commands.remove_resource::<CharacterSelectState>();
    commands.remove_resource::<CharacterSelectModelList>();

    // Dispose name tags so they can be checked for visibility again
    name_tag_cache.dispose = true;
}

pub fn character_select_models_system(
    mut commands: Commands,
    mut model_list: ResMut<CharacterSelectModelList>,
    character_list: Option<Res<CharacterList>>,
    character_select_state: Res<CharacterSelectState>,
    query_characters: Query<(Option<&SkeletalAnimation>, &CharacterModel), With<SkinnedMesh>>,
) {
    // Ensure all character list models are up to date
    if let Some(character_list) = character_list.as_ref() {
        for (index, character) in character_list.characters.iter().enumerate() {
            let entity = model_list.models[index].1;

            // If the character list has changed, recreate model
            if model_list.models[index].0.as_ref() != Some(&character.info.name) {
                // Hide weapon and subweapon
                let mut equipment = character.equipment.clone();
                let mut equipped_items = equipment.equipped_items;
                equipped_items[EquipmentIndex::Weapon] = None;
                equipped_items[EquipmentIndex::SubWeapon] = None;
                equipment.equipped_items = equipped_items;

                commands
                    .entity(model_list.models[index].1)
                    .insert((character.info.clone(), equipment));
                model_list.models[index].0 = Some(character.info.name.clone());
            }

            if let Ok((skeletal_animation, character_model)) = query_characters.get(entity) {
                let deleting = character.delete_time.is_some();
                let selected = if let CharacterSelectState::CharacterSelect(Some(selected_index)) =
                    *character_select_state
                {
                    selected_index == index
                } else {
                    false
                };

                let desired_motion = if deleting {
                    &character_model.action_motions[CharacterMotionAction::Sit]
                } else if selected {
                    &model_list.select_motion
                } else {
                    &character_model.action_motions[CharacterMotionAction::Stop1]
                };

                if skeletal_animation.map_or(true, |x| x.motion().id() != desired_motion.id()) {
                    commands
                        .entity(entity)
                        .insert(SkeletalAnimation::repeat(desired_motion.clone(), None));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn character_select_system(
    mut commands: Commands,
    mut app_state: ResMut<NextState<AppState>>,
    mut character_select_state: ResMut<CharacterSelectState>,
    mut egui_context: EguiContexts,
    (mut game_connection_events, mut rosebrowser_events): (
        EventReader<GameConnectionEvent>,
        EventReader<RoseBrowserEvent>,
    ),
    mut world_connection_events: EventReader<WorldConnectionEvent>,
    mut load_zone_events: EventWriter<LoadZoneEvent>,
    mut character_select: Local<CharacterSelect>,
    query_camera: Query<(Entity, Option<&CameraAnimation>), With<Camera3d>>,
    world_connection: Option<Res<WorldConnection>>,
    game_connection: Option<Res<GameConnection>>,
    mut character_list: Option<ResMut<CharacterList>>,
    auto_login: Option<Res<AutoLogin>>,
    asset_server: Res<AssetServer>,
    mut message_box_events: EventWriter<MessageBoxEvent>,
    mut network_events: EventReader<NetworkEvent>,
) {
    let character_select_state = &mut *character_select_state;
    let Some(world_connection) = world_connection else {
        message_box_events.send(entry_error("Disconnected from the character server."));
        app_state.set(AppState::GameLogin);
        return;
    };
    let requested_game_connection = network_events
        .iter()
        .any(|event| matches!(event, NetworkEvent::ConnectGame { .. }));

    for event in world_connection_events.iter() {
        match event {
            WorldConnectionEvent::CreateCharacterSuccess { character_slot: _ } => {
                if let Ok((camera_entity, Some(animation))) = query_camera.get_single() {
                    let create_motion = asset_server
                        .get_handle::<ZmoAsset, _>("3DDATA/TITLE/CAMERA01_CREATE01.ZMO");
                    if animation.motion().id() == create_motion.id() {
                        commands.entity(camera_entity).insert(CameraAnimation::once(
                            asset_server.load("3DDATA/TITLE/CAMERA01_OUTCREATE01.ZMO"),
                        ));
                    }
                }
                *character_select_state = CharacterSelectState::CharacterSelect(None);

                world_connection
                    .client_message_tx
                    .send(ClientMessage::GetCharacterList)
                    .ok();
            }
            WorldConnectionEvent::CreateCharacterError { error } => {
                let message = match error {
                    CreateCharacterError::Failed => "Could not create the character.",
                    CreateCharacterError::AlreadyExists => "That character name is already in use.",
                    CreateCharacterError::NoMoreSlots => "There are no free character slots.",
                    CreateCharacterError::InvalidValue => {
                        "The server rejected the character details."
                    }
                };
                message_box_events.send(entry_error(message));
                *character_select_state = CharacterSelectState::CharacterCreate;
            }
            WorldConnectionEvent::DeleteCharacterStart { name, delete_time } => {
                if let Some(character_list) = character_list.as_mut() {
                    for character in character_list.characters.iter_mut() {
                        if character.info.name == *name {
                            character.delete_time = Some(*delete_time);
                            break;
                        }
                    }
                } else {
                    world_connection
                        .client_message_tx
                        .send(ClientMessage::GetCharacterList)
                        .ok();
                }
            }
            WorldConnectionEvent::DeleteCharacterCancel { name } => {
                if let Some(character_list) = character_list.as_mut() {
                    for character in character_list.characters.iter_mut() {
                        if character.info.name == *name {
                            character.delete_time = None;
                            break;
                        }
                    }
                } else {
                    world_connection
                        .client_message_tx
                        .send(ClientMessage::GetCharacterList)
                        .ok();
                }
            }
            WorldConnectionEvent::DeleteCharacterError { name } => {
                message_box_events.send(entry_error(format!(
                    "Could not update deletion for {name}."
                )));
            }
        }
    }

    for RoseBrowserEvent(message) in rosebrowser_events.iter() {
        character_select.receive_rename(character_select_state, message);
    }
    let connected = game_connection_events.iter().last();
    let camera_ready = || {
        query_camera
            .get_single()
            .ok()
            .and_then(|(_, animation)| animation)
            .map_or(true, |animation| animation.completed())
            || (auto_login.is_some() && character_select.initial_load)
    };
    match character_select_state {
        CharacterSelectState::Entering if camera_ready() => {
            *character_select_state = CharacterSelectState::CharacterSelect(None);
        }
        CharacterSelectState::ConnectingGameServer if game_connection.is_some() => {
            if let Some(&GameConnectionEvent::Connected(zone_id)) = connected {
                if let Ok((camera_entity, _)) = query_camera.get_single() {
                    commands.entity(camera_entity).insert(CameraAnimation::once(
                        asset_server.load("3DDATA/TITLE/CAMERA01_INGAME01.ZMO"),
                    ));
                }
                *character_select_state = CharacterSelectState::Leaving;
                character_select.join_zone_id = Some(zone_id);
            }
        }
        CharacterSelectState::Leaving if camera_ready() => {
            character_select.initial_load = false;
            *character_select_state = CharacterSelectState::Loading;
            load_zone_events.send(LoadZoneEvent::new(
                character_select.join_zone_id.take().unwrap(),
            ));
        }
        _ => {}
    }

    if let CharacterSelectState::CharacterSelect(selected) = character_select_state {
        let count = character_list
            .as_ref()
            .map_or(0, |list| list.characters.len());
        if !selected.is_some_and(|index| index < count) {
            *selected = (count > 0).then_some(0);
        }
    }

    let status = match character_select.entry_status(
        character_select_state,
        requested_game_connection,
        game_connection.is_some_and(|connection| !connection.client_message_tx.is_closed()),
    ) {
        Ok(Some(status)) => status,
        Ok(None) => return,
        Err(error) => {
            character_select.wait_since = None;
            character_select.game_connect_requested = false;
            disconnect_character_selection(&mut commands, &mut app_state);
            message_box_events.send(entry_error(error));
            return;
        }
    };

    egui::Window::new(status)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .collapsible(false)
        .resizable(false)
        .show(egui_context.ctx_mut(), |ui| ui.spinner());
}

fn disconnect_character_selection(commands: &mut Commands, app_state: &mut NextState<AppState>) {
    commands.remove_resource::<GameConnection>();
    commands.remove_resource::<WorldConnection>();
    app_state.set(AppState::GameLogin);
}

pub fn character_select_event_system(
    mut commands: Commands,
    mut character_select_state: ResMut<CharacterSelectState>,
    mut character_select_events: EventReader<CharacterSelectEvent>,
    mut app_state_next: ResMut<NextState<AppState>>,
    character_list: Option<Res<CharacterList>>,
    world_connection: Option<Res<WorldConnection>>,
    current_zone: Option<Res<CurrentZone>>,
    mut message_box_events: EventWriter<MessageBoxEvent>,
) {
    for event in character_select_events.iter() {
        match (event, &*character_select_state) {
            (
                CharacterSelectEvent::Disconnect,
                CharacterSelectState::CharacterSelect(_)
                | CharacterSelectState::WaitingForTitleZone { .. }
                | CharacterSelectState::RenameRequired { .. },
            ) => {
                if matches!(
                    *character_select_state,
                    CharacterSelectState::RenameRequired { .. }
                ) {
                    commands.remove_resource::<AutoLogin>();
                    message_box_events.send(entry_error(
                        "Character selection cancelled. Please log in again.",
                    ));
                }
                disconnect_character_selection(&mut commands, &mut app_state_next);
                return;
            }
            (
                CharacterSelectEvent::SelectCharacter(index),
                CharacterSelectState::CharacterSelect(_),
            ) => {
                if character_list
                    .as_ref()
                    .is_some_and(|list| *index < list.characters.len())
                {
                    *character_select_state = CharacterSelectState::CharacterSelect(Some(*index));
                }
            }
            (
                CharacterSelectEvent::PlaySelected | CharacterSelectEvent::DeleteSelected,
                CharacterSelectState::CharacterSelect(Some(index)),
            ) => {
                let (Some(character), Ok(slot), Some(connection)) = (
                    character_list
                        .as_ref()
                        .and_then(|list| list.characters.get(*index)),
                    u8::try_from(*index),
                    world_connection.as_ref(),
                ) else {
                    continue;
                };
                let name = character.info.name.clone();
                if matches!(event, CharacterSelectEvent::PlaySelected) {
                    if character.delete_time.is_none() {
                        *character_select_state =
                            CharacterSelectState::WaitingForTitleZone { slot, name };
                    }
                } else if connection
                    .client_message_tx
                    .send(ClientMessage::DeleteCharacter {
                        slot,
                        name,
                        is_delete: character.delete_time.is_none(),
                    })
                    .is_err()
                {
                    disconnect_character_selection(&mut commands, &mut app_state_next);
                    message_box_events.send(entry_error("Disconnected from the character server."));
                    return;
                }
            }
            _ => {}
        }
    }

    // The title map's Loaded event must not be mistaken for a game zone being ready to join.
    if let (CharacterSelectState::WaitingForTitleZone { slot, name }, Some(connection)) =
        (&*character_select_state, world_connection)
    {
        if current_zone.is_some_and(|zone| zone.id.get() == ZONE_LOGIN) {
            if connection
                .client_message_tx
                .send(ClientMessage::SelectCharacter {
                    slot: *slot,
                    name: name.clone(),
                })
                .is_ok()
            {
                *character_select_state = CharacterSelectState::ConnectingGameServer;
            } else {
                disconnect_character_selection(&mut commands, &mut app_state_next);
                message_box_events.send(entry_error("Disconnected from the character server."));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn character_select_input_system(
    character_select_state: Res<CharacterSelectState>,
    mut egui_ctx: EguiContexts,
    mouse_button_input: Res<Input<MouseButton>>,
    rapier_context: Res<RapierContext>,
    mut last_clicked: Local<Option<(usize, Instant)>>,
    query_camera: Query<(&Camera, &GlobalTransform), With<Camera3d>>,
    query_collider_parent: Query<&ColliderParent>,
    query_select_character: Query<&CharacterSelectCharacter>,
    query_window: Query<&Window, With<PrimaryWindow>>,
    mut character_select_events: EventWriter<CharacterSelectEvent>,
    rml_ui: Option<Res<crate::rmlui::RmlUiPort>>,
) {
    if egui_ctx.ctx_mut().wants_pointer_input()
        || rml_ui.is_some_and(|ui| ui.native_pointer_blocked() || ui.pointer_over_ui())
    {
        // Mouse is over UI
        return;
    }

    let CharacterSelectState::CharacterSelect(selected_character_index) = *character_select_state
    else {
        *last_clicked = None;
        return;
    };

    let Ok(window) = query_window.get_single() else {
        return;
    };
    let Some(cursor_position) = window.cursor_position() else {
        return;
    };

    if mouse_button_input.just_pressed(MouseButton::Left) {
        for (camera, camera_transform) in query_camera.iter() {
            if let Some(ray) = camera.viewport_to_world(camera_transform, cursor_position) {
                if let Some((collider_entity, _)) = rapier_context.cast_ray(
                    ray.origin,
                    ray.direction,
                    10000000.0,
                    false,
                    QueryFilter::new().groups(CollisionGroups::new(
                        COLLISION_FILTER_CLICKABLE,
                        COLLISION_GROUP_CHARACTER | COLLISION_GROUP_PLAYER,
                    )),
                ) {
                    let hit_entity = query_collider_parent
                        .get(collider_entity)
                        .map_or(collider_entity, |collider_parent| collider_parent.entity);

                    if let Ok(select_character) = query_select_character.get(hit_entity) {
                        let index = select_character.index;
                        let now = Instant::now();
                        character_select_events.send(CharacterSelectEvent::SelectCharacter(index));
                        if selected_character_index == Some(index)
                            && last_clicked.is_some_and(|(previous, time)| {
                                previous == index && now - time < Duration::from_millis(250)
                            })
                        {
                            character_select_events.send(CharacterSelectEvent::PlaySelected);
                        }
                        *last_clicked = Some((index, now));
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::{
        asset::AssetPlugin,
        prelude::{App, Events, IntoSystemConfigs, MinimalPlugins, Update, Vec3},
    };
    use bevy_egui::{EguiContext, EguiUserTextures};
    use rose_game_common::{
        components::{CharacterDeleteTime, CharacterGender, CharacterInfo, Equipment, Level},
        messages::server::{CharacterListItem, RenameCharacterError},
    };

    use crate::{events::ZoneEvent, systems::game_zone_change_system};

    use super::*;

    #[test]
    fn entry_pending_character_deletion_blocks_play_but_can_be_cancelled() {
        let mut app = App::new();
        let (client_message_tx, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
        let (_incoming, server_message_rx) = crossbeam_channel::unbounded();
        app.add_event::<CharacterSelectEvent>()
            .add_event::<MessageBoxEvent>()
            .insert_resource(NextState::<AppState>::default())
            .insert_resource(CharacterSelectState::CharacterSelect(None))
            .insert_resource(WorldConnection {
                client_message_tx,
                server_message_rx,
            })
            .insert_resource(CharacterList {
                characters: vec![CharacterListItem {
                    info: CharacterInfo {
                        name: "Player".into(),
                        gender: CharacterGender::Male,
                        race: 0,
                        birth_stone: 0,
                        job: 0,
                        face: 1,
                        hair: 0,
                        rank: 0,
                        fame: 0,
                        fame_b: 0,
                        fame_g: 0,
                        revive_zone_id: ZoneId::new(1).unwrap(),
                        revive_position: Vec3::ZERO,
                        unique_id: 0,
                    },
                    level: Level::default(),
                    equipment: Equipment::new(),
                    delete_time: Some(CharacterDeleteTime::new()),
                }],
            })
            .add_systems(Update, character_select_event_system);
        app.world
            .send_event(CharacterSelectEvent::SelectCharacter(0));
        app.world
            .send_event(CharacterSelectEvent::SelectCharacter(9));
        app.world.send_event(CharacterSelectEvent::PlaySelected);
        app.world.send_event(CharacterSelectEvent::DeleteSelected);
        app.update();
        assert!(matches!(
            app.world.resource::<CharacterSelectState>(),
            CharacterSelectState::CharacterSelect(Some(0))
        ));
        assert!(matches!(
            outgoing.try_recv(),
            Ok(ClientMessage::DeleteCharacter {
                slot: 0,
                is_delete: false,
                ..
            })
        ));
        assert!(outgoing.try_recv().is_err());

        app.world.resource_mut::<CharacterList>().characters[0].delete_time = None;
        app.world.send_event(CharacterSelectEvent::PlaySelected);
        app.world.send_event(CharacterSelectEvent::PlaySelected);
        app.update();
        assert!(outgoing.try_recv().is_err());
        assert!(matches!(
            app.world.resource::<CharacterSelectState>(),
            CharacterSelectState::WaitingForTitleZone { .. }
        ));

        app.world.insert_resource(CurrentZone {
            id: ZoneId::new(ZONE_LOGIN).unwrap(),
            handle: Handle::default(),
        });
        app.update();
        assert!(matches!(
            outgoing.try_recv(),
            Ok(ClientMessage::SelectCharacter { slot: 0, .. })
        ));
        assert!(outgoing.try_recv().is_err());
        assert!(matches!(
            app.world.resource::<CharacterSelectState>(),
            CharacterSelectState::ConnectingGameServer
        ));
    }

    #[test]
    fn mandatory_rename_retries_and_waits_for_character_data_before_loading() {
        let mut app = App::new();
        let (game_tx, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
        let (world_tx, _world_outgoing) = tokio::sync::mpsc::unbounded_channel();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_resource::<EguiUserTextures>()
            .init_resource::<NextState<AppState>>()
            .add_event::<GameConnectionEvent>()
            .add_event::<WorldConnectionEvent>()
            .add_event::<RoseBrowserEvent>()
            .add_event::<LoadZoneEvent>()
            .add_event::<ZoneEvent>()
            .add_event::<MessageBoxEvent>()
            .add_event::<NetworkEvent>()
            .insert_resource(CharacterSelectState::ConnectingGameServer)
            .insert_resource(GameConnection {
                client_message_tx: game_tx,
                server_message_rx: crossbeam_channel::unbounded().1,
            })
            .insert_resource(WorldConnection {
                client_message_tx: world_tx,
                server_message_rx: crossbeam_channel::unbounded().1,
            })
            .add_systems(
                Update,
                (character_select_system, game_zone_change_system).chain(),
            );

        let mut context = EguiContext::default();
        let ctx = context.get_mut().clone();
        app.world.spawn((Window::default(), PrimaryWindow, context));
        let update = |app: &mut App| {
            ctx.begin_frame(Default::default());
            app.update();
            let _ = ctx.end_frame();
        };
        let submit = |app: &mut App, name: &str| {
            app.world.resource_scope(
                |world, mut state: bevy::prelude::Mut<CharacterSelectState>| {
                    state.submit_rename(name, world.resource::<GameConnection>());
                },
            );
        };

        app.world
            .send_event(RoseBrowserEvent(ServerMessage::RenameCharacterRequired {
                current_name: "OldName".into(),
            }));
        update(&mut app);
        assert!(matches!(
            app.world.resource::<CharacterSelectState>(),
            CharacterSelectState::RenameRequired { current_name, error: None } if current_name == "OldName"
        ));
        submit(&mut app, "  ");
        assert!(outgoing.try_recv().is_err());

        for (name, error) in [
            ("bad-name", RenameCharacterError::InvalidValue),
            ("Taken", RenameCharacterError::AlreadyExists),
        ] {
            submit(&mut app, &format!(" {name} "));
            submit(&mut app, "DuplicateRequest");
            assert!(matches!(
                outgoing.try_recv(),
                Ok(ClientMessage::RenameCharacterRequest { new_name }) if new_name == name
            ));
            assert!(outgoing.try_recv().is_err());
            app.world
                .send_event(RoseBrowserEvent(ServerMessage::RenameCharacterResult {
                    error: Some(error),
                }));
            update(&mut app);
            let CharacterSelectState::RenameRequired {
                current_name,
                error: Some(actual_error),
            } = app.world.resource::<CharacterSelectState>()
            else {
                panic!("the server rejected the name; expected another prompt");
            };
            assert_eq!(current_name, "OldName");
            assert_eq!(
                std::mem::discriminant(actual_error),
                std::mem::discriminant(&error)
            );
        }

        submit(&mut app, "NewName");
        assert!(matches!(
            outgoing.try_recv(),
            Ok(ClientMessage::RenameCharacterRequest { new_name }) if new_name == "NewName"
        ));
        app.world
            .send_event(RoseBrowserEvent(ServerMessage::RenameCharacterResult {
                error: None,
            }));
        update(&mut app);
        assert!(matches!(
            app.world.resource::<CharacterSelectState>(),
            CharacterSelectState::ConnectingGameServer
        ));
        assert!(app.world.resource::<Events<LoadZoneEvent>>().is_empty());
        assert!(outgoing.try_recv().is_err());

        let server_zone = ZoneId::new(22).unwrap();
        app.world
            .send_event(GameConnectionEvent::Connected(server_zone));
        update(&mut app);
        update(&mut app);
        assert!(matches!(
            app.world.resource::<CharacterSelectState>(),
            CharacterSelectState::Loading
        ));
        let load = app
            .world
            .resource_mut::<Events<LoadZoneEvent>>()
            .drain()
            .next()
            .unwrap();
        assert_eq!(load.id, server_zone);
        assert!(outgoing.try_recv().is_err());

        app.world.send_event(ZoneEvent::Loaded(server_zone));
        update(&mut app);
        assert!(matches!(
            outgoing.try_recv(),
            Ok(ClientMessage::JoinZoneRequest)
        ));
        assert!(outgoing.try_recv().is_err());
    }

    #[test]
    fn mandatory_rename_pauses_entry_timeout_but_still_detects_disconnect() {
        let expired = Instant::now() - ENTRY_TIMEOUT - Duration::from_secs(1);
        let mut entry = CharacterSelect {
            wait_since: Some(expired),
            ..Default::default()
        };
        let mut state = CharacterSelectState::ConnectingGameServer;
        assert!(entry.entry_status(&state, false, true).is_err());
        entry.receive_rename(
            &mut state,
            &ServerMessage::RenameCharacterRequired {
                current_name: "OldName".into(),
            },
        );
        assert!(entry.wait_since.is_none());
        entry.wait_since = Some(expired);
        assert_eq!(entry.entry_status(&state, false, true), Ok(None));
        assert!(entry.wait_since.is_none());
        assert!(entry.entry_status(&state, false, false).is_err());
    }

    #[test]
    fn mandatory_rename_cancel_closes_both_connections_and_returns_to_login() {
        use tokio::sync::mpsc::error::TryRecvError;

        let mut app = App::new();
        let (game_tx, mut game_outgoing) = tokio::sync::mpsc::unbounded_channel();
        let (world_tx, mut world_outgoing) = tokio::sync::mpsc::unbounded_channel();
        app.add_event::<CharacterSelectEvent>()
            .add_event::<MessageBoxEvent>()
            .init_resource::<NextState<AppState>>()
            .insert_resource(CharacterSelectState::RenameRequired {
                current_name: "OldName".into(),
                error: None,
            })
            .insert_resource(GameConnection {
                client_message_tx: game_tx,
                server_message_rx: crossbeam_channel::unbounded().1,
            })
            .insert_resource(WorldConnection {
                client_message_tx: world_tx,
                server_message_rx: crossbeam_channel::unbounded().1,
            })
            .add_systems(Update, character_select_event_system);
        app.world.send_event(CharacterSelectEvent::Disconnect);
        app.update();
        assert!(matches!(
            game_outgoing.try_recv(),
            Err(TryRecvError::Disconnected)
        ));
        assert!(matches!(
            world_outgoing.try_recv(),
            Err(TryRecvError::Disconnected)
        ));
        assert!(matches!(
            app.world.resource::<NextState<AppState>>().0,
            Some(AppState::GameLogin)
        ));
        assert!(app
            .world
            .resource_mut::<Events<MessageBoxEvent>>()
            .drain()
            .any(|event| matches!(
                event,
                MessageBoxEvent::Show { message, modal: true, .. }
                    if message == "Character selection cancelled. Please log in again."
            )));
    }
}
