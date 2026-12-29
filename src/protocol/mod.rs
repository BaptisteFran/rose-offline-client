use async_trait::async_trait;
use thiserror::Error;

mod audited_connection;
mod endpoint;
#[doc(hidden)]
pub use audited_connection::AuditedConnection;
pub(crate) use endpoint::parse_https_page;
pub use endpoint::ServerEndpoint;

#[derive(Debug, Error)]
pub enum ProtocolClientError {
    #[error("client initiated disconnect")]
    ClientInitiatedDisconnect,
}

#[async_trait]
pub trait ProtocolClient {
    async fn run_connection(&mut self) -> Result<(), anyhow::Error>;
}

#[macro_export]
macro_rules! implement_protocol_client {
    ( $x:ident $(, $ping:path => $pong:path)? $(; $scope:path)? $(; redact $redact:expr)? ) => {
        #[async_trait]
        impl ProtocolClient for $x {
            async fn run_connection(&mut self) -> Result<(), anyhow::Error> {
                let service = stringify!($x);
                let connection_id = $crate::protocol::AuditedConnection::next_id();
                log::info!(
                    target: "player_audit",
                    "event=connect platform=native service={service} connection_id={connection_id}",
                );
                let connection_loop = async {
                    let socket = self.server_address.connect().await?;
                    let mut connection = $crate::protocol::AuditedConnection::new(
                        socket, self.packet_codec.as_ref(), service, connection_id,
                    );
                    $(connection.redact_reads($redact);)?

                loop {
                    tokio::select! {
                        packet = connection.read_packet() => {
                            match packet {
                                Ok(packet) => {
                                    $(
                                        // Keep world/game alive even when the Bevy main loop is paused.
                                        if packet.command == $ping as u16 && packet.data.is_empty() {
                                            connection.write_packet(rose_network_common::PacketWriter::new($pong as u16).into()).await?;
                                            continue;
                                        }
                                    )?
                                    match self.handle_packet(&packet).await {
                                        Ok(_) => {},
                                        Err(error) => {
                                            log::warn!("Error {error} handling packet [{:03X}]", packet.command);
                                            return Err(error);
                                        },
                                    }
                                },
                                Err(error) => {
                                    return Err(error);
                                }
                            }
                        },
                        server_message = self.client_message_rx.recv() => {
                            if let Some(message) = server_message {
                                self.handle_client_message(&mut connection, message).await?;
                            } else {
                                return Err(ProtocolClientError::ClientInitiatedDisconnect.into());
                            }
                        }
                    };
                }
                };
                $(let connection_loop = $scope(connection_loop);)?
                let result = connection_loop.await;
                let outcome = match &result {
                    Ok(()) => "closed",
                    Err(error) if error.downcast_ref::<ProtocolClientError>().is_some() => "client_closed",
                    Err(_) => "failed",
                };
                log::info!(
                    target: "player_audit",
                    "event=disconnect platform=native service={service} connection_id={connection_id} result={outcome}",
                );
                result
            }
        }
    };
}

pub mod irose;
