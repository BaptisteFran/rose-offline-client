use async_trait::async_trait;
use num_traits::FromPrimitive;

use rose_game_common::{
    data::Password,
    messages::{
        client::ClientMessage,
        server::{
            ChannelListError, ConnectionRequestError, JoinServerError, LoginError, ServerMessage,
        },
    },
};
use rose_network_common::{Packet, PacketCodec};
use rose_network_irose::{
    login_client_packets::{
        PacketClientChannelList, PacketClientConnect, PacketClientLoginRequest,
        PacketClientSelectServer,
    },
    login_server_packets::{
        ConnectionResult, LoginResult, PacketConnectionReply, PacketServerChannelList,
        PacketServerLoginReply, PacketServerSelectServer, SelectServerResult, ServerPackets,
    },
    ClientPacketCodec, IROSE_112_TABLE,
};

use crate::protocol::{AuditedConnection, ProtocolClient, ProtocolClientError};

const LOGIN_RIGHT_ADMIN: u16 = 0x001;
const LOGIN_RIGHT_SUPPORT: u16 = 0x002;

fn login_packet(username: &str, password: &Password) -> anyhow::Result<Packet> {
    // The fork treats this username as a creation request, not a sign-in.
    anyhow::ensure!(
        username.trim() != "__rose_guest__" && !username.contains('\0'),
        "Desktop login requires a permanent account"
    );
    Ok(Packet::from(&PacketClientLoginRequest {
        username,
        password_md5: &password.to_md5(),
    }))
}

pub struct LoginClient {
    server_address: crate::protocol::ServerEndpoint,
    client_message_rx: tokio::sync::mpsc::UnboundedReceiver<ClientMessage>,
    server_message_tx: crossbeam_channel::Sender<ServerMessage>,
    packet_codec: Box<dyn PacketCodec + Send + Sync>,
}

impl LoginClient {
    pub fn new(
        server_address: crate::protocol::ServerEndpoint,
        client_message_rx: tokio::sync::mpsc::UnboundedReceiver<ClientMessage>,
        server_message_tx: crossbeam_channel::Sender<ServerMessage>,
    ) -> Self {
        Self {
            server_address,
            client_message_rx,
            server_message_tx,
            packet_codec: Box::new(ClientPacketCodec::default(&IROSE_112_TABLE)),
        }
    }

    async fn handle_packet(&self, packet: &Packet) -> Result<(), anyhow::Error> {
        match FromPrimitive::from_u16(packet.command) {
            Some(ServerPackets::NetworkStatus) => {
                let response = PacketConnectionReply::try_from(packet)?;
                let message = match response.status {
                    ConnectionResult::Accepted => ServerMessage::ConnectionRequestSuccess {
                        packet_sequence_id: response.packet_sequence_id,
                    },
                    _ => ServerMessage::ConnectionRequestError {
                        error: ConnectionRequestError::Failed,
                    },
                };
                self.server_message_tx.send(message).ok();
            }

            Some(ServerPackets::LoginReply) => {
                let response = PacketServerLoginReply::try_from(packet)?;

                let message = match response.result {
                    LoginResult::Ok => ServerMessage::LoginSuccess {
                        server_list: response.servers,
                        is_admin: response.rights & LOGIN_RIGHT_ADMIN != 0,
                        is_support: response.rights & LOGIN_RIGHT_SUPPORT != 0,
                        account_name: None,
                    },
                    LoginResult::UnknownAccount => ServerMessage::LoginError {
                        error: LoginError::InvalidAccount,
                    },
                    LoginResult::InvalidPassword => ServerMessage::LoginError {
                        error: LoginError::InvalidPassword,
                    },
                    LoginResult::AlreadyLoggedIn => ServerMessage::LoginError {
                        error: LoginError::AlreadyLoggedIn,
                    },

                    _ => ServerMessage::LoginError {
                        error: LoginError::Failed,
                    },
                };
                self.server_message_tx.send(message).ok();
            }
            Some(ServerPackets::ChannelList) => {
                let response = PacketServerChannelList::try_from(packet)?;
                if response.channels.is_empty() {
                    self.server_message_tx
                        .send(ServerMessage::ChannelListError {
                            error: ChannelListError::InvalidServerId {
                                server_id: response.server_id,
                            },
                        })
                        .ok();
                } else {
                    let mut channels = Vec::with_capacity(response.channels.len());
                    for channel in response.channels {
                        channels.push((channel.id, channel.name.to_string()));
                    }
                    self.server_message_tx
                        .send(ServerMessage::ChannelList {
                            server_id: response.server_id,
                            channels,
                        })
                        .ok();
                }
            }
            Some(ServerPackets::SelectServer) => {
                let response = PacketServerSelectServer::try_from(packet)?;
                let message = match response.result {
                    SelectServerResult::Ok => ServerMessage::JoinServerSuccess {
                        login_token: response.login_token,
                        packet_codec_seed: response.packet_codec_seed,
                        ip: response.ip.into(),
                        port: response.port,
                    },
                    SelectServerResult::InvalidChannel => ServerMessage::JoinServerError {
                        error: JoinServerError::InvalidChannelId,
                    },
                    _ => ServerMessage::JoinServerError {
                        error: JoinServerError::InvalidServerId,
                    },
                };
                self.server_message_tx.send(message).ok();
            }
            _ => log::debug!("Unhandled login server packet [{:03X}]", packet.command),
        }

        Ok(())
    }

    async fn handle_client_message(
        &self,
        connection: &mut AuditedConnection<'_>,
        message: ClientMessage,
    ) -> Result<(), anyhow::Error> {
        match message {
            ClientMessage::ConnectionRequest { .. } => {
                connection
                    .write_packet(Packet::from(&PacketClientConnect {}))
                    .await?
            }
            ClientMessage::LoginRequest { username, password } => {
                connection
                    .write_sensitive_packet(login_packet(&username, &password)?)
                    .await?
            }
            ClientMessage::GetChannelList { server_id } => {
                connection
                    .write_packet(Packet::from(&PacketClientChannelList { server_id }))
                    .await?
            }
            ClientMessage::JoinServer {
                server_id,
                channel_id,
            } => {
                connection
                    .write_packet(Packet::from(&PacketClientSelectServer {
                        server_id,
                        channel_id,
                    }))
                    .await?
            }
            _ => log::debug!("Unsupported client message on the login connection"),
        }
        Ok(())
    }
}

implement_protocol_client! { LoginClient }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_login_cannot_encode_the_web_guest_marker() {
        let password = Password::Plaintext("fixture password".into());
        for username in [
            "__rose_guest__",
            " __rose_guest__ ",
            "__rose_guest__\0ignored",
        ] {
            assert!(login_packet(username, &password).is_err());
        }
        assert!(login_packet("TestAccount", &password).is_ok());
    }

    #[tokio::test]
    async fn permanent_login_uses_the_role_from_the_server_reply() {
        let (_requests, requests) = tokio::sync::mpsc::unbounded_channel();
        let (replies, incoming) = crossbeam_channel::unbounded();
        let client = LoginClient::new(
            crate::protocol::ServerEndpoint::Tcp {
                host: "unused.example.test".into(),
                port: 29000,
            },
            requests,
            replies,
        );
        for (rights, expected_admin, expected_support) in [
            (0x800, false, false),
            (0x801, true, false),
            (0x802, false, true),
            (0x804, false, false),
        ] {
            let success = Packet::from(&PacketServerLoginReply {
                result: LoginResult::Ok,
                rights,
                pay_type: 0,
                servers: vec![],
            });
            client.handle_packet(&success).await.unwrap();
            assert!(matches!(
                incoming.try_recv().unwrap(),
                ServerMessage::LoginSuccess { account_name: None, is_admin, is_support, .. }
                    if is_admin == expected_admin && is_support == expected_support
            ));
        }
    }
}
