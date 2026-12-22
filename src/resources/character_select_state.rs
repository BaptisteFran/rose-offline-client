use bevy::prelude::Resource;
use rose_game_common::messages::{client::ClientMessage, server::RenameCharacterError};

use super::GameConnection;

#[derive(Resource)]
pub enum CharacterSelectState {
    Entering,
    CharacterSelect(Option<usize>),
    CharacterCreate,
    CharacterCreating,
    WaitingForTitleZone {
        slot: u8,
        name: String,
    },
    ConnectingGameServer,
    RenameRequired {
        current_name: String,
        error: Option<RenameCharacterError>,
    },
    RenamingCharacter {
        current_name: String,
    },
    Leaving,
    Loading,
}

impl CharacterSelectState {
    pub(crate) fn submit_rename(&mut self, name: &str, connection: &GameConnection) {
        let Self::RenameRequired {
            current_name,
            error,
        } = self
        else {
            return;
        };

        let name = name.trim();
        if name.is_empty() {
            *error = None;
        } else if name.contains('\0') {
            // Do not silently truncate the requested name on the wire.
            *error = Some(RenameCharacterError::InvalidValue);
        } else if connection
            .client_message_tx
            .send(ClientMessage::RenameCharacterRequest {
                new_name: name.to_owned(),
            })
            .is_ok()
        {
            *self = Self::RenamingCharacter {
                current_name: std::mem::take(current_name),
            };
        } else {
            *error = Some(RenameCharacterError::Failed);
        }
    }
}
