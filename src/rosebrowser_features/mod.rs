use std::future::Future;

use bevy::prelude::{in_state, App, Event, IntoSystemConfigs, Plugin, Update};
use rose_game_common::messages::{client::ClientMessage, server::ServerMessage};
use rose_network_common::Packet;

use crate::{
    resources::AppState,
    systems::conversation_dialog_system,
    ui::{
        encode_personal_store_client, ui_achievement_titles_system, ui_character_info_system,
        ui_chatbox_system, ui_inventory_system,
    },
    UiSystemSets,
};

pub(crate) mod achievement_titles;
pub(crate) mod admin;
mod artisan;
pub(crate) mod character_preview;
mod clan_extras;
mod dungeon_visuals;
mod dungeons;
mod events;
mod gameplay_settings;
mod guide;
mod mall;
mod mobility;
mod npc_store;
mod personal_store_setup;
mod pets;
mod refining;
mod rename;
mod social;
mod trade;
mod zone_effects;

pub(crate) use artisan::{supports_skill as supports_artisan_skill, ArtisanRequest};
#[cfg(feature = "packed-assets")]
pub(crate) use guide::init_packed_assets;
pub(crate) use guide::TutorialUiState;
pub(crate) use mobility::install as install_mobility;

pub(crate) use pets::queue_world_message as queue_pet_world_message;
pub(crate) use refining::supports_skill as supports_refining_skill;
pub use refining::RefineRequest;
pub use trade::TradeRequestEvent;

#[derive(Event)]
pub struct RoseBrowserEvent(pub ServerMessage);

pub(crate) struct RoseBrowserFeaturesPlugin;

impl Plugin for RoseBrowserFeaturesPlugin {
    fn build(&self, app: &mut App) {
        app.add_event::<RoseBrowserEvent>()
            .add_event::<ArtisanRequest>()
            .add_event::<RefineRequest>()
            .add_event::<TradeRequestEvent>()
            .init_resource::<achievement_titles::TitleSession>()
            .add_systems(
                Update,
                (
                    ui_achievement_titles_system.after(ui_character_info_system),
                    artisan::ui_system.after(conversation_dialog_system),
                    dungeons::ui_system,
                    events::ui_system,
                    mall::ui_system,
                    pets::ui_system,
                    refining::ui_system.after(conversation_dialog_system),
                    social::ui_system.before(ui_chatbox_system),
                    trade::ui_system.after(ui_inventory_system),
                )
                    .run_if(in_state(AppState::Game))
                    .in_set(UiSystemSets::Ui),
            )
            // Wishlist and shop settings can arrive before AppState::Game.
            .add_systems(
                Update,
                personal_store_setup::ui_system
                    .after(ui_inventory_system)
                    .before(artisan::ui_system)
                    .in_set(UiSystemSets::Ui),
            );
        zone_effects::install(app);
        dungeon_visuals::install(app);
        gameplay_settings::install(app);
        guide::install(app);
        character_preview::install(app);
        pets::install(app);
        admin::install(app);
    }
}

#[cfg(all(test, feature = "rmlui"))]
pub(crate) fn add_artisan_for_test(app: &mut App) {
    app.add_event::<ArtisanRequest>()
        .add_systems(Update, artisan::ui_system);
}

#[cfg(all(test, feature = "rmlui"))]
pub(crate) fn add_personal_store_setup_for_test(app: &mut App) {
    app.add_systems(Update, personal_store_setup::ui_system);
}

pub(crate) async fn scope_connection<F: Future>(run: F) -> F::Output {
    mall::scope_connection(run).await
}

pub(crate) fn encode_client(message: &ClientMessage) -> Option<Packet> {
    achievement_titles::encode_client(message)
        .or_else(|| dungeons::encode_client(message))
        .or_else(|| events::encode_client(message))
        .or_else(|| mall::encode_client(message))
        .or_else(|| mobility::encode_client(message))
        .or_else(|| pets::encode_client(message))
        .or_else(|| artisan::encode_client(message))
        .or_else(|| npc_store::encode_client(message))
        .or_else(|| personal_store_setup::encode_client(message))
        .or_else(|| social::encode_client(message))
        .or_else(|| clan_extras::encode_client(message))
        .or_else(|| rename::encode_client(message))
        .or_else(|| trade::encode_client(message))
        .or_else(|| encode_personal_store_client(message))
}

pub(crate) fn decode_server(packet: &Packet) -> anyhow::Result<Option<ServerMessage>> {
    for decode in [
        dungeons::decode_server as fn(&Packet) -> anyhow::Result<Option<ServerMessage>>,
        achievement_titles::decode_server,
        guide::decode_server,
        events::decode_server,
        mall::decode_server,
        mobility::decode_server,
        pets::decode_server,
        artisan::decode_server,
        refining::decode_server,
        npc_store::decode_server,
        personal_store_setup::decode_server,
        social::decode_server,
        clan_extras::decode_server,
        rename::decode_server,
        trade::decode_server,
        zone_effects::decode_server,
    ] {
        if let Some(message) = decode(packet)? {
            return Ok(Some(message));
        }
    }
    Ok(None)
}

pub(crate) fn is_message(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::GoddessMode { .. })
        || dungeons::is_message(message)
        || events::is_message(message)
        || mall::is_message(message)
        || mobility::is_message(message)
        || pets::is_message(message)
        || artisan::is_message(message)
        || refining::is_message(message)
        || npc_store::is_message(message)
        || personal_store_setup::is_message(message)
        || social::is_message(message)
        || clan_extras::is_message(message)
        || rename::is_message(message)
        || trade::is_message(message)
        || zone_effects::is_message(message)
}

#[cfg(test)]
pub(crate) mod test_pack {
    use std::{collections::HashMap, path::PathBuf};

    use rose_file_readers::{
        VfsError, VfsFile, VfsPath, VirtualFilesystem, VirtualFilesystemDevice,
    };

    struct Entries(HashMap<PathBuf, &'static [u8]>);

    impl VirtualFilesystemDevice for Entries {
        fn open_file(&self, path: &VfsPath<'_>) -> anyhow::Result<VfsFile<'_>> {
            self.0
                .get(path.path())
                .copied()
                .map(VfsFile::View)
                .ok_or_else(|| VfsError::FileNotFound(path.path().into()).into())
        }

        fn exists(&self, path: &VfsPath<'_>) -> bool {
            self.0.contains_key(path.path())
        }
    }

    pub(crate) fn vfs(entries: &[(&str, &'static [u8])]) -> VirtualFilesystem {
        VirtualFilesystem::new(vec![Box::new(Entries(
            entries
                .iter()
                .map(|&(name, bytes)| (VfsPath::normalise_path(name), bytes))
                .collect(),
        ))])
    }
}
