use std::sync::atomic::{AtomicU64, Ordering};

use rose_network_common::{Connection, NetworkStream, Packet, PacketCodec};

static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);

#[doc(hidden)]
pub struct AuditedConnection<'a> {
    connection: Connection<'a>,
    service: &'static str,
    connection_id: u64,
    request_sequence: u64,
}

impl<'a> AuditedConnection<'a> {
    pub fn new(
        stream: impl NetworkStream + 'a,
        codec: &'a (dyn PacketCodec + Send + Sync),
        service: &'static str,
        connection_id: u64,
    ) -> Self {
        Self {
            connection: Connection::new(stream, codec),
            service,
            connection_id,
            request_sequence: 0,
        }
    }

    pub fn next_id() -> u64 {
        NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed)
    }

    pub fn redact_reads(&mut self, commands: &'static [u16]) {
        self.connection.redact_reads(commands);
    }

    pub async fn read_packet(&mut self) -> anyhow::Result<Packet> {
        self.connection.read_packet().await
    }

    pub async fn write_packet(&mut self, packet: Packet) -> anyhow::Result<()> {
        self.write(packet, false).await
    }

    pub async fn write_sensitive_packet(&mut self, packet: Packet) -> anyhow::Result<()> {
        self.write(packet, true).await
    }

    async fn write(&mut self, packet: Packet, sensitive: bool) -> anyhow::Result<()> {
        self.request_sequence += 1;
        let opcode = packet.command;
        let payload_bytes = packet.data.len();
        let result = if sensitive {
            self.connection.write_sensitive_packet(packet).await
        } else {
            self.connection.write_packet(packet).await
        };
        log::info!(
            target: "player_audit",
            "event=server_call platform=native service={} connection_id={} request_sequence={} opcode={opcode:#05x} payload_bytes={payload_bytes} result={}",
            self.service,
            self.connection_id,
            self.request_sequence,
            if result.is_ok() { "sent" } else { "write_failed" },
        );
        result
    }
}
