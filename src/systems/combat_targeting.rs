use bevy::prelude::Entity;
use rose_game_common::components::Team;

use crate::components::{ClanMembership, ClientEntity, ClientEntityType, PartyInfo};

pub(super) struct AttackTargets<'a> {
    pub player: Entity,
    pub team: &'a Team,
    pub clan: Option<&'a ClanMembership>,
    pub party: Option<&'a PartyInfo>,
    pub pvp_zone: bool,
}

impl AttackTargets<'_> {
    pub fn permits(
        &self,
        entity: Entity,
        target: &ClientEntity,
        team: &Team,
        clan: Option<&ClanMembership>,
    ) -> bool {
        if self.player == entity {
            return false;
        }
        let allied = target.entity_type == ClientEntityType::Character
            && (self.clan.zip(clan).is_some_and(|(player, other)| {
                player.clan_unique_id.get() == other.clan_unique_id.get()
            }) || self
                .party
                .is_some_and(|party| party.contains_member(target.id)));
        hostile_team(
            self.team.id,
            target.entity_type,
            team.id,
            self.pvp_zone,
            allied,
        )
    }
}

fn hostile_team(
    player_team: u32,
    kind: ClientEntityType,
    target_team: u32,
    pvp_zone: bool,
    allied: bool,
) -> bool {
    if target_team == Team::DEFAULT_NPC_TEAM_ID {
        return false;
    }
    match kind {
        // Unlike faction teams, two players with the default team can be
        // opponents. The server still validates the zone and memberships.
        ClientEntityType::Character => {
            pvp_zone
                && !allied
                && (target_team != player_team || player_team == Team::DEFAULT_CHARACTER_TEAM_ID)
        }
        ClientEntityType::Monster => target_team != player_team,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_team_players_are_hostile_only_in_pvp_and_outside_the_clan_or_party() {
        let player = Team::DEFAULT_CHARACTER_TEAM_ID;
        for (pvp, allied) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(
                hostile_team(player, ClientEntityType::Character, player, pvp, allied),
                pvp && !allied
            );
        }
    }

    #[test]
    fn faction_teams_and_monsters_keep_their_team_rules() {
        let player = Team::UNIQUE_TEAM_ID_BASE;
        assert!(!hostile_team(
            player,
            ClientEntityType::Character,
            player,
            true,
            false
        ));
        assert!(hostile_team(
            player,
            ClientEntityType::Character,
            player + 1,
            true,
            false
        ));
        assert!(!hostile_team(
            player,
            ClientEntityType::Character,
            player + 1,
            true,
            true
        ));
        assert!(!hostile_team(
            player,
            ClientEntityType::Character,
            player + 1,
            false,
            false
        ));
        assert!(hostile_team(
            player,
            ClientEntityType::Monster,
            player + 1,
            false,
            false
        ));
        assert!(!hostile_team(
            player,
            ClientEntityType::Monster,
            player,
            true,
            false
        ));
        assert!(!hostile_team(
            player,
            ClientEntityType::Npc,
            Team::DEFAULT_NPC_TEAM_ID,
            true,
            false
        ));
    }

    #[test]
    fn the_local_character_is_never_an_attack_target() {
        let player = Entity::from_raw(1);
        let faction = Team::default_character();
        let targets = AttackTargets {
            player,
            team: &faction,
            clan: None,
            party: None,
            pvp_zone: true,
        };
        let character = ClientEntity::new(
            crate::components::ClientEntityId(1),
            ClientEntityType::Character,
        );
        assert!(!targets.permits(player, &character, &faction, None));
        assert!(targets.permits(Entity::from_raw(2), &character, &faction, None));
    }
}
