use bevy::prelude::{Commands, EventWriter, Res, ResMut};

use rose_game_common::{
    data::Password,
    messages::{client::ClientMessage, server::ServerMessage},
};
use rose_network_common::ConnectionError;

use crate::{
    events::NetworkEvent,
    resources::{
        Account, LoginConnection, ServerList, ServerListGameServer, ServerListWorldServer,
    },
};

pub fn login_connection_system(
    mut commands: Commands,
    mut account: Option<ResMut<Account>>,
    login_connection: Option<Res<LoginConnection>>,
    mut server_list: Option<ResMut<ServerList>>,
    mut network_events: EventWriter<NetworkEvent>,
) {
    if login_connection.is_none() {
        return;
    }

    let login_connection = login_connection.unwrap();
    let result: Result<(), anyhow::Error> = loop {
        match login_connection.server_message_rx.try_recv() {
            Ok(ServerMessage::ConnectionRequestSuccess {
                packet_sequence_id: _,
            }) => {
                if let Some(account) = account.as_ref() {
                    let request = ClientMessage::LoginRequest {
                        username: account.username.clone(),
                        password: Password::Plaintext(account.password.clone()),
                    };
                    if login_connection.client_message_tx.send(request).is_err() {
                        break Err(ConnectionError::ConnectionLost.into());
                    }
                } else {
                    break Err(ConnectionError::ConnectionLost.into());
                }
            }
            Ok(ServerMessage::ConnectionRequestError { error: _ }) => {
                break Err(ConnectionError::ConnectionLost.into());
            }
            Ok(ServerMessage::LoginSuccess {
                server_list,
                is_admin,
                is_support,
                ..
            }) => {
                let Some(account) = account.as_deref_mut() else {
                    break Err(ConnectionError::ConnectionLost.into());
                };

                account.is_admin = is_admin;
                account.is_support = is_support;

                let mut world_servers = Vec::new();
                for (id, name) in server_list {
                    login_connection
                        .client_message_tx
                        .send(ClientMessage::GetChannelList {
                            server_id: id as usize,
                        })
                        .ok();
                    world_servers.push(ServerListWorldServer {
                        id: id as usize,
                        name,
                        game_servers: Vec::new(),
                    });
                }
                commands.insert_resource(ServerList::from(world_servers));
            }
            Ok(ServerMessage::LoginError { error }) => {
                break Err(error.into());
            }
            Ok(ServerMessage::ChannelList {
                server_id,
                channels,
            }) => {
                let mut game_servers = Vec::new();
                for (id, name) in channels {
                    game_servers.push(ServerListGameServer {
                        id: id as usize,
                        name,
                    });
                }

                if let Some(server_list) = server_list.as_mut() {
                    for world_server in server_list.world_servers.iter_mut() {
                        if world_server.id == server_id {
                            world_server.game_servers = game_servers;
                            break;
                        }
                    }
                }
            }
            Ok(ServerMessage::JoinServerSuccess {
                login_token,
                packet_codec_seed,
                ip,
                port,
            }) => {
                if let Some(account) = account.as_ref() {
                    network_events.send(NetworkEvent::ConnectWorld {
                        ip,
                        port,
                        packet_codec_seed,
                        login_token,
                        password: account.password.clone(),
                    });
                } else {
                    break Err(ConnectionError::ConnectionLost.into());
                }
            }
            Ok(ServerMessage::JoinServerError { error }) => {
                break Err(error.into());
            }
            Ok(message) => {
                log::warn!("Received unexpected login server message: {:#?}", message);
            }
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                break Err(ConnectionError::ConnectionLost.into());
            }
            Err(crossbeam_channel::TryRecvError::Empty) => break Ok(()),
        }
    };

    if let Err(error) = result {
        // TODO: Store error somewhere to display to user
        log::warn!("Login server connection error: {}", error);
        commands.remove_resource::<LoginConnection>();
    }
}

#[cfg(test)]
mod tests {
    use bevy::prelude::{App, Update};
    use rose_game_common::messages::server::StaffRole;

    use crate::components::StaffBadge;

    use super::*;

    #[test]
    fn login_success_sets_display_role_without_promoting_support() {
        let mut app = App::new();
        let (client_message_tx, _outgoing) = tokio::sync::mpsc::unbounded_channel();
        let (incoming, server_message_rx) = crossbeam_channel::unbounded();
        app.add_event::<NetworkEvent>()
            .insert_resource(Account {
                username: "Tester".into(),
                password: String::new(),
                is_admin: false,
                is_support: false,
            })
            .insert_resource(LoginConnection {
                client_message_tx,
                server_message_rx,
            })
            .add_systems(Update, login_connection_system);

        for (is_admin, is_support, role) in [
            (true, false, Some(StaffRole::Admin)),
            (false, true, Some(StaffRole::Support)),
            (false, false, None),
        ] {
            incoming
                .send(ServerMessage::LoginSuccess {
                    server_list: Vec::new(),
                    is_admin,
                    is_support,
                    account_name: None,
                })
                .unwrap();
            app.update();
            let account = app.world.resource::<Account>();
            assert_eq!(account.is_admin, is_admin);
            assert_eq!(account.is_support, is_support);
            assert_eq!(account.staff_badge(), role.map(StaffBadge));
        }
    }
}
