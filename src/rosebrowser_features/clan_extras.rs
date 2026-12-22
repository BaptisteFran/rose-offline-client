use rose_game_common::messages::{client::ClientMessage, server::ServerMessage};
use rose_network_common::{Packet, PacketReader};
use rose_network_irose::{
    game_client_packets::PacketClientClanCommand,
    game_server_packets::{PacketServerClanCommand, PacketServerPartyUpdateLevelXp, ServerPackets},
};

pub(super) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    let command = match message {
        ClientMessage::ClanInvite { invited_name } => PacketClientClanCommand::Invite {
            invited_name: invited_name.clone(),
        },
        ClientMessage::ClanInviteReply {
            inviter_name,
            accepted,
        } => PacketClientClanCommand::InviteReply {
            inviter_name: inviter_name.clone(),
            accepted: *accepted,
        },
        ClientMessage::ClanLeave => PacketClientClanCommand::Leave,
        ClientMessage::ClanKick { kicked_name } => PacketClientClanCommand::Kick {
            kicked_name: kicked_name.clone(),
        },
        ClientMessage::ClanChangePosition {
            target_name,
            new_position,
        } => PacketClientClanCommand::ChangePosition {
            target_name: target_name.clone(),
            new_position: *new_position,
        },
        ClientMessage::ClanTransferLeadershipAndLeave { successor_name } => {
            PacketClientClanCommand::TransferLeadershipAndLeave {
                successor_name: successor_name.clone(),
            }
        }
        _ => return None,
    };
    Some(Packet::from(&command))
}

pub(super) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    Ok(Some(match packet.command {
        command if command == ServerPackets::PartyUpdateLevelXp as u16 => {
            let PacketServerPartyUpdateLevelXp {
                level,
                xp,
                is_level_up,
            } = packet.try_into()?;
            ServerMessage::PartyUpdateLevelXp {
                level,
                xp,
                is_level_up,
            }
        }
        command if command == ServerPackets::PartyXpBonus as u16 => ServerMessage::PartyXpBonus {
            active: PacketReader::from(packet).read_u8()? != 0,
        },
        command if command == ServerPackets::ClanCommand as u16 => {
            // Clan info, roster, presence and creation replies already have native handlers.
            if !matches!(packet.data.first(), Some(0x75..=0x79)) {
                return Ok(None);
            }
            match PacketServerClanCommand::try_from(packet)? {
                PacketServerClanCommand::ClanInvite {
                    inviter_name,
                    clan_name,
                } => ServerMessage::ClanInvite {
                    inviter_name,
                    clan_name,
                },
                PacketServerClanCommand::ClanInviteResult {
                    invited_name,
                    result,
                } => ServerMessage::ClanInviteResult {
                    invited_name,
                    result,
                },
                PacketServerClanCommand::ClanActionError { error } => {
                    ServerMessage::ClanActionError { error }
                }
                PacketServerClanCommand::ClanLeft => ServerMessage::ClanLeft,
                PacketServerClanCommand::ClanMemberListChanged => {
                    ServerMessage::ClanMemberListChanged
                }
                _ => return Ok(None),
            }
        }
        _ => return Ok(None),
    }))
}

pub(super) fn is_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::ClanInvite { .. }
            | ServerMessage::ClanInviteResult { .. }
            | ServerMessage::ClanActionError { .. }
            | ServerMessage::ClanLeft
            | ServerMessage::ClanMemberListChanged
            | ServerMessage::PartyUpdateLevelXp { .. }
            | ServerMessage::PartyXpBonus { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rose_data::ClanMemberPosition;
    use rose_game_common::messages::server::ClanActionError;
    use rose_network_irose::game_server_packets::PacketServerPartyXpBonus;

    #[test]
    fn clan_actions_use_the_game_channel_subcommands() {
        for (message, bytes) in [
            (
                ClientMessage::ClanInvite {
                    invited_name: "Alice".into(),
                },
                &b"\x10Alice\0"[..],
            ),
            (
                ClientMessage::ClanInviteReply {
                    inviter_name: "Alice".into(),
                    accepted: true,
                },
                &b"\x11\x01Alice\0"[..],
            ),
            (ClientMessage::ClanLeave, &b"\x12"[..]),
            (
                ClientMessage::ClanKick {
                    kicked_name: "Alice".into(),
                },
                &b"\x13Alice\0"[..],
            ),
            (
                ClientMessage::ClanChangePosition {
                    target_name: "Alice".into(),
                    new_position: ClanMemberPosition::Commander,
                },
                &b"\x14\x04Alice\0"[..],
            ),
            (
                ClientMessage::ClanTransferLeadershipAndLeave {
                    successor_name: "Alice".into(),
                },
                &b"\x15Alice\0"[..],
            ),
        ] {
            let packet = encode_client(&message).unwrap();
            assert_eq!(packet.command, 0x7e0);
            assert_eq!(&packet.data[..], bytes);
        }
        assert!(encode_client(&ClientMessage::ClanGetMemberList).is_none());
    }

    #[test]
    fn clan_notifications_do_not_intercept_native_handlers() {
        let left = Packet::from(&PacketServerClanCommand::ClanLeft);
        let changed = Packet::from(&PacketServerClanCommand::ClanMemberListChanged);
        let error = Packet::from(&PacketServerClanCommand::ClanActionError {
            error: ClanActionError::CannotTargetSelf,
        });
        assert!(matches!(
            decode_server(&left).unwrap(),
            Some(ServerMessage::ClanLeft)
        ));
        assert!(matches!(
            decode_server(&changed).unwrap(),
            Some(ServerMessage::ClanMemberListChanged)
        ));
        assert!(matches!(
            decode_server(&error).unwrap(),
            Some(ServerMessage::ClanActionError {
                error: ClanActionError::CannotTargetSelf
            })
        ));
        let roster = Packet::from(&PacketServerClanCommand::ClanMemberList { members: vec![] });
        assert!(decode_server(&roster).unwrap().is_none());
        assert!(!is_message(&ServerMessage::ClanMemberList {
            members: vec![]
        }));
    }

    #[test]
    fn party_progress_and_bonus_reach_ui_events() {
        let progress = Packet::from(&PacketServerPartyUpdateLevelXp {
            level: 12,
            xp: 345,
            is_level_up: true,
        });
        let progress = decode_server(&progress).unwrap().unwrap();
        assert!(matches!(
            progress,
            ServerMessage::PartyUpdateLevelXp {
                level: 12,
                xp: 345,
                is_level_up: true
            }
        ));
        assert!(is_message(&progress));
        for active in [true, false] {
            let bonus = Packet::from(&PacketServerPartyXpBonus { active });
            let bonus = decode_server(&bonus).unwrap().unwrap();
            assert!(
                matches!(bonus, ServerMessage::PartyXpBonus { active: state } if state == active)
            );
            assert!(is_message(&bonus));
        }
    }
}
