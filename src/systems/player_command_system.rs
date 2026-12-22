use std::time::Duration;

use bevy::{
    ecs::{query::WorldQuery, system::SystemParam},
    math::Vec3Swizzles,
    prelude::{
        Commands, Entity, EventReader, EventWriter, Gizmos, Query, Res, ResMut, With, World,
    },
};
use bevy_rapier3d::prelude::RapierContext;
use rose_data::{
    AmmoIndex, EquipmentIndex, ItemClass, ItemType, SkillBasicCommand, SkillCooldown, SkillData,
    SkillTargetFilter, SkillType, VehiclePartIndex,
};
use rose_game_common::{
    components::{
        CharacterInfo, HealthPoints, Hotbar, HotbarSlot, Inventory, ItemDrop, ItemSlot, SkillList,
        Team,
    },
    messages::client::ClientMessage,
};

use super::{combat_targeting::AttackTargets, rosebrowser_controls::RoseBrowserInput};
use crate::{
    components::{
        Bank, Clan, ClanMembership, ClientEntity, ClientEntityType, Command,
        ConsumableCooldownGroup, Cooldowns, Dead, NextCommand, PartyInfo, PendingDamageList,
        PlayerCharacter, Position,
    },
    events::{ChatboxEvent, PlayerCommandEvent},
    resources::{CurrentZone, GameConnection, GameData, SelectedTarget},
    rosebrowser_features::{
        supports_artisan_skill, supports_refining_skill, ArtisanRequest, RefineRequest,
        TradeRequestEvent,
    },
    ui::UiStateWindows,
    zone_loader::ActiveDungeonLayout,
};

#[derive(WorldQuery)]
#[world_query(mutable)]
pub struct PlayerQuery<'w> {
    _player_character: With<PlayerCharacter>,

    entity: Entity,

    bank: Option<&'w Bank>,
    command: Option<&'w Command>,
    next_command: Option<&'w NextCommand>,
    cooldowns: &'w mut Cooldowns,
    hotbar: &'w mut Hotbar,
    inventory: &'w Inventory,
    position: &'w Position,
    skill_list: &'w SkillList,
    team: &'w Team,
    clan: Option<&'w Clan>,
    clan_membership: Option<&'w ClanMembership>,
    party_info: Option<&'w PartyInfo>,
}

#[derive(WorldQuery)]
pub struct SkillTargetQuery<'w> {
    entity: Entity,

    character_info: Option<&'w CharacterInfo>,
    client_entity: &'w ClientEntity,
    command: &'w Command,
    team: &'w Team,
    clan: Option<&'w ClanMembership>,
    dead: Option<&'w Dead>,
    health: Option<&'w HealthPoints>,
    pending_damage: Option<&'w PendingDamageList>,
}

impl SkillTargetQueryItem<'_, '_> {
    fn is_alive(&self) -> bool {
        !self.command.is_die()
            && self.dead.is_none()
            && self.health.is_none_or(|hp| hp.hp > 0)
            && !self
                .pending_damage
                .is_some_and(PendingDamageList::has_fatal_damage)
    }
}

pub(crate) fn can_activate_skill(skill: &SkillData) -> bool {
    match skill.skill_type {
        SkillType::Passive | SkillType::Warp => false,
        SkillType::CreateWindow => supports_artisan_skill(skill) || supports_refining_skill(skill),
        SkillType::BasicAction => matches!(
            skill.basic_command,
            Some(
                SkillBasicCommand::Sit
                    | SkillBasicCommand::PickupItem
                    | SkillBasicCommand::Attack
                    | SkillBasicCommand::Jump
                    | SkillBasicCommand::AirJump
                    | SkillBasicCommand::PartyInvite
                    | SkillBasicCommand::DriveVehicle
                    | SkillBasicCommand::AddFriend
                    | SkillBasicCommand::Trade
                    | SkillBasicCommand::PrivateStore
                    | SkillBasicCommand::SelfTarget
            )
        ),
        SkillType::Emote => skill.action_motion_id.is_some(),
        _ => true,
    }
}

fn has_skill_cooldown(cooldowns: &Cooldowns, skill: &SkillData) -> bool {
    match skill.cooldown {
        SkillCooldown::Skill { .. } => cooldowns.has_skill_cooldown(skill.id),
        SkillCooldown::Group { group, .. } => cooldowns.has_skill_group_cooldown(group.get()),
    }
}

#[derive(SystemParam)]
pub struct PlayerCommandUi<'w> {
    windows: ResMut<'w, UiStateWindows>,
    trades: EventWriter<'w, TradeRequestEvent>,
    refine_requests: EventWriter<'w, RefineRequest>,
    artisan_requests: EventWriter<'w, ArtisanRequest>,
}

#[allow(clippy::too_many_arguments)]
pub fn player_command_system(
    mut player_command_events: EventReader<PlayerCommandEvent>,
    mut query_player: Query<PlayerQuery>,
    query_client_entity: Query<&ClientEntity>,
    query_dropped_items: Query<(&ClientEntity, &Position), With<ItemDrop>>,
    query_team: Query<(&ClientEntity, &Team)>,
    query_skill_target: Query<SkillTargetQuery>,
    mut chatbox_events: EventWriter<ChatboxEvent>,
    game_connection: Option<Res<GameConnection>>,
    game_data: Res<GameData>,
    mut selected_target: ResMut<SelectedTarget>,
    (
        PlayerCommandUi {
            mut windows,
            mut trades,
            mut refine_requests,
            mut artisan_requests,
        },
        zone,
        dungeon_layout,
    ): (
        PlayerCommandUi,
        Option<Res<CurrentZone>>,
        Option<Res<ActiveDungeonLayout>>,
    ),
    mut commands: Commands,
    mut controls: ResMut<RoseBrowserInput>,
    rapier_context: Res<RapierContext>,
    mut gizmos: Gizmos,
) {
    let Ok(mut player) = query_player.get_single_mut() else {
        controls.ground.cancel();
        return;
    };
    let is_dead = player.command.is_some_and(Command::is_die);
    let is_using_skill = player.command.and_then(Command::get_skill_id).is_some()
        || player
            .next_command
            .and_then(|next| next.as_ref())
            .and_then(Command::get_skill_id)
            .is_some();
    let attack_targets = AttackTargets {
        player: player.entity,
        team: player.team,
        clan: player.clan_membership,
        party: player.party_info,
        pvp_zone: zone
            .as_deref()
            .is_some_and(|zone| game_data.pvp_zones.contains(&zone.id)),
    };
    let target_is_hostile = |target: &SkillTargetQueryItem<'_, '_>| {
        attack_targets.permits(
            target.entity,
            target.client_entity,
            target.team,
            target.clan,
        )
    };
    let send_attack = |entity| {
        if let (Ok(target), Some(connection)) = (query_skill_target.get(entity), &game_connection) {
            if target.is_alive() && target_is_hostile(&target) {
                connection
                    .client_message_tx
                    .send(ClientMessage::Attack {
                        target_entity_id: target.client_entity.id,
                    })
                    .ok();
            }
        }
    };
    let mut armed_this_update = false;

    for event in player_command_events.iter() {
        let mut event = event.clone();

        if let PlayerCommandEvent::UseHotbar(page, index) = event {
            if let Some(hotbar_slot) = player
                .hotbar
                .pages
                .get(page)
                .and_then(|page| page.get(index))
                .and_then(|slot| slot.as_ref())
            {
                match hotbar_slot {
                    HotbarSlot::Skill(skill_slot) => {
                        event = PlayerCommandEvent::UseSkill(*skill_slot);
                    }
                    HotbarSlot::Inventory(item_slot) => {
                        event = PlayerCommandEvent::UseItem(*item_slot);
                    }
                    unimplemented => {
                        log::warn!("Unimplemented use hotbar slot {:?}", unimplemented);
                    }
                }
            }
        }

        match event {
            PlayerCommandEvent::UseSkill(skill_slot) => {
                if let Some(skill_data) = player
                    .skill_list
                    .get_skill(skill_slot)
                    .and_then(|skill_id| game_data.skills.get_skill(skill_id))
                {
                    if !can_activate_skill(skill_data) {
                        continue;
                    }
                    if skill_data.skill_type == SkillType::CreateWindow {
                        controls.ground.cancel();
                        if supports_refining_skill(skill_data) {
                            refine_requests.send(RefineRequest::Skill(skill_slot));
                        } else {
                            artisan_requests.send(ArtisanRequest::Skill(skill_slot));
                        }
                        continue;
                    }
                    if skill_data.skill_type == SkillType::BasicAction
                        && skill_data.basic_command == Some(SkillBasicCommand::PrivateStore)
                    {
                        controls.ground.cancel();
                        windows.personal_store_setup_open = true;
                        continue;
                    }
                    let on_cooldown = has_skill_cooldown(&player.cooldowns, skill_data);
                    if skill_data.skill_type == SkillType::AreaTarget {
                        if !controls.ground.can_arm(player.entity) || is_dead {
                            continue;
                        }
                        if is_using_skill {
                            chatbox_events
                                .send(ChatboxEvent::System("Skill is being casted".into()));
                            continue;
                        }
                        if on_cooldown {
                            continue;
                        }
                    } else {
                        if on_cooldown || player.cooldowns.has_global_cooldown() {
                            chatbox_events.send(ChatboxEvent::System("Waiting...".to_string()));
                            continue;
                        }
                        controls.ground.cancel();
                        player
                            .cooldowns
                            .set_global_cooldown(Duration::from_millis(250));
                    }

                    match skill_data.skill_type {
                        SkillType::AreaTarget => {
                            controls.ground.arm(
                                skill_slot,
                                skill_data.id,
                                skill_data.scope,
                                player.position.position,
                            );
                            armed_this_update = true;
                        }
                        SkillType::BasicAction => match &skill_data.basic_command {
                            Some(SkillBasicCommand::Sit) => {
                                if let Some(game_connection) = game_connection.as_ref() {
                                    game_connection
                                        .client_message_tx
                                        .send(ClientMessage::SitToggle)
                                        .ok();
                                }
                            }
                            Some(SkillBasicCommand::PickupItem) => {
                                let mut nearest_item_drop = None;

                                for (item_client_entity, item_position) in
                                    query_dropped_items.iter()
                                {
                                    let distance = item_position
                                        .position
                                        .xy()
                                        .distance_squared(player.position.xy());

                                    if nearest_item_drop
                                        .as_ref()
                                        .map_or(true, |(nearest_distance, _, _)| {
                                            distance < *nearest_distance
                                        })
                                    {
                                        nearest_item_drop =
                                            Some((distance, item_position, item_client_entity.id));
                                    }
                                }

                                if let Some((_, target_position, target_entity_id)) =
                                    nearest_item_drop
                                {
                                    if let Some(game_connection) = game_connection.as_ref() {
                                        game_connection
                                            .client_message_tx
                                            .send(ClientMessage::Move {
                                                target_entity_id: Some(target_entity_id),
                                                x: target_position.x,
                                                y: target_position.y,
                                                z: target_position.z as u16,
                                            })
                                            .ok();
                                    }
                                }
                            }
                            Some(SkillBasicCommand::Attack) => {
                                if let Some(entity) = selected_target.selected {
                                    send_attack(entity);
                                }
                            }
                            Some(SkillBasicCommand::Jump) | Some(SkillBasicCommand::AirJump) => {
                                if let Some(action_motion_id) = skill_data.action_motion_id {
                                    if let Some(game_connection) = game_connection.as_ref() {
                                        game_connection
                                            .client_message_tx
                                            .send(ClientMessage::UseEmote {
                                                motion_id: action_motion_id,
                                                is_stop: true,
                                            })
                                            .ok();
                                    }
                                }
                            }
                            Some(SkillBasicCommand::PartyInvite) => {
                                if let Some(selected_target_entity) = selected_target.selected {
                                    if let Ok((target_client_entity, target_team)) =
                                        query_team.get(selected_target_entity)
                                    {
                                        if target_team.id == player.team.id {
                                            if let Some(game_connection) = game_connection.as_ref()
                                            {
                                                let message = if player.party_info.is_none() {
                                                    ClientMessage::PartyCreate {
                                                        invited_entity_id: target_client_entity.id,
                                                    }
                                                } else {
                                                    ClientMessage::PartyInvite {
                                                        invited_entity_id: target_client_entity.id,
                                                    }
                                                };

                                                game_connection
                                                    .client_message_tx
                                                    .send(message)
                                                    .ok();
                                            }
                                        }
                                    }
                                }
                            }
                            Some(SkillBasicCommand::DriveVehicle) => {
                                if let Some(game_connection) = game_connection.as_ref() {
                                    game_connection
                                        .client_message_tx
                                        .send(ClientMessage::DriveToggle)
                                        .ok();
                                }
                            }
                            Some(SkillBasicCommand::SelfTarget) => {
                                selected_target.selected = Some(player.entity);
                            }
                            Some(
                                action @ (SkillBasicCommand::AddFriend | SkillBasicCommand::Trade),
                            ) => {
                                let other = selected_target
                                    .selected
                                    .and_then(|entity| query_skill_target.get(entity).ok())
                                    .filter(|target| {
                                        target.entity != player.entity
                                            && matches!(
                                                target.client_entity.entity_type,
                                                ClientEntityType::Character
                                            )
                                    });
                                if let Some(other) = other {
                                    if *action == SkillBasicCommand::Trade {
                                        trades.send(TradeRequestEvent::new(other.entity));
                                    } else if let (Some(connection), Some(character)) =
                                        (&game_connection, other.character_info)
                                    {
                                        connection
                                            .client_message_tx
                                            .send(ClientMessage::FriendRequest {
                                                target_name: character.name.clone(),
                                            })
                                            .ok();
                                    }
                                } else {
                                    chatbox_events.send(ChatboxEvent::System(
                                        "Select another player first.".into(),
                                    ));
                                }
                            }
                            Some(unimplemented) => {
                                log::warn!(
                                    "Unimplemented skill basic command type: {:?}",
                                    unimplemented
                                );
                            }
                            None => {}
                        },

                        SkillType::Emote => {
                            if let Some(motion_id) = skill_data.action_motion_id {
                                if let Some(game_connection) = game_connection.as_ref() {
                                    game_connection
                                        .client_message_tx
                                        .send(ClientMessage::UseEmote {
                                            motion_id,
                                            is_stop: true,
                                        })
                                        .ok();
                                }
                            }
                        }

                        SkillType::CreateWindow => {}

                        SkillType::SelfBoundDuration
                        | SkillType::SelfBound
                        | SkillType::SelfStateDuration
                        | SkillType::SummonPet
                        | SkillType::SelfDamage => {
                            if let Some(game_connection) = game_connection.as_ref() {
                                game_connection
                                    .client_message_tx
                                    .send(ClientMessage::CastSkillSelf { skill_slot })
                                    .ok();
                            }
                        }

                        SkillType::EnforceWeapon
                        | SkillType::Immediate
                        | SkillType::TargetBound
                        | SkillType::TargetBoundDuration
                        | SkillType::TargetStateDuration
                        | SkillType::SelfAndTarget
                        | SkillType::Resurrection
                        | SkillType::EnforceBullet
                        | SkillType::FireBullet => {
                            let target_entity_id = {
                                if let Ok(target) = query_skill_target
                                    .get(selected_target.selected.unwrap_or(player.entity))
                                {
                                    let target_is_alive = target.is_alive();
                                    let target_is_caster = target.entity == player.entity;
                                    let target_is_valid = match skill_data.target_filter {
                                        SkillTargetFilter::OnlySelf => {
                                            target_is_alive && target_is_caster
                                        }
                                        SkillTargetFilter::Group => {
                                            target_is_alive
                                                && (target_is_caster
                                                    || player.party_info.map_or(
                                                        false,
                                                        |party_info| {
                                                            party_info.contains_member(
                                                                target.client_entity.id,
                                                            )
                                                        },
                                                    ))
                                        }
                                        SkillTargetFilter::Guild => {
                                            target_is_alive
                                                && (target_is_caster
                                                    || target.character_info.map_or(
                                                        false,
                                                        |character_info| {
                                                            player.clan.map_or(false, |clan| {
                                                                clan.find_member(
                                                                    &character_info.name,
                                                                )
                                                                .is_some()
                                                            })
                                                        },
                                                    ))
                                        }
                                        SkillTargetFilter::Allied => {
                                            target_is_alive && target.team.id == player.team.id
                                        }
                                        SkillTargetFilter::Monster => {
                                            target_is_alive
                                                && matches!(
                                                    target.client_entity.entity_type,
                                                    ClientEntityType::Monster
                                                )
                                        }
                                        SkillTargetFilter::Enemy => {
                                            target_is_alive && target_is_hostile(&target)
                                        }
                                        SkillTargetFilter::EnemyCharacter => {
                                            target_is_alive
                                                && target.client_entity.entity_type
                                                    == ClientEntityType::Character
                                                && target_is_hostile(&target)
                                        }
                                        SkillTargetFilter::Character => {
                                            target_is_alive
                                                && matches!(
                                                    target.client_entity.entity_type,
                                                    ClientEntityType::Character
                                                )
                                        }
                                        SkillTargetFilter::CharacterOrMonster => {
                                            target_is_alive
                                                && matches!(
                                                    target.client_entity.entity_type,
                                                    ClientEntityType::Character
                                                        | ClientEntityType::Monster
                                                )
                                        }
                                        SkillTargetFilter::DeadAlliedCharacter => {
                                            !target_is_alive
                                                && target.team.id == player.team.id
                                                && matches!(
                                                    target.client_entity.entity_type,
                                                    ClientEntityType::Character
                                                )
                                        }
                                        SkillTargetFilter::EnemyMonster => {
                                            target_is_alive
                                                && target.team.id != player.team.id
                                                && matches!(
                                                    target.client_entity.entity_type,
                                                    ClientEntityType::Monster
                                                )
                                        }
                                    };

                                    if target_is_valid {
                                        Some(target.client_entity.id)
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                }
                            };

                            if let Some(target_entity_id) = target_entity_id {
                                if let Some(game_connection) = game_connection.as_ref() {
                                    game_connection
                                        .client_message_tx
                                        .send(ClientMessage::CastSkillTargetEntity {
                                            skill_slot,
                                            target_entity_id,
                                        })
                                        .ok();
                                }
                            } else {
                                chatbox_events
                                    .send(ChatboxEvent::System("Invalid target".to_string()));
                                continue;
                            }
                        }

                        SkillType::Passive => {} // Do nothing for passive skills
                        SkillType::Warp => {} // Warp skill is only used on items, so we should never hit it here
                    }
                }
            }
            PlayerCommandEvent::ConfirmGroundTarget => {
                // Mouse ran before this dispatcher; its click must not confirm a re-arm
                // requested by an earlier event in the same update.
                if controls.pointer_blocked || armed_this_update {
                    continue;
                }
                let Some((skill_slot, skill_id, position)) = controls.ground.confirm() else {
                    continue;
                };
                if is_dead {
                    continue;
                }
                let Some(skill_data) = player
                    .skill_list
                    .get_skill(skill_slot)
                    .filter(|&learned| learned == skill_id)
                    .and_then(|id| game_data.skills.get_skill(id))
                else {
                    continue;
                };
                if is_using_skill {
                    chatbox_events.send(ChatboxEvent::System("Skill is being casted".into()));
                    continue;
                }
                if has_skill_cooldown(&player.cooldowns, skill_data) {
                    continue;
                }
                if let Some(game_connection) = game_connection.as_ref() {
                    // The server dismounts, moves into range and validates the cast.
                    game_connection
                        .client_message_tx
                        .send(ClientMessage::CastSkillTargetPosition {
                            skill_slot,
                            position,
                        })
                        .ok();
                }
            }
            PlayerCommandEvent::UseItem(item_slot) => {
                if let Some(item) = player.inventory.get_item(item_slot) {
                    if item.get_item_type() == ItemType::Consumable {
                        let consumable_item_data =
                            game_data.items.get_consumable_item(item.get_item_number());
                        let mut use_item_target = None;

                        if let Some(consumable_item_data) = consumable_item_data {
                            if consumable_item_data.item_data.class == ItemClass::BlankScroll {
                                if matches!(item_slot, ItemSlot::Inventory(..)) {
                                    artisan_requests.send(ArtisanRequest::BlankScroll(item_slot));
                                }
                                continue;
                            }

                            let cooldown_group = ConsumableCooldownGroup::from_item(
                                &item.get_item_reference(),
                                &game_data,
                            );
                            let cooldown_duration = match cooldown_group {
                                Some(ConsumableCooldownGroup::MagicItem) => {
                                    Some(Duration::from_millis(3000))
                                }
                                Some(_) => Some(Duration::from_millis(500)),
                                None => todo!(),
                            };

                            // TODO: If item is a repair item, we need to handle this client side
                            if matches!(consumable_item_data.item_data.class, ItemClass::RepairTool)
                            {
                                log::info!("TODO: Implement using ItemClass::RepairTool");
                                continue;
                            }

                            if matches!(
                                consumable_item_data.item_data.class,
                                ItemClass::QuestScroll
                            ) {
                                // TODO: This should open a dialog
                                log::info!("TODO: Implement using ItemClass::QuestScroll");
                                continue;
                            }

                            // Check if item is on cooldown
                            if cooldown_group
                                .and_then(|cooldown_group| {
                                    player
                                        .cooldowns
                                        .get_consumable_cooldown_percent(cooldown_group)
                                })
                                .is_some()
                            {
                                chatbox_events.send(ChatboxEvent::System("Waiting...".to_string()));
                                continue;
                            }

                            // Check if consumable requires a target
                            if matches!(consumable_item_data.item_data.class, ItemClass::MagicItem)
                            {
                                if let Some(skill_data) = consumable_item_data
                                    .use_skill_id
                                    .and_then(|skill_id| game_data.skills.get_skill(skill_id))
                                {
                                    if matches!(
                                        skill_data.skill_type,
                                        SkillType::FireBullet
                                            | SkillType::TargetBoundDuration
                                            | SkillType::TargetBound
                                            | SkillType::TargetStateDuration
                                    ) {
                                        if let Some((target_client_entity, _)) =
                                            selected_target.selected.and_then(|target_entity| {
                                                query_team.get(target_entity).ok()
                                            })
                                        {
                                            // TODO: Check target team
                                            use_item_target = Some(target_client_entity.id);
                                        } else {
                                            chatbox_events.send(ChatboxEvent::System(
                                                "Invalid target".to_string(),
                                            ));
                                            continue;
                                        }
                                    }
                                }
                            }

                            if let (Some(cooldown_group), Some(cooldown_duration)) =
                                (cooldown_group, cooldown_duration)
                            {
                                player
                                    .cooldowns
                                    .set_consumable_cooldown(cooldown_group, cooldown_duration);
                            }

                            if let Some(game_connection) = game_connection.as_ref() {
                                game_connection
                                    .client_message_tx
                                    .send(ClientMessage::UseItem {
                                        item_slot,
                                        target_entity_id: use_item_target,
                                    })
                                    .ok();
                            }
                        }
                    } else if item.get_item_type().is_equipment_item() {
                        // TODO: Equip item
                    }
                }
            }
            PlayerCommandEvent::EquipAmmo(item_slot) => {
                if let Some(item) = player.inventory.get_item(item_slot) {
                    let ammo_index = if let Some(item_data) =
                        game_data.items.get_base_item(item.get_item_reference())
                    {
                        match item_data.class {
                            ItemClass::Arrow => Some(AmmoIndex::Arrow),
                            ItemClass::Bullet => Some(AmmoIndex::Bullet),
                            ItemClass::Shell => Some(AmmoIndex::Throw),
                            _ => None,
                        }
                    } else {
                        None
                    };

                    if let Some(ammo_index) = ammo_index {
                        if let Some(game_connection) = game_connection.as_ref() {
                            game_connection
                                .client_message_tx
                                .send(ClientMessage::ChangeAmmo {
                                    ammo_index,
                                    item_slot: Some(item_slot),
                                })
                                .ok();
                        }
                    }
                }
            }
            PlayerCommandEvent::EquipEquipment(item_slot) => {
                if let Some(item) = player.inventory.get_item(item_slot) {
                    let equipment_index = match item.get_item_type() {
                        ItemType::Face => Some(EquipmentIndex::Face),
                        ItemType::Head => Some(EquipmentIndex::Head),
                        ItemType::Body => Some(EquipmentIndex::Body),
                        ItemType::Hands => Some(EquipmentIndex::Hands),
                        ItemType::Feet => Some(EquipmentIndex::Feet),
                        ItemType::Back => Some(EquipmentIndex::Back),
                        ItemType::Jewellery => {
                            if let Some(jewellery_item) =
                                game_data.items.get_jewellery_item(item.get_item_number())
                            {
                                match jewellery_item.item_data.class {
                                    ItemClass::Ring => Some(EquipmentIndex::Ring),
                                    ItemClass::Necklace => Some(EquipmentIndex::Necklace),
                                    ItemClass::Earring => Some(EquipmentIndex::Earring),
                                    _ => None,
                                }
                            } else {
                                None
                            }
                        }
                        ItemType::Weapon => Some(EquipmentIndex::Weapon),
                        ItemType::SubWeapon => Some(EquipmentIndex::SubWeapon),
                        _ => None,
                    };

                    if let Some(equipment_index) = equipment_index {
                        if let Some(game_connection) = game_connection.as_ref() {
                            game_connection
                                .client_message_tx
                                .send(ClientMessage::ChangeEquipment {
                                    equipment_index,
                                    item_slot: Some(item_slot),
                                })
                                .ok();
                        }
                    }
                }
            }
            PlayerCommandEvent::EquipVehicle(item_slot) => {
                if let Some(item) = player.inventory.get_item(item_slot) {
                    let vehicle_part_index = if let Some(item_data) =
                        game_data.items.get_base_item(item.get_item_reference())
                    {
                        match item_data.class {
                            ItemClass::CartBody | ItemClass::CastleGearBody => {
                                Some(VehiclePartIndex::Body)
                            }
                            ItemClass::CartEngine | ItemClass::CastleGearEngine => {
                                Some(VehiclePartIndex::Engine)
                            }
                            ItemClass::CartWheels | ItemClass::CastleGearLeg => {
                                Some(VehiclePartIndex::Leg)
                            }
                            ItemClass::CartAccessory | ItemClass::CastleGearWeapon => {
                                Some(VehiclePartIndex::Arms)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };

                    if let Some(vehicle_part_index) = vehicle_part_index {
                        if let Some(game_connection) = game_connection.as_ref() {
                            game_connection
                                .client_message_tx
                                .send(ClientMessage::ChangeVehiclePart {
                                    vehicle_part_index,
                                    item_slot: Some(item_slot),
                                })
                                .ok();
                        }
                    }
                }
            }
            PlayerCommandEvent::UnequipAmmo(ammo_index) => {
                if let Some(game_connection) = game_connection.as_ref() {
                    game_connection
                        .client_message_tx
                        .send(ClientMessage::ChangeAmmo {
                            ammo_index,
                            item_slot: None,
                        })
                        .ok();
                }
            }
            PlayerCommandEvent::UnequipEquipment(equipment_index) => {
                if let Some(game_connection) = game_connection.as_ref() {
                    game_connection
                        .client_message_tx
                        .send(ClientMessage::ChangeEquipment {
                            equipment_index,
                            item_slot: None,
                        })
                        .ok();
                }
            }
            PlayerCommandEvent::UnequipVehicle(vehicle_part_index) => {
                if let Some(game_connection) = game_connection.as_ref() {
                    game_connection
                        .client_message_tx
                        .send(ClientMessage::ChangeVehiclePart {
                            vehicle_part_index,
                            item_slot: None,
                        })
                        .ok();
                }
            }
            PlayerCommandEvent::DropItem(item_slot) => {
                if let Some(item) = player.inventory.get_item(item_slot) {
                    // TODO: if item.get_quantity() > 1, show number input dialog for quantity
                    if let Some(game_connection) = game_connection.as_ref() {
                        game_connection
                            .client_message_tx
                            .send(ClientMessage::DropItem {
                                item_slot,
                                quantity: item.get_quantity() as usize,
                            })
                            .ok();
                    }
                }
            }
            PlayerCommandEvent::DropMoney(quantity) => {
                if let Some(game_connection) = game_connection.as_ref() {
                    game_connection
                        .client_message_tx
                        .send(ClientMessage::DropMoney { quantity })
                        .ok();
                }
            }
            PlayerCommandEvent::Attack(entity) => send_attack(entity),
            PlayerCommandEvent::Move(position, target_entity) => {
                let target_entity_id = target_entity
                    .and_then(|target_entity| query_client_entity.get(target_entity).ok())
                    .map(|target_client_entity| target_client_entity.id);

                if let Some(game_connection) = game_connection.as_ref() {
                    let destination = if let (Some(zone), Some(layout), None) =
                        (&zone, &dungeon_layout, target_entity_id)
                    {
                        layout.clamp_move(
                            zone.id,
                            player.position.position.xy(),
                            position.position.xy(),
                        )
                    } else {
                        position.position.xy()
                    };
                    game_connection
                        .client_message_tx
                        .send(ClientMessage::Move {
                            target_entity_id,
                            x: destination.x,
                            y: destination.y,
                            z: position.z as u16,
                        })
                        .ok();
                }
            }
            PlayerCommandEvent::SetHotbar(page, page_index, hotbar_slot) => {
                if let Some(hotbar_page) = player.hotbar.pages.get_mut(page) {
                    if let Some(hotbar_page_slot) = hotbar_page.get_mut(page_index) {
                        *hotbar_page_slot = hotbar_slot.clone();
                    }
                }

                if let Some(game_connection) = game_connection.as_ref() {
                    game_connection
                        .client_message_tx
                        .send(ClientMessage::SetHotbarSlot {
                            slot_index: page * player.hotbar.pages[0].len() + page_index,
                            slot: hotbar_slot,
                        })
                        .ok();
                }
            }
            PlayerCommandEvent::BankDepositItem(item_slot) => {
                if let Some(item) = player.inventory.get_item(item_slot) {
                    // TODO: if item.get_quantity() > 1, show number input dialog for quantity
                    if let Some(game_connection) = game_connection.as_ref() {
                        game_connection
                            .client_message_tx
                            .send(ClientMessage::BankDepositItem {
                                item_slot,
                                item: item.clone(),
                                is_premium: false,
                            })
                            .ok();
                    }
                }
            }
            PlayerCommandEvent::BankWithdrawItem(bank_slot) => {
                if let Some(item) = player
                    .bank
                    .and_then(|bank| bank.slots.get(bank_slot))
                    .and_then(|x| x.as_ref())
                {
                    // TODO: if item.get_quantity() > 1, show number input dialog for quantity
                    if let Some(game_connection) = game_connection.as_ref() {
                        game_connection
                            .client_message_tx
                            .send(ClientMessage::BankWithdrawItem {
                                bank_slot,
                                item: item.clone(),
                                is_premium: false,
                            })
                            .ok();
                    }
                }
            }
            PlayerCommandEvent::UseHotbar(_, _) => {} // Handled above
            PlayerCommandEvent::PickupDropItem(item, entity, item_slot) => {
                if let Some(item_data) = game_data.items.get_base_item(item.get_item_reference()) {
                    chatbox_events.send(ChatboxEvent::System(format!(
                        "You have earned {}.",
                        item_data.name
                    )));
                }

                commands.add(move |world: &mut World| {
                    let mut player = world.entity_mut(entity);
                    if let Some(mut inventory) = player.get_mut::<Inventory>() {
                        if let Some(inventory_slot) = inventory.get_item_slot_mut(item_slot) {
                            *inventory_slot = Some(item);
                        }
                    }
                });
            }
            PlayerCommandEvent::PickupDropMoney(money, entity) => {
                chatbox_events.send(ChatboxEvent::System(format!(
                    "You have earned {} Zuly.",
                    money.0
                )));

                commands.add(move |world: &mut World| {
                    let mut player = world.entity_mut(entity);
                    if let Some(mut inventory) = player.get_mut::<Inventory>() {
                        inventory.try_add_money(money).ok();
                    }
                });
            }
        }
    }
    controls.ground.draw(&rapier_context, &mut gizmos);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the extracted assets under rosebrowser/client/data"]
    fn ground_targeting_hotbar_click_sends_only_the_position_cast() -> anyhow::Result<()> {
        use bevy::{
            asset::AssetPlugin,
            gizmos::GizmoPlugin,
            prelude::{
                AddAsset, App, Camera3dBundle, Image, Input, IntoSystemConfigs, KeyCode, Mesh,
                MinimalPlugins, MouseButton, PreUpdate, Transform, TransformPlugin, Update, Vec2,
                Vec3,
            },
            render::{
                camera::{camera_system, ManualTextureViews, Projection},
                render_resource::Shader,
            },
            scene::ScenePlugin,
            window::{PrimaryWindow, Window, WindowCreated, WindowResized, WindowResolution},
        };
        use bevy_egui::{EguiContext, EguiUserTextures};
        use bevy_rapier3d::prelude::{Collider, CollisionGroups, NoUserData, RapierPhysicsPlugin};
        use rose_data::SkillId;
        use rose_file_readers::{HostFilesystemDevice, VirtualFilesystem};
        use rose_game_common::components::{MoveMode, SkillPage};
        use rose_network_common::Packet;
        use rose_network_irose::game_client_packets::PacketClientCastSkillTargetPosition;

        use crate::{
            components::{ClientEntityId, COLLISION_FILTER_CLICKABLE, COLLISION_GROUP_NPC},
            events::MoveDestinationEffectEvent,
            resources::UiRequestedCursor,
            systems::{
                game_mouse_input_system,
                rosebrowser_controls::{rosebrowser_controls_system, rosebrowser_wasd_system},
            },
            ui::{UiStateDragAndDrop, UiStateWindows},
            Config, FilesystemConfig,
        };

        fn begin_egui_frame(mut context: Query<&mut EguiContext>) {
            context
                .single_mut()
                .get_mut()
                .begin_frame(Default::default());
        }

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let vfs = VirtualFilesystem::new(vec![Box::new(HostFilesystemDevice::new(
            root.join("rosebrowser/client/data"),
        ))]);
        let data = crate::load_game_data_irose(
            &FilesystemConfig {
                shared_catalogs: root.join("rose-offline/rose-data-json/content"),
                client_catalogs: root.join("rosebrowser/content"),
                ..Default::default()
            },
            &vfs,
        )?;
        let skill_id = SkillId::new(1091).unwrap();
        let skill = data.skills.get_skill(skill_id).unwrap();
        let cooldown = skill.cooldown;
        assert_eq!(skill.skill_type, SkillType::AreaTarget);
        let mut skills = SkillList {
            pages: vec![SkillPage::new(skill.page, 30)],
        };
        let (slot, _) = skills.add_skill(skill).unwrap();
        let mut hotbar = Hotbar::default();
        hotbar.set_slot(0, Some(HotbarSlot::Skill(slot))).unwrap();

        let mut config = Config::default();
        config.interface.wasd_movement = true;
        config.interface.click_to_move = false;
        let mut app = App::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            TransformPlugin,
            ScenePlugin,
        ))
        .add_asset::<Image>()
        .add_asset::<Mesh>()
        .add_asset::<Shader>()
        .add_plugins((GizmoPlugin, RapierPhysicsPlugin::<NoUserData>::default()))
        .add_event::<WindowCreated>()
        .add_event::<WindowResized>()
        .add_event::<ChatboxEvent>()
        .add_event::<PlayerCommandEvent>()
        .add_event::<TradeRequestEvent>()
        .add_event::<RefineRequest>()
        .add_event::<ArtisanRequest>()
        .add_event::<MoveDestinationEffectEvent>()
        .init_resource::<ManualTextureViews>()
        .init_resource::<Input<KeyCode>>()
        .init_resource::<Input<MouseButton>>()
        .init_resource::<EguiUserTextures>()
        .init_resource::<RoseBrowserInput>()
        .init_resource::<SelectedTarget>()
        .init_resource::<UiRequestedCursor>()
        .init_resource::<UiStateWindows>()
        .init_resource::<UiStateDragAndDrop>()
        .insert_resource(data)
        .insert_resource(config)
        .insert_resource(GameConnection {
            client_message_tx: tx,
            server_message_rx: crossbeam_channel::unbounded().1,
        })
        .add_systems(PreUpdate, (camera_system::<Projection>, begin_egui_frame))
        .add_systems(
            Update,
            (
                rosebrowser_controls_system,
                game_mouse_input_system,
                rosebrowser_wasd_system,
                player_command_system,
            )
                .chain(),
        );

        let mut context = EguiContext::default();
        let ctx = context.get_mut().clone();
        let mut window = Window {
            focused: true,
            resolution: WindowResolution::new(800.0, 600.0),
            ..Default::default()
        };
        window.set_cursor_position(Some(Vec2::new(400.0, 300.0)));
        app.world.spawn((window, PrimaryWindow, context));
        let feet = Vec3::new(4.0, 0.0, -7.0);
        app.world.spawn(Camera3dBundle {
            transform: Transform::from_xyz(4.0, 4.0, 0.0).looking_at(feet + Vec3::Y, Vec3::Y),
            ..Default::default()
        });
        app.world.spawn((
            ClientEntity::new(ClientEntityId(2), ClientEntityType::Monster),
            Team::default_monster(),
            Position::new(Vec3::new(400.0, 700.0, 0.0)),
            Transform::from_translation(feet + Vec3::Y),
            bevy::prelude::GlobalTransform::default(),
            Collider::cuboid(0.5, 1.0, 0.5),
            CollisionGroups::new(COLLISION_GROUP_NPC, COLLISION_FILTER_CLICKABLE),
        ));
        let player = app
            .world
            .spawn((
                PlayerCharacter,
                ClientEntity::new(ClientEntityId(1), ClientEntityType::Character),
                Command::Stop,
                Position::new(Vec3::ZERO),
                Team::default_character(),
                MoveMode::Walk,
                Inventory::default(),
                Cooldowns::default(),
                hotbar,
                skills,
            ))
            .id();
        app.world.resource_mut::<SelectedTarget>().selected = Some(player);
        let frame = |app: &mut App| {
            app.update();
            let _ = ctx.end_frame();
        };
        let click = |app: &mut App| {
            let mut mouse = app.world.resource_mut::<Input<MouseButton>>();
            mouse.reset_all();
            mouse.press(MouseButton::Left);
        };
        frame(&mut app);

        app.world.send_event(PlayerCommandEvent::UseHotbar(0, 0));
        frame(&mut app);
        assert!(app.world.resource::<RoseBrowserInput>().ground.is_active());
        assert!(!app
            .world
            .get::<Cooldowns>(player)
            .unwrap()
            .has_global_cooldown());
        assert!(rx.try_recv().is_err(), "arming must not send a packet");

        app.world.resource_mut::<Input<KeyCode>>().press(KeyCode::W);
        frame(&mut app);
        assert!(matches!(rx.try_recv()?, ClientMessage::Move { .. }));
        let mut keyboard = app.world.resource_mut::<Input<KeyCode>>();
        keyboard.release(KeyCode::W);
        keyboard.press(KeyCode::ControlLeft);
        click(&mut app);
        frame(&mut app);

        let ClientMessage::CastSkillTargetPosition {
            skill_slot,
            position,
        } = rx.try_recv()?
        else {
            anyhow::bail!("expected a position cast, not a move, attack or entity cast");
        };
        assert_eq!(
            position,
            Vec2::new(400.0, 700.0),
            "use the actor's feet in cm"
        );
        let packet = Packet::from(&PacketClientCastSkillTargetPosition {
            skill_slot,
            position,
        });
        assert_eq!(packet.command, 0x7b4);
        assert_eq!(packet.data.len(), 9);
        assert_eq!((skill_slot.0, skill_slot.1), (slot.0, slot.1));
        assert_eq!(
            app.world.resource::<SelectedTarget>().selected,
            Some(player)
        );
        assert!(!app.world.resource::<RoseBrowserInput>().ground.is_active());
        assert!(
            rx.try_recv().is_err(),
            "the click must not send a WASD stop or a second cast"
        );

        let active = |app: &App| app.world.resource::<RoseBrowserInput>().ground.is_active();
        app.world.resource_mut::<Input<KeyCode>>().reset_all();
        app.world.resource_mut::<Input<MouseButton>>().reset_all();
        app.world.send_event(PlayerCommandEvent::UseSkill(slot));
        frame(&mut app);
        assert!(active(&app));

        app.world.send_event(PlayerCommandEvent::UseHotbar(0, 0));
        click(&mut app);
        frame(&mut app);
        assert!(
            active(&app),
            "a click cannot confirm a replacement aim in the same update"
        );
        assert!(rx.try_recv().is_err());

        let mut cooldowns = app.world.get_mut::<Cooldowns>(player).unwrap();
        match cooldown {
            SkillCooldown::Skill { duration } => cooldowns.set_skill_cooldown(skill_id, duration),
            SkillCooldown::Group { group, duration } => {
                cooldowns.set_skill_group_cooldown(group.get(), duration)
            }
        }
        click(&mut app);
        frame(&mut app);
        assert!(!active(&app));
        assert!(
            rx.try_recv().is_err(),
            "respect a known cooldown at confirmation"
        );
        Ok(())
    }
}
