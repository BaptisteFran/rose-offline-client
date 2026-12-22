use std::time::{Duration, Instant};

use bevy::{
    prelude::{
        AssetServer, Camera3d, Commands, Entity, EventReader, EventWriter, Local, Query, Res,
        ResMut, With,
    },
    window::{CursorGrabMode, PrimaryWindow, Window},
};
use bevy_egui::{egui, EguiContexts};

use rose_data::ZoneId;
use rose_game_common::messages::client::ClientMessage;

use crate::{
    animation::CameraAnimation,
    events::{LoadZoneEvent, LoginEvent, MessageBoxEvent, NetworkEvent},
    resources::{
        Account, LoginConnection, LoginState, ServerConfiguration, ServerList, WorldConnection,
    },
    systems::{FreeCamera, OrbitCamera},
    Config,
};

pub const ZONE_LOGIN: u16 = 4;
pub(super) const ENTRY_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn entry_error(message: impl Into<String>) -> MessageBoxEvent {
    MessageBoxEvent::Show {
        message: message.into(),
        modal: true,
        ok: None,
        cancel: None,
    }
}

fn clear_login_attempt(commands: &mut Commands) {
    commands.remove_resource::<LoginConnection>();
    commands.remove_resource::<WorldConnection>();
    commands.remove_resource::<ServerList>();
    commands.remove_resource::<Account>();
}

pub fn login_state_enter_system(
    mut commands: Commands,
    mut loaded_zone: EventWriter<LoadZoneEvent>,
    mut query_window: Query<&mut Window, With<PrimaryWindow>>,
    query_cameras: Query<Entity, With<Camera3d>>,
    asset_server: Res<AssetServer>,
    mut server_configuration: ResMut<ServerConfiguration>,
    config: Option<ResMut<Config>>,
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
            .insert(CameraAnimation::repeat(
                asset_server.load("3DDATA/TITLE/CAMERA01_INTRO01.ZMO"),
                None,
            ));
    }

    // AutoLogin has its own explicit presets. Do not prefill the manual form or
    // let a settings save write a password supplied through the startup config.
    server_configuration.preset_password = None;
    if let Some(mut config) = config {
        config.account.password = String::new();
    }

    clear_login_attempt(&mut commands);

    commands.insert_resource(LoginState::Input);
    loaded_zone.send(LoadZoneEvent::new(ZoneId::new(ZONE_LOGIN).unwrap()));
}

pub fn login_state_exit_system(mut commands: Commands) {
    commands.remove_resource::<LoginConnection>();
    commands.remove_resource::<LoginState>();
}

#[allow(clippy::too_many_arguments)]
pub fn login_system(
    mut commands: Commands,
    mut egui_context: EguiContexts,
    login_connection: Option<Res<LoginConnection>>,
    world_connection: Option<Res<WorldConnection>>,
    mut login_state: ResMut<LoginState>,
    server_list: Option<Res<ServerList>>,
    mut network_events: EventReader<NetworkEvent>,
    mut message_box_events: EventWriter<MessageBoxEvent>,
    mut wait_since: Local<Option<Instant>>,
) {
    // A login server can close after handing us off, just before the network
    // system installs WorldConnection. That isn't a login failure.
    let handing_off = network_events
        .iter()
        .any(|event| matches!(event, NetworkEvent::ConnectWorld { .. }));
    if !matches!(
        *login_state,
        LoginState::WaitServerList | LoginState::JoiningServer
    ) || handing_off
    {
        *wait_since = None;
    }
    let error = match *login_state {
        LoginState::Input => return,
        LoginState::WaitServerList if login_connection.is_none() => {
            Some("Could not log in. Check your account and password, or try again.")
        }
        LoginState::WaitServerList if server_list.is_some() => {
            // A local server can answer the initial channel request before the
            // deferred ServerList insertion. Request any missing lists once now
            // that the connection system can actually store those replies.
            if let (Some(list), Some(connection)) = (&server_list, &login_connection) {
                for world in list
                    .world_servers
                    .iter()
                    .filter(|world| world.game_servers.is_empty())
                {
                    connection
                        .client_message_tx
                        .send(ClientMessage::GetChannelList {
                            server_id: world.id,
                        })
                        .ok();
                }
            }
            *login_state = LoginState::ServerSelect;
            *wait_since = None;
            return;
        }
        LoginState::ServerSelect if login_connection.is_none() || server_list.is_none() => {
            Some("Lost the connection to the login server. Please log in again.")
        }
        LoginState::JoiningServer
            if !handing_off
                && world_connection.as_ref().map_or_else(
                    || login_connection.is_none(),
                    |connection| connection.client_message_tx.is_closed(),
                ) =>
        {
            Some("Could not connect to the selected server. Please try again.")
        }
        LoginState::ServerSelect => return,
        _ => (wait_since.get_or_insert_with(Instant::now).elapsed() >= ENTRY_TIMEOUT)
            .then_some("The server did not respond in time. Please try again."),
    };

    if let Some(error) = error {
        *login_state = LoginState::Input;
        *wait_since = None;
        clear_login_attempt(&mut commands);
        message_box_events.send(entry_error(error));
        return;
    }

    egui::Window::new("Connecting…")
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .collapsible(false)
        .resizable(false)
        .show(egui_context.ctx_mut(), |ui| {
            ui.label(if matches!(*login_state, LoginState::WaitServerList) {
                "Logging in…"
            } else {
                "Connecting to the selected server…"
            });
        });
}

pub fn login_event_system(
    mut commands: Commands,
    mut login_state: ResMut<LoginState>,
    mut login_events: EventReader<LoginEvent>,
    login_connection: Option<Res<LoginConnection>>,
    server_configuration: Res<ServerConfiguration>,
    mut server_list: Option<ResMut<ServerList>>,
    mut network_events: EventWriter<NetworkEvent>,
    mut message_box_events: EventWriter<MessageBoxEvent>,
) {
    for event in login_events.iter() {
        match event {
            LoginEvent::Login { username, password }
                if matches!(*login_state, LoginState::Input)
                    && !username.trim().is_empty()
                    && !password.is_empty() =>
            {
                *login_state = LoginState::WaitServerList;
                commands.remove_resource::<ServerList>();
                commands.insert_resource(Account {
                    username: username.clone(),
                    password: password.clone(),
                    is_admin: false,
                    is_support: false,
                });

                network_events.send(NetworkEvent::ConnectLogin {
                    ip: server_configuration.ip.clone(),
                    port: server_configuration.port.parse::<u16>().unwrap_or(29000),
                });
            }
            &LoginEvent::SelectServer {
                server_id,
                channel_id,
            } if matches!(*login_state, LoginState::ServerSelect) => {
                let (Some(list), Some(connection)) =
                    (server_list.as_mut(), login_connection.as_ref())
                else {
                    continue;
                };
                if !list.world_servers.iter().any(|world| {
                    world.id == server_id
                        && world
                            .game_servers
                            .iter()
                            .any(|channel| channel.id == channel_id)
                }) {
                    continue;
                }

                if connection
                    .client_message_tx
                    .send(ClientMessage::JoinServer {
                        server_id,
                        channel_id,
                    })
                    .is_ok()
                {
                    list.selected_server = Some(server_id);
                    list.selected_channel = Some(channel_id);
                    *login_state = LoginState::JoiningServer;
                } else {
                    *login_state = LoginState::Input;
                    clear_login_attempt(&mut commands);
                    message_box_events.send(entry_error(
                        "Lost the connection to the login server. Please log in again.",
                    ));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::prelude::{App, Update};

    use crate::resources::{ServerListGameServer, ServerListWorldServer};

    use super::*;

    #[test]
    fn entry_server_join_requires_a_valid_channel_in_server_select() {
        let mut app = App::new();
        let (client_message_tx, mut outgoing) = tokio::sync::mpsc::unbounded_channel();
        let (_incoming, server_message_rx) = crossbeam_channel::unbounded();
        app.add_event::<LoginEvent>()
            .add_event::<NetworkEvent>()
            .add_event::<MessageBoxEvent>()
            .insert_resource(LoginState::WaitServerList)
            .insert_resource(LoginConnection {
                client_message_tx,
                server_message_rx,
            })
            .insert_resource(ServerConfiguration {
                ip: "127.0.0.1".into(),
                port: "29000".into(),
                preset_username: None,
                preset_password: None,
            })
            .insert_resource(ServerList::from(vec![ServerListWorldServer {
                id: 2,
                name: "World".into(),
                game_servers: vec![ServerListGameServer {
                    id: 7,
                    name: "Channel".into(),
                }],
            }]))
            .add_systems(Update, login_event_system);

        let select = |channel_id| LoginEvent::SelectServer {
            server_id: 2,
            channel_id,
        };
        app.world.send_event(select(7));
        app.update();
        assert!(outgoing.try_recv().is_err());
        assert!(matches!(
            app.world.resource::<LoginState>(),
            LoginState::WaitServerList
        ));

        app.world.insert_resource(LoginState::ServerSelect);
        app.world.send_event(select(3));
        app.update();
        assert!(outgoing.try_recv().is_err());
        assert!(matches!(
            app.world.resource::<LoginState>(),
            LoginState::ServerSelect
        ));

        app.world.send_event(select(7));
        app.world.send_event(select(7));
        app.update();
        assert!(matches!(
            outgoing.try_recv(),
            Ok(ClientMessage::JoinServer {
                server_id: 2,
                channel_id: 7
            })
        ));
        assert!(outgoing.try_recv().is_err());
        assert!(matches!(
            app.world.resource::<LoginState>(),
            LoginState::JoiningServer
        ));
        assert_eq!(app.world.resource::<ServerList>().selected_channel, Some(7));
    }
}
