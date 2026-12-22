use rose_game_common::messages::{client::ClientMessage, server::ServerMessage};
use rose_network_common::Packet;
use rose_network_irose::{
    game_client_packets::PacketClientRenameCharacterRequest,
    game_server_packets::{PacketServerRenameCharacter, ServerPackets},
};

pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    let ClientMessage::RenameCharacterRequest { new_name } = message else {
        return None;
    };
    Some(Packet::from(&PacketClientRenameCharacterRequest {
        new_name: new_name.clone(),
    }))
}

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    if packet.command != ServerPackets::RenameCharacter as u16 {
        return Ok(None);
    }

    Ok(Some(match PacketServerRenameCharacter::try_from(packet)? {
        PacketServerRenameCharacter::Required { current_name } => {
            ServerMessage::RenameCharacterRequired { current_name }
        }
        PacketServerRenameCharacter::Result { error } => {
            ServerMessage::RenameCharacterResult { error }
        }
    }))
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::RenameCharacterRequired { .. } | ServerMessage::RenameCharacterResult { .. }
    )
}

#[cfg(test)]
mod tests {
    use rose_game_common::messages::server::RenameCharacterError;
    use rose_network_common::PacketWriter;

    use super::*;

    #[test]
    fn mandatory_rename_uses_the_server_packet_formats() {
        let packet = encode_client(&ClientMessage::RenameCharacterRequest {
            new_name: "NewName".into(),
        })
        .unwrap();
        assert_eq!(packet.command, 0x702);
        assert_eq!(&packet.data[..], b"NewName\0");
        assert_eq!(
            PacketClientRenameCharacterRequest::try_from(&packet)
                .unwrap()
                .new_name,
            "NewName"
        );
        assert!(encode_client(&ClientMessage::JoinZoneRequest).is_none());

        let packet = Packet::from(&PacketServerRenameCharacter::Required {
            current_name: "OldName".into(),
        });
        assert_eq!(packet.command, 0x705);
        let required = decode_server(&packet).unwrap().unwrap();
        assert!(is_message(&required));
        assert!(
            matches!(required, ServerMessage::RenameCharacterRequired { current_name } if current_name == "OldName")
        );

        for (code, expected_error) in [
            (0, None),
            (1, Some(RenameCharacterError::Failed)),
            (2, Some(RenameCharacterError::AlreadyExists)),
            (3, Some(RenameCharacterError::InvalidValue)),
        ] {
            let packet = Packet::from(&PacketServerRenameCharacter::Result {
                error: expected_error,
            });
            assert_eq!(&packet.data[..], &[1, code]);
            let result = decode_server(&packet).unwrap().unwrap();
            assert!(is_message(&result));
            let ServerMessage::RenameCharacterResult { error } = result else {
                panic!("expected a rename result");
            };
            assert_eq!(
                error.as_ref().map(std::mem::discriminant),
                expected_error.as_ref().map(std::mem::discriminant)
            );
        }
    }

    #[test]
    fn mandatory_rename_rejects_truncated_packets_and_ignores_other_messages() {
        let mut writer = PacketWriter::new(0x705);
        writer.write_u8(1);
        assert!(decode_server(&writer.into()).is_err());
        assert!(decode_server(&PacketWriter::new(0x70c).into())
            .unwrap()
            .is_none());
        assert!(!is_message(&ServerMessage::ConnectionRequestSuccess {
            packet_sequence_id: 0,
        }));
    }
}
