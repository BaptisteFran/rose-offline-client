use std::{
    path::Path,
    time::{Duration, Instant},
};

use bevy::{
    ecs::system::SystemParam,
    prelude::{Query, ResMut, With},
};
use bevy_egui::egui;
use rose_game_common::messages::{client::ClientMessage, PartyItemSharing, PartyXpSharing};

use crate::{
    components::{PartyInfo, PartyOwner, PlayerCharacter},
    resources::{GameConnection, NameTagCache},
    save_config, Config,
};

use super::UiStateWindows;

type Rules = (PartyItemSharing, PartyXpSharing);

#[derive(Default)]
pub(super) struct PartyRulesUi {
    pending: Option<(Rules, Instant)>,
}

#[derive(SystemParam)]
pub struct PartyOptionsPreferences<'w> {
    config: ResMut<'w, Config>,
    name_tags: ResMut<'w, NameTagCache>,
}

impl PartyRulesUi {
    pub(super) fn draw(
        &mut self,
        ui: &mut egui::Ui,
        party: &PartyInfo,
        connection: Option<&GameConnection>,
        preferences: &mut PartyOptionsPreferences<'_>,
    ) {
        let server_rules = (party.item_sharing, party.xp_sharing);
        let is_owner = matches!(party.owner, PartyOwner::Player);
        let can_edit = is_owner && connection.is_some();
        // Preserve the other radio choice if the player clicks again before the server echoes it.
        if self.pending.is_some_and(|(rules, sent)| {
            !can_edit || rules == server_rules || sent.elapsed() >= Duration::from_secs(2)
        }) {
            self.pending = None;
        }
        let before = self.pending.map_or(server_rules, |(rules, _)| rules);
        let (mut loot, mut xp) = before;

        ui.separator();
        ui.add_enabled_ui(can_edit, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Loot:");
                ui.radio_value(
                    &mut loot,
                    PartyItemSharing::EqualLootDistribution,
                    "Even Share",
                );
                ui.radio_value(
                    &mut loot,
                    PartyItemSharing::AcquisitionOrder,
                    "By Acquisition",
                );
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("XP:");
                ui.radio_value(&mut xp, PartyXpSharing::EqualShare, "Even Share");
                ui.radio_value(&mut xp, PartyXpSharing::DistributedByLevel, "By Level");
            });
        });
        if !is_owner {
            ui.weak("Only the party leader can change party rules.");
        }
        if can_edit && (loot, xp) != before {
            let message = ClientMessage::PartyUpdateRules {
                item_sharing: loot,
                xp_sharing: xp,
            };
            if connection
                .is_some_and(|connection| connection.client_message_tx.send(message).is_ok())
            {
                self.pending = Some(((loot, xp), Instant::now()));
            }
        }

        let mut show_hp = preferences.config.interface.party_hp_gauge;
        if ui
            .checkbox(&mut show_hp, "Show member HP on nameplates")
            .changed()
        {
            preferences.config.interface.party_hp_gauge = show_hp;
            preferences.name_tags.dispose = true;
            save_config(
                &preferences.config,
                Path::new(&preferences.config.filesystem.config_path),
            );
        }
    }
}

pub fn ui_party_option_system(
    mut windows: ResMut<UiStateWindows>,
    player_party: Query<(), (With<PlayerCharacter>, With<PartyInfo>)>,
) {
    // Rendering lives in the party window; keep the shared input-capture flag valid.
    if windows.party_options_open && player_party.is_empty() {
        windows.party_options_open = false;
    }
}
