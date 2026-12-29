use std::time::Duration;

use arrayvec::ArrayVec;
use bevy::{
    ecs::event::Events,
    math::{Quat, Vec3},
    prelude::{
        Commands, ComputedVisibility, DespawnRecursiveExt, Entity, EventWriter, GlobalTransform,
        Mut, NextState, Res, ResMut, State, Transform, Visibility, World,
    },
};
use rose_data::{
    AbilityType, EquipmentItem, Item, ItemReference, ItemSlotBehaviour, ItemType, SkillCooldown,
    StatusEffectId, StatusEffectType,
};
use rose_game_common::{
    components::{
        AbilityValues, BasicStatType, BasicStats, CharacterInfo, ClanPoints, DroppedItem,
        EffectivePlayerStats, Equipment, ExperiencePoints, HealthPoints, Hotbar, Inventory,
        ItemDrop, ItemSlot, Level, ManaPoints, Money, MoveMode, MoveSpeed, Npc, QuestState,
        SkillList, Stamina, StatPoints, StatusEffects, StatusEffectsRegen,
    },
    messages::{
        dungeon::DungeonServerMessage,
        server::{
            ClanCreateError, LearnSkillError, LevelUpSkillError, PartyMemberInfo,
            PartyMemberInfoOffline, PersonalStoreTransactionStatus, PickupItemDropError,
            ServerMessage, SpawnCommandState,
        },
        PartyItemSharing, PartyXpSharing,
    },
};
use rose_network_common::ConnectionError;

use crate::{
    bundles::{ability_values_add_value_exclusive, ability_values_set_value_exclusive},
    components::{
        Bank, ChatBubble, Clan, ClanMember, ClanMembership, ClientEntity, ClientEntityName,
        ClientEntityType, CollisionHeightOnly, CollisionPlayer, Command, CommandCastSkillTarget,
        Cooldowns, Dead, DetachedWeaponTarget, FacingDirection, NextCommand, PartyInfo, PartyOwner,
        PassiveRecoveryTime, PendingDamage, PendingDamageList, PendingSkillEffect,
        PendingSkillEffectList, PendingSkillTarget, PendingSkillTargetList, PersonalStore,
        PlayerCharacter, Position, StaffBadge, VisibleStatusEffects,
    },
    events::{
        BankEvent, ChatboxEvent, ClientEntityEvent, GameConnectionEvent, LoadZoneEvent,
        MessageBoxEvent, PartyEvent, PersonalStoreEvent, PlayerCommandEvent, QuestTriggerEvent,
        UseItemEvent,
    },
    resources::{
        Account, AppState, ClientEntityList, GameConnection, GameData, WorldRates, WorldTime,
    },
    rosebrowser_features::{
        self,
        achievement_titles::{
            self, EquippedTitleIds, TitleBonuses, TitleCatalog, TitleGoal, TitleSession,
        },
        RoseBrowserEvent,
    },
};

use super::pending_skill_effect_system::{apply_received_skill_effect, apply_received_status};

fn to_next_command(
    command_state: &SpawnCommandState,
    client_entity_list: &ClientEntityList,
) -> NextCommand {
    match *command_state {
        SpawnCommandState::Move {
            target_position,
            target_entity_id,
        } => NextCommand::with_move(
            target_position,
            target_entity_id.and_then(|id| client_entity_list.get(id)),
            None,
        ),
        SpawnCommandState::RunAway { target_position } => {
            NextCommand::with_move(target_position, None, Some(MoveMode::Run))
        }
        SpawnCommandState::Attack {
            target_entity_id, ..
        } => {
            if let Some(target_entity) = client_entity_list.get(target_entity_id) {
                NextCommand::with_attack(target_entity)
            } else {
                NextCommand::default()
            }
        }
        SpawnCommandState::Sit => NextCommand::with_sitting(),
        SpawnCommandState::PersonalStore => NextCommand::with_personal_store(),
        SpawnCommandState::Die => NextCommand::with_die(),
        _ => NextCommand::default(),
    }
}

fn update_inventory_and_money(
    world: &mut World,
    player_entity: Entity,
    update_items: Vec<(ItemSlot, Option<Item>)>,
    update_money: Option<Money>,
) {
    let mut player = world.entity_mut(player_entity);

    if let Some(mut inventory) = player.get_mut::<Inventory>() {
        for (item_slot, item) in update_items.iter() {
            if let ItemSlot::Inventory(_, _) = item_slot {
                if let Some(item_slot) = inventory.get_item_slot_mut(*item_slot) {
                    *item_slot = item.clone();
                }
            }
        }

        if let Some(money) = update_money {
            inventory.money = money;
        }
    }

    if let Some(mut equipment) = player.get_mut::<Equipment>() {
        for (item_slot, item) in update_items.iter() {
            match *item_slot {
                ItemSlot::Ammo(ammo_index) => {
                    *equipment.get_ammo_slot_mut(ammo_index) =
                        item.as_ref().and_then(|x| x.as_stackable().cloned())
                }
                ItemSlot::Equipment(equipment_index) => {
                    *equipment.get_equipment_slot_mut(equipment_index) =
                        item.as_ref().and_then(|x| x.as_equipment().cloned())
                }
                ItemSlot::Vehicle(vehicle_part_index) => {
                    *equipment.get_vehicle_slot_mut(vehicle_part_index) =
                        item.as_ref().and_then(|x| x.as_equipment().cloned())
                }
                _ => {}
            }
        }
    }
}

fn queue_local_chat(commands: &mut Commands, chat_entity: Entity, text: String) {
    // The sender may have been spawned earlier in the same receive batch.
    commands.add(move |world: &mut World| {
        let Some(sender) = world.get_entity(chat_entity) else {
            return;
        };
        let Some(name) = sender.get::<ClientEntityName>() else {
            return;
        };
        let name = name.to_string();
        let staff_role = sender.get::<StaffBadge>().map(|badge| badge.0);
        if let Some(bubble) = ChatBubble::new(&text, std::time::Instant::now()) {
            world.entity_mut(chat_entity).insert(bubble);
        }
        world
            .resource_mut::<Events<ChatboxEvent>>()
            .send(ChatboxEvent::Say(name, text, staff_role));
    });
}

fn queue_remove_entity(commands: &mut Commands, entity: Entity) {
    // Damage and spawn commands from the same receive batch are still deferred.
    commands.add(move |world: &mut World| {
        let Some(mut entity) = world.get_entity_mut(entity) else {
            return;
        };
        let is_npc = entity.get::<ClientEntity>().is_some_and(|client_entity| {
            matches!(
                client_entity.entity_type,
                ClientEntityType::Npc | ClientEntityType::Monster
            )
        });
        if is_npc
            && !entity.contains::<Dead>()
            && entity.get::<PendingDamageList>().is_some_and(|pending| {
                pending.iter().any(|damage| {
                    damage.is_delayed_weapon_kill() && damage.attacker != Some(entity.id())
                })
            })
        {
            entity.remove::<ClientEntity>().insert(DetachedWeaponTarget);
            return;
        }
        let death_confirmed = is_npc
            && (entity.contains::<Dead>()
                || entity.get::<NextCommand>().is_some_and(NextCommand::is_die)
                || entity
                    .get::<PendingDamageList>()
                    .is_some_and(PendingDamageList::has_fatal_damage));

        if death_confirmed {
            // Stop routing server updates to this entity, but let command_system
            // start (or finish) its one-shot death motion and emit the death event.
            if let Some(mut health) = entity.get_mut::<HealthPoints>() {
                health.hp = 0;
            }
            entity.insert(Dead).remove::<ClientEntity>();
        } else {
            entity.despawn_recursive();
        }
    });
}

pub fn game_connection_system(
    mut commands: Commands,
    (game_connection, account): (Option<Res<GameConnection>>, Option<Res<Account>>),
    game_data: Res<GameData>,
    app_state_current: Res<State<AppState>>,
    mut app_state_next: ResMut<NextState<AppState>>,
    (mut client_entity_list, title_catalog, mut title_session): (
        ResMut<ClientEntityList>,
        Option<Res<TitleCatalog>>,
        Option<ResMut<TitleSession>>,
    ),
    (mut chatbox_events, mut rosebrowser_events): (
        EventWriter<ChatboxEvent>,
        EventWriter<RoseBrowserEvent>,
    ),
    mut game_connection_events: EventWriter<GameConnectionEvent>,
    mut load_zone_events: EventWriter<LoadZoneEvent>,
    mut use_item_events: EventWriter<UseItemEvent>,
    mut client_entity_events: EventWriter<ClientEntityEvent>,
    mut party_events: EventWriter<PartyEvent>,
    mut personal_store_events: EventWriter<PersonalStoreEvent>,
    mut quest_trigger_events: EventWriter<QuestTriggerEvent>,
    mut message_box_events: EventWriter<MessageBoxEvent>,
    mut player_command_events: EventWriter<PlayerCommandEvent>,
) {
    let Some(game_connection) = game_connection else {
        if let Some(titles) = title_session.as_deref_mut() {
            *titles = TitleSession::default();
        }
        return;
    };

    let result: Result<(), anyhow::Error> = loop {
        match game_connection.server_message_rx.try_recv() {
            Ok(ServerMessage::ConnectionRequestSuccess { .. }) => {
                client_entity_list.clear();
                if let Some(titles) = title_session.as_deref_mut() {
                    *titles = TitleSession::default();
                }
            }
            Ok(ServerMessage::ConnectionRequestError { .. }) =>{
                break Err(ConnectionError::ConnectionLost.into());
            },
            Ok(ServerMessage::CharacterData { data: character_data }) => {
                let status_effects = StatusEffects::default();
                let ability_values = game_data.ability_value_calculator.calculate(
                    &character_data.character_info,
                    &character_data.level,
                    &character_data.equipment,
                    &character_data.basic_stats,
                    &character_data.skill_list,
                    &status_effects,
                );
                let move_mode = MoveMode::Run;
                let move_speed = MoveSpeed::new(ability_values.get_move_speed(&move_mode));

                let mut player = commands.spawn((
                    (
                        PlayerCharacter {},
                        ClientEntityName::new(character_data.character_info.name.clone()),
                        character_data.character_info,
                        character_data.basic_stats,
                        character_data.level,
                        character_data.equipment,
                        character_data.experience_points,
                        character_data.skill_list,
                        character_data.hotbar,
                        character_data.health_points,
                        character_data.mana_points,
                        character_data.stat_points,
                        character_data.skill_points,
                        character_data.union_membership,
                        character_data.stamina,
                    ),
                    (
                        Command::with_stop(),
                        NextCommand::with_stop(),
                        FacingDirection::default(),
                        ability_values,
                        status_effects,
                        StatusEffectsRegen::new(),
                        move_mode,
                        move_speed,
                        Cooldowns::default(),
                        PassiveRecoveryTime::default(),
                        PendingSkillTargetList::default(),
                        PendingDamageList::default(),
                        PendingSkillEffectList::default(),
                        Position::new(character_data.position),
                        VisibleStatusEffects::default(),
                    ),
                    (
                        Transform::from_xyz(
                            character_data.position.x / 100.0,
                            character_data.position.z / 100.0 + 100.0,
                            -character_data.position.y / 100.0,
                        ),
                        GlobalTransform::default(),
                        Visibility::default(),
                        ComputedVisibility::default(),
                    ),
                ));
                if let Some(badge) = account.as_deref().and_then(Account::staff_badge) {
                    player.insert(badge);
                }
                client_entity_list.player_entity = Some(player.id());

                // Emit connected event, character select system will be responsible for
                // starting the load of the next zone once its animations have completed
                game_connection_events.send(GameConnectionEvent::Connected(character_data.zone_id));
                client_entity_list.zone_id = Some(character_data.zone_id);
            }
            Ok(ServerMessage::CharacterDataItems { data }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands
                        .entity(player_entity)
                        .insert((data.inventory, data.equipment));
                }
            }
            Ok(ServerMessage::CharacterDataQuest { quest_state }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.entity(player_entity).insert(*quest_state);
                }
            }
            Ok(ServerMessage::JoinZone { entity_id, experience_points, team, health_points, mana_points, world_ticks, craft_rate, world_price_rate, item_price_rate, town_price_rate }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    let mut entity_commands = commands.entity(player_entity);
                    entity_commands.remove::<EffectivePlayerStats>().insert((
                        ClientEntity::new(entity_id, ClientEntityType::Character),
                        CollisionPlayer,
                        Command::with_stop(),
                        NextCommand::with_stop(),
                        FacingDirection::default(),
                        experience_points,
                        team,
                        health_points,
                        mana_points,
                        // The player entity is reused across zone handoffs.
                        PendingDamageList::default(),
                    ));

                    if health_points.hp > 0 {
                        entity_commands.remove::<Dead>();
                    } else {
                        entity_commands.insert((Dead, Command::with_die(), NextCommand::default()));
                    }

                    commands.insert_resource(WorldRates {
                        craft_rate,
                        item_price_rate,
                        world_price_rate,
                        town_price_rate,
                    });
                    commands.insert_resource(WorldTime::new(world_ticks));

                    client_entity_list.clear();
                    client_entity_list.add(entity_id, player_entity);
                    client_entity_list.player_entity_id = Some(entity_id);
                    if let Some(titles) = title_session.as_deref_mut() {
                        titles.join_zone(entity_id, title_catalog.as_deref(), &game_connection);
                    }

                    // Transition to in game state if we are not already
                    if !matches!(app_state_current.get(), AppState::Game) {
                        app_state_next.set(AppState::Game);
                    }
                }
            }
            Ok(ServerMessage::AchievementEquipped { entity_id, primary, child }) => {
                let pair = EquippedTitleIds { primary, child };
                if achievement_titles::queue_equipped(
                    &mut commands, &client_entity_list, entity_id, pair,
                ) {
                    if let Some(titles) = title_session.as_deref_mut() {
                        titles.receive_equipped(entity_id, pair);
                    }
                }
            }
            Ok(ServerMessage::AchievementStatus { reset, entries }) => {
                if let Some(titles) = title_session.as_deref_mut() {
                    titles.receive_status(reset, entries);
                }
            }
            Ok(ServerMessage::AchievementProgress(entry)) => {
                if let Some(titles) = title_session.as_deref_mut() {
                    if titles.receive_progress(entry) {
                        if let Some(title) = title_catalog
                            .as_deref()
                            .and_then(|catalog| catalog.get(entry.id))
                            .filter(|title| matches!(title.goal, Some(TitleGoal::Manual)))
                        {
                            chatbox_events.send(ChatboxEvent::System(format!(
                                "Title unlocked: {}", title.name
                            )));
                        }
                    }
                }
            }
            Ok(ServerMessage::AchievementEquipRejected) => {
                if let Some(titles) = title_session.as_deref_mut() {
                    titles.receive_rejected();
                }
            }
            Ok(ServerMessage::SpawnEntityCharacter { data: message  }) => {
                let status_effects = StatusEffects {
                    active: message.status_effects,
                    ..Default::default()
                };
                let next_command = to_next_command(&message.spawn_command_state, &client_entity_list);
                let mut ability_values = game_data.ability_value_calculator.calculate(
                    &message.character_info,
                    &message.level,
                    &message.equipment,
                    &BasicStats::default(),
                    &SkillList::default(),
                    &status_effects,
                );
                ability_values.run_speed = message.move_speed.speed;
                ability_values.attack_speed += message.passive_attack_speed;
                ability_values.passive_attack_speed = message.passive_attack_speed;

                let entity = commands
                    .spawn(((
                        ClientEntityName::new(message.character_info.name.clone()),
                        Command::with_stop(),
                        next_command,
                        message.character_info,
                        message.team,
                        message.health,
                        message.move_mode,
                        Position::new(message.position),
                        message.equipment,
                        message.level,
                        message.move_speed,
                        ability_values,
                        status_effects,
                        StatusEffectsRegen::new(),
                    ),
                    (
                        ClientEntity::new(message.entity_id, ClientEntityType::Character),
                        CollisionHeightOnly,
                        FacingDirection::default(),
                        PendingDamageList::default(),
                        PendingSkillEffectList::default(),
                        PendingSkillTargetList::default(),
                        Transform::from_xyz(
                            message.position.x / 100.0,
                            message.position.z / 100.0 + 10000.0,
                            -message.position.y / 100.0,
                        ),
                        GlobalTransform::default(),
                        Visibility::default(),
                        ComputedVisibility::default(),
                        VisibleStatusEffects::default(),
                    ),))
                    .id();

                if let Some(role) = message.staff_role {
                    commands.entity(entity).insert(StaffBadge(role));
                }

                if let Some((skin, title)) = message.personal_store_info {
                    commands
                        .entity(entity)
                        .insert(PersonalStore::new(title, skin as usize));
                }

                if let Some(clan_membership) = message.clan_membership {
                    commands
                        .entity(entity)
                        .insert(ClanMembership {
                            clan_unique_id: clan_membership.clan_unique_id,
                            mark: clan_membership.mark,
                            level: clan_membership.level,
                            name: clan_membership.name,
                            position: clan_membership.position,
                            contribution: ClanPoints(0),
                        });
                }

                client_entity_list.add(message.entity_id, entity);
            }
            Ok(ServerMessage::SpawnEntityNpc {
                entity_id,
                npc,
                direction,
                position,
                team,
                health,
                spawn_command_state,
                move_mode,
                status_effects,
                ..
            }) => {
                let status_effects = StatusEffects {
                    active: status_effects,
                    ..Default::default()
                };
                let ability_values = game_data
                    .ability_value_calculator
                    .calculate_npc(npc.id, &status_effects, None, None)
                    .unwrap();
                let move_speed = MoveSpeed::new(ability_values.get_move_speed(&move_mode));
                let level = Level::new(ability_values.get_level() as u32);
                let next_command = to_next_command(&spawn_command_state, &client_entity_list);

                let entity = commands
                    .spawn((
                        (
                        Command::with_stop(),
                        next_command,
                        npc,
                        team,
                        health,
                        move_mode,
                        Position::new(position),
                        ability_values,
                        level,
                        move_speed,
                        status_effects,
                    ), (
                        ClientEntity::new(entity_id, ClientEntityType::Npc),
                        CollisionHeightOnly,
                        FacingDirection::default(),
                        PendingDamageList::default(),
                        PendingSkillEffectList::default(),
                        PendingSkillTargetList::default(),
                        VisibleStatusEffects::default(),
                        Transform::from_xyz(
                            position.x / 100.0,
                            position.z / 100.0 + 10000.0,
                            -position.y / 100.0,
                        )
                        .with_rotation(Quat::from_axis_angle(
                            Vec3::Y,
                            direction.to_radians(),
                        )),
                        GlobalTransform::default(),
                        Visibility::default(),
                        ComputedVisibility::default(),
                    ),
                    ))
                    .id();

                client_entity_list.add(entity_id, entity);
            }
            Ok(ServerMessage::SpawnEntityMonster {
                entity_id,
                npc,
                position,
                team,
                health,
                spawn_command_state,
                move_mode,
                status_effects,
                ..
            }) => {
                let status_effects = StatusEffects {
                    active: status_effects,
                    ..Default::default()
                };
                let ability_values = game_data
                    .ability_value_calculator
                    .calculate_npc(npc.id, &status_effects, None, None)
                    .unwrap();
                let move_speed = MoveSpeed::new(ability_values.get_move_speed(&move_mode));
                let level = Level::new(ability_values.get_level() as u32);
                let next_command = to_next_command(&spawn_command_state, &client_entity_list);

                let mut equipment = Equipment::new();
                if let Some(npc_data) = game_data.npcs.get_npc(npc.id) {
                    if npc_data.right_hand_part_index > 0 {
                        equipment
                            .equip_item(
                                EquipmentItem::new(
                                    ItemReference::new(
                                        ItemType::Weapon,
                                        npc_data.right_hand_part_index as usize,
                                    ),
                                    0,
                                )
                                .unwrap(),
                            )
                            .ok();
                    }

                    if npc_data.left_hand_part_index > 0 {
                        equipment
                            .equip_item(
                                EquipmentItem::new(
                                    ItemReference::new(
                                        ItemType::SubWeapon,
                                        npc_data.left_hand_part_index as usize,
                                    ),
                                    0,
                                )
                                .unwrap(),
                            )
                            .ok();
                    }
                }

                let entity = commands
                    .spawn(((
                        Command::with_stop(),
                        next_command,
                        npc,
                        team,
                        health,
                        move_mode,
                        Position::new(position),
                        ability_values,
                        equipment,
                        level,
                        move_speed,
                        status_effects,
                    ),
                    (
                        ClientEntity::new(entity_id, ClientEntityType::Monster),
                        CollisionHeightOnly,
                        FacingDirection::default(),
                        PendingDamageList::default(),
                        PendingSkillEffectList::default(),
                        PendingSkillTargetList::default(),
                        VisibleStatusEffects::default(),
                        Transform::from_xyz(
                            position.x / 100.0,
                            position.z / 100.0 + 10000.0,
                            -position.y / 100.0,
                        ),
                        GlobalTransform::default(),
                        Visibility::default(),
                        ComputedVisibility::default(),
                    ),))
                    .id();

                client_entity_list.add(entity_id, entity);
            }
            Ok(ServerMessage::SpawnEntityItemDrop { entity_id, dropped_item, position, remaining_time: _, owner_entity_id: _ }) => {
                let name = match &dropped_item {
                    DroppedItem::Item(item) => game_data
                        .items
                        .get_base_item(item.get_item_reference())
                        .map(|item_data| item_data.name.to_string())
                        .unwrap_or_else(|| {
                            format!("[{:?} {}]", item.get_item_type(), item.get_item_number())
                        }),
                    DroppedItem::Money(money) => {
                        format!("{} Zuly", money.0)
                    }
                };

                // TODO: Use message.remaining_time, message.owner_entity_id ?
                let entity = commands
                    .spawn((
                        ClientEntityName::new(name),
                        ItemDrop::with_dropped_item(dropped_item),
                        Position::new(position),
                        ClientEntity::new(entity_id, ClientEntityType::ItemDrop),
                        CollisionHeightOnly,
                        Transform::from_xyz(
                            position.x / 100.0,
                            position.z / 100.0 + 10000.0,
                            -position.y / 100.0,
                        ),
                        GlobalTransform::default(),
                        Visibility::default(),
                        ComputedVisibility::default(),
                    ))
                    .id();

                client_entity_list.add(entity_id, entity);
            }
            Ok(ServerMessage::MoveEntity { entity_id, target_entity_id, distance: _, x, y, z, move_mode }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    let target_entity = target_entity_id
                        .and_then(|id| client_entity_list.get(id));

                    commands.entity(entity).insert(NextCommand::with_move(
                        Vec3::new(x, y, z as f32),
                        target_entity,
                        move_mode,
                    ));
                }
            }
            Ok(ServerMessage::AdjustPosition { entity_id, position }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands
                        .entity(entity)
                        .insert(NextCommand::with_move(position, None, None));
                }
            }
            Ok(ServerMessage::StopMoveEntity { entity_id, x: _, y: _, z: _ }) => {
                // TODO: Lerp to XYZ ?
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.entity(entity).insert(NextCommand::with_stop());
                }
            }
            Ok(ServerMessage::AttackEntity {
                entity_id,
                target_entity_id,
                distance: _,
                x: _,
                y: _,
                z: _,
            }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    if let Some(target_entity) = client_entity_list.get(target_entity_id) {
                        commands
                            .entity(entity)
                            .insert(NextCommand::with_attack(target_entity));
                    }
                }
            }
            Ok(ServerMessage::EffectivePlayerStats { entity_id, stats }) => {
                if let Some(player) = client_entity_list.player_entity.filter(|player| {
                    client_entity_list.client_entities.get(entity_id.0) == Some(&Some(*player))
                }) {
                    commands.entity(player).insert(stats);
                }
            }
            Ok(ServerMessage::RemoveEntities { entity_ids }) => {
                for entity_id in entity_ids {
                    if let Some(entity) = client_entity_list.get(entity_id) {
                        client_entity_list.remove(entity_id);
                        queue_remove_entity(&mut commands, entity);
                    }
                }
            }
            Ok(ServerMessage::DamageEntity { attacker_entity_id, defender_entity_id, damage, is_killed, is_immediate, from_skill }) => {
                if let Some(defender_entity) = client_entity_list.get(defender_entity_id) {
                    let attacker_entity =  client_entity_list.get(attacker_entity_id);
                    let killed_by_player = is_killed
                        && client_entity_list.player_entity
                            == client_entity_list.get(attacker_entity_id);

                    commands.add(move |world: &mut World| {
                        let mut defender = world.entity_mut(defender_entity);
                        if let Some(mut pending_damage_list) =
                            defender.get_mut::<PendingDamageList>()
                        {
                            pending_damage_list.push(PendingDamage::new(
                                attacker_entity,
                                damage,
                                is_killed,
                                is_immediate,
                                from_skill,
                            ));
                        }

                        if killed_by_player {
                            if let Some(name) = defender.get::<ClientEntityName>() {
                                let chat_message =
                                    format!("You have succeeded in hunting {}", name.as_str());
                                world
                                    .resource_mut::<Events<ChatboxEvent>>()
                                    .send(ChatboxEvent::System(chat_message));
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::Teleport { zone_id, x, y, z, .. }) => {
                if let Some(titles) = title_session.as_deref_mut() {
                    titles.leave_zone();
                }
                if let Some(player_entity) = client_entity_list.player_entity {
                    // Keep the provisional height offset until the new zone resolves ground collision.
                    commands
                        .entity(player_entity)
                        .insert((
                            Position::new(Vec3::new(x, y, z)),
                            Transform::from_xyz(x / 100.0, z / 100.0 + 100.0, -y / 100.0),
                        ))
                        .remove::<(ClientEntity, ChatBubble, EffectivePlayerStats)>()
                        .remove::<CollisionPlayer>();

                    // Despawn all non-player entities
                    for (client_entity_id, client_entity) in
                        client_entity_list.client_entities.iter().enumerate()
                    {
                        if let Some(client_entity) = client_entity {
                            if client_entity_list
                                .player_entity_id
                                .map_or(true, |id| id.0 != client_entity_id)
                            {
                                commands.entity(*client_entity).despawn_recursive();
                            }
                        }
                    }
                    client_entity_list.clear();
                    // The detached targets no longer appear in the network list above.
                    commands.add(|world: &mut World| {
                        let detached: Vec<_> = world
                            .query_filtered::<Entity, bevy::prelude::With<DetachedWeaponTarget>>()
                            .iter(world)
                            .collect();
                        for entity in detached {
                            world.entity_mut(entity).despawn_recursive();
                        }
                    });

                    // Load next zone
                    load_zone_events.send(LoadZoneEvent::new(zone_id));
                    client_entity_list.zone_id = Some(zone_id);
                }
            }
            Ok(ServerMessage::LocalChat {
                entity_id,
                text,
            }) => {
                if let Some(chat_entity) = client_entity_list.get(entity_id) {
                    queue_local_chat(&mut commands, chat_entity, text);
                }
            }
            Ok(ServerMessage::ShoutChat { name, text }) => {
                chatbox_events.send(ChatboxEvent::Shout(name, text));
            }
            Ok(ServerMessage::Whisper { from, text }) => {
                chatbox_events.send(ChatboxEvent::Whisper(from, text));
            }
            Ok(ServerMessage::AnnounceChat { name, text }) => {
                chatbox_events.send(ChatboxEvent::from_server_announcement(name, text));
            }
            Ok(ServerMessage::UpdateAbilityValueAdd { ability_type, value }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    chatbox_events.send(ChatboxEvent::System(format!(
                        "Ability {:?} has {} by {}.",
                        ability_type,
                        if value < 0 {
                            "decreased"
                        } else {
                            "increased"
                        },
                        value.abs(),
                    )));

                    commands.add(move |world: &mut World| {
                        let mut player = world.entity_mut(player_entity);
                        ability_values_add_value_exclusive(
                            ability_type,
                            value,
                            &mut player,
                        );
                    });
                }
            }
            Ok(ServerMessage::UpdateAbilityValueSet { ability_type, value }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    chatbox_events.send(ChatboxEvent::System(format!(
                        "Ability {:?} has been changed to {}.",
                        ability_type, value,
                    )));

                    commands.add(move |world: &mut World| {
                        let mut player = world.entity_mut(player_entity);
                        ability_values_set_value_exclusive(
                            ability_type,
                            value,
                            &mut player,
                        );
                    });
                }
            }
            Ok(ServerMessage::UpdateAmmo { entity_id, ammo_index, item }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.add(move |world: &mut World| {
                        if let Some(mut equipment) = world.entity_mut(entity).get_mut::<Equipment>()
                        {
                            if let Some(equipped_ammo) =
                                equipment.equipped_ammo[ammo_index].as_mut()
                            {
                                if let Some(item) = item {
                                    equipped_ammo.item = item.item;
                                } else {
                                    equipment.equipped_ammo[ammo_index] = None;
                                }
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::UpdateEquipment { entity_id, equipment_index, item  }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.add(move |world: &mut World| {
                        if let Some(mut equipment) = world.entity_mut(entity).get_mut::<Equipment>()
                        {
                            if let Some(equipped_item) =
                                equipment.equipped_items[equipment_index].as_mut()
                            {
                                if let Some(item) = item {
                                    // Only update visual related data
                                    equipped_item.item = item.item;
                                    equipped_item.has_socket = item.has_socket;
                                    equipped_item.gem = item.gem;
                                    equipped_item.grade = item.grade;
                                } else {
                                    equipment.equipped_items[equipment_index] = None;
                                }
                            } else {
                                equipment.equipped_items[equipment_index] = item;
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::UpdateVehiclePart { entity_id, vehicle_part_index, item }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.add(move |world: &mut World| {
                        if let Some(mut equipment) = world.entity_mut(entity).get_mut::<Equipment>()
                        {
                            if let Some(equipped_item) =
                                equipment.equipped_vehicle[vehicle_part_index].as_mut()
                            {
                                if let Some(item) = item {
                                    // Only update visual related data
                                    equipped_item.item = item.item;
                                    equipped_item.has_socket = item.has_socket;
                                    equipped_item.gem = item.gem;
                                    equipped_item.grade = item.grade;
                                } else {
                                    equipment.equipped_vehicle[vehicle_part_index] = None;
                                }
                            } else {
                                equipment.equipped_vehicle[vehicle_part_index] = item;
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::UpdateItemLife { item_slot, life }) => {
                if let Some(entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        match item_slot {
                            ItemSlot::Equipment(index) => {
                                if let Some(mut equipment) = world.entity_mut(entity).get_mut::<Equipment>() {
                                    if let Some(equipment_item) = equipment.get_equipment_item_mut(index) {
                                        equipment_item.life = life;
                                    }
                                }
                            },
                            ItemSlot::Vehicle(index) => {
                                if let Some(mut equipment) = world.entity_mut(entity).get_mut::<Equipment>() {
                                    if let Some(equipment_item) = equipment.get_vehicle_item_mut(index) {
                                        equipment_item.life = life;
                                    }
                                }
                            },
                            ItemSlot::Inventory(inventory_page, inventory_slot) => {
                                if let Some(mut inventory) =  world.entity_mut(entity).get_mut::<Inventory>() {
                                    if let Some(item) = inventory.get_item_mut(ItemSlot::Inventory(inventory_page, inventory_slot)) {
                                        match item {
                                            Item::Equipment(equipment_item) => equipment_item.life = life,
                                            Item::Stackable(_) => {},
                                        }
                                    }
                                }
                            },
                            ItemSlot::Ammo(_) => {},
                        }
                    });
                }
            }
            Ok(ServerMessage::UpdateInventory { items, money }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        update_inventory_and_money(
                            world,
                            player_entity,
                            items,
                            money,
                        );
                    });
                }
            }
            Ok(ServerMessage::UseInventoryItem { inventory_slot, .. }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        if let Some(mut inventory) =
                            world.entity_mut(player_entity).get_mut::<Inventory>()
                        {
                            if let Some(item_slot) =
                                inventory.get_item_slot_mut(inventory_slot)
                            {
                                item_slot.try_take_quantity(1);
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::UpdateMoney { money }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        if let Some(mut inventory) =
                            world.entity_mut(player_entity).get_mut::<Inventory>()
                        {
                            inventory.money = money;
                        }
                    });
                }
            }
            Ok(ServerMessage::UpdateBasicStat { basic_stat_type, value }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        world.resource_scope(|world, game_data: Mut<GameData>| {
                            let mut stat_point_cost = None;
                            let mut player = world.entity_mut(player_entity);

                            if let Some(mut basic_stats) = player.get_mut::<BasicStats>() {
                                let current_value = basic_stats.get(basic_stat_type);

                                // Calculate stat point cost if this looked like a user requested stat increase
                                if value == current_value + 1 {
                                    if let Some(cost) = game_data
                                        .ability_value_calculator
                                        .calculate_basic_stat_increase_cost(
                                            &basic_stats,
                                            basic_stat_type,
                                        )
                                    {
                                        stat_point_cost = Some(cost);
                                    }
                                }

                                // Update stats
                                match basic_stat_type {
                                    BasicStatType::Strength => basic_stats.strength = value,
                                    BasicStatType::Dexterity => {
                                        basic_stats.dexterity = value
                                    }
                                    BasicStatType::Intelligence => {
                                        basic_stats.intelligence = value
                                    }
                                    BasicStatType::Concentration => {
                                        basic_stats.concentration = value
                                    }
                                    BasicStatType::Charm => basic_stats.charm = value,
                                    BasicStatType::Sense => basic_stats.sense = value,
                                }
                            }

                            // Update stat points
                            if let Some(subtract_stat_points) = stat_point_cost {
                                if let Some(mut stat_points) = player.get_mut::<StatPoints>() {
                                    stat_points.points -=
                                        stat_points.points.min(subtract_stat_points);
                                }
                            }
                        });
                    });
                }
            }
            Ok(ServerMessage::UpdateLevel { entity_id, level, experience_points, stat_points, skill_points }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    client_entity_events.send(ClientEntityEvent::LevelUp(
                        entity,
                        Some(level.level),
                    ));

                    commands.entity(entity).insert((
                        level,
                        experience_points,
                        stat_points,
                        skill_points,
                    ));

                    // Update HP / MP to max for new level
                    commands.add(move |world: &mut World| {
                        world.resource_scope(|world, game_data: Mut<GameData>| {
                            let mut character = world.entity_mut(entity);

                            if let (
                                Some(basic_stats),
                                Some(character_info),
                                Some(equipment),
                                Some(skill_list),
                                Some(status_effects),
                            ) = (
                                character.get::<BasicStats>(),
                                character.get::<CharacterInfo>(),
                                character.get::<Equipment>(),
                                character.get::<SkillList>(),
                                character.get::<StatusEffects>(),
                            ) {
                                let ability_values = game_data
                                    .ability_value_calculator
                                    .calculate_with_title_bonuses(
                                        character_info,
                                        &level,
                                        equipment,
                                        basic_stats,
                                        skill_list,
                                        status_effects,
                                        TitleBonuses::as_slice(character.get::<TitleBonuses>()),
                                    );

                                if let Some(mut health_points) = character.get_mut::<HealthPoints>()
                                {
                                    health_points.hp = ability_values.get_max_health();
                                }

                                if let Some(mut mana_points) = character.get_mut::<ManaPoints>() {
                                    mana_points.mp = ability_values.get_max_mana();
                                }
                            }
                        });
                    });
                }
            }
            Ok(ServerMessage::LevelUpEntity { entity_id }) => {
                if client_entity_list.player_entity_id == Some(entity_id) {
                    // Ignore, the server erroneously sends this message in addition to ServerMessage::UpdateLevel
                } else if let Some(entity) = client_entity_list.get(entity_id) {
                    client_entity_events.send(ClientEntityEvent::LevelUp(entity, None));

                    commands.add(move |world: &mut World| {
                        world.resource_scope(|world, game_data: Mut<GameData>| {
                            let mut character = world.entity_mut(entity);

                            // Update level
                            if let Some(mut level) = character.get_mut::<Level>() {
                                level.level += 1;
                            }

                            // Update HP / MP to max for new level
                            if let (
                                Some(basic_stats),
                                Some(character_info),
                                Some(equipment),
                                Some(level),
                                Some(skill_list),
                                Some(status_effects),
                            ) = (
                                character.get::<BasicStats>(),
                                character.get::<CharacterInfo>(),
                                character.get::<Equipment>(),
                                character.get::<Level>(),
                                character.get::<SkillList>(),
                                character.get::<StatusEffects>(),
                            ) {
                                let ability_values = game_data.ability_value_calculator.calculate(
                                    character_info,
                                    level,
                                    equipment,
                                    basic_stats,
                                    skill_list,
                                    status_effects,
                                );

                                if let Some(mut health_points) = character.get_mut::<HealthPoints>()
                                {
                                    health_points.hp = ability_values.get_max_health();
                                }

                                if let Some(mut mana_points) = character.get_mut::<ManaPoints>() {
                                    mana_points.mp = ability_values.get_max_health();
                                }
                            }
                        });
                    });
                }
            }
            Ok(ServerMessage::UpdateSpeed { entity_id, run_speed, passive_attack_speed: _ }) => {
                // TODO: Use passive_attack_speed ?
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands
                        .entity(entity)
                        .insert(MoveSpeed::new(run_speed as f32));
                }
            }
            Ok(ServerMessage::UpdateStatusEffects { entity_id, status_effects: update_status_effects, updated_values }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.add(move |world: &mut World| {
                        let mut entity_mut = world.entity_mut(entity);
                        let mut updated_hp = None;
                        let mut updated_mp = None;

                        // Stealth visibility also comes from the authoritative status flags.
                        if let Some(mut status_effects) = entity_mut.get_mut::<StatusEffects>() {
                            for (status_effect_type, active) in update_status_effects.iter() {
                                if let Some(active) = active {
                                    if status_effect_type == StatusEffectType::Disguise
                                        && status_effects.active[status_effect_type].is_none()
                                    {
                                        status_effects.active[status_effect_type] = Some(active.clone());
                                    }
                                    continue;
                                }

                                if status_effects.active[status_effect_type].is_some() {
                                    match status_effect_type {
                                        StatusEffectType::IncreaseHp => {
                                            updated_hp = updated_values.first().cloned();
                                        },
                                        StatusEffectType::IncreaseMp => {
                                            updated_mp = updated_values.last().cloned();
                                        },
                                        _ => {}
                                    }
                                    status_effects.active[status_effect_type] = None;
                                    status_effects.expire_times[status_effect_type] = None;
                                }
                            }
                        }

                        // Clear StatusEffectsRegen for status effects which do not exist in the packet
                        if let Some(mut status_effects_regen) = entity_mut.get_mut::<StatusEffectsRegen>() {
                            for (status_effect_type, active) in update_status_effects {
                                if active.is_some() {
                                    continue;
                                }

                                if status_effects_regen.regens[status_effect_type].is_some() {
                                    status_effects_regen.regens[status_effect_type] = None;
                                }
                            }
                        }

                        if let Some(updated_hp) = updated_hp {
                            if let Some(mut health_points) = entity_mut.get_mut::<HealthPoints>() {
                                health_points.hp = updated_hp;
                            }
                        }

                        if let Some(updated_mp) = updated_mp {
                            if let Some(mut mana_points) = entity_mut.get_mut::<ManaPoints>() {
                                mana_points.mp = updated_mp;
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::UpdateXpStamina { xp, stamina, source_entity_id: _ }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let mut player = world.entity_mut(player_entity);

                        if let Some(mut player_stamina) = player.get_mut::<Stamina>() {
                            player_stamina.stamina = stamina;
                        }

                        if let Some(mut experience_points) = player.get_mut::<ExperiencePoints>() {
                            let previous_xp = experience_points.xp;
                            experience_points.xp = xp;

                            if xp > previous_xp {
                                world.resource_mut::<Events<ChatboxEvent>>().send(
                                    ChatboxEvent::System(format!(
                                        "You have earned {} experience points.",
                                        xp - previous_xp
                                    )),
                                );
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::PickupDropItem { item_slot, item, .. }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    player_command_events.send(PlayerCommandEvent::PickupDropItem(item, player_entity, item_slot));
                }
            }
            Ok(ServerMessage::PickupDropMoney { drop_entity_id: _, money }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    player_command_events.send(PlayerCommandEvent::PickupDropMoney(money, player_entity));
                }
            }
            Ok(ServerMessage::PickupDropError { drop_entity_id: _, error }) => match error{
                PickupItemDropError::InventoryFull => {
                    chatbox_events.send(ChatboxEvent::System(
                        "Cannot pickup item, inventory full.".to_string(),
                    ));
                }
                PickupItemDropError::NoPermission => {
                    chatbox_events.send(ChatboxEvent::System(
                        "Cannot pickup item, it does not belong to you.".to_string(),
                    ));
                }
                PickupItemDropError::NotExist => {}
            },
            Ok(ServerMessage::RewardItems { items }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    for (_, item) in items.iter() {
                        if let Some(item_data) = item.as_ref().and_then(|item| {
                            game_data.items.get_base_item(item.get_item_reference())
                        }) {
                            chatbox_events.send(ChatboxEvent::System(format!(
                                "You have earned {}.",
                                item_data.name
                            )));
                        }
                    }

                    commands.add(move |world: &mut World| {
                        let mut player = world.entity_mut(player_entity);
                        if let Some(mut inventory) = player.get_mut::<Inventory>() {
                            for (item_slot, item) in items.into_iter() {
                                if let Some(inventory_slot) = inventory.get_item_slot_mut(item_slot)
                                {
                                    *inventory_slot = item;
                                }
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::RewardMoney { money }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    chatbox_events.send(ChatboxEvent::System(format!(
                        "You have earned {} Zuly.",
                        money.0
                    )));

                    commands.add(move |world: &mut World| {
                        let mut player = world.entity_mut(player_entity);
                        if let Some(mut inventory) = player.get_mut::<Inventory>() {
                            inventory.try_add_money(money).ok();
                        }
                    });
                }
            }
            Ok(ServerMessage::QuestDeleteResult {
                success,
                slot,
                quest_id,
            }) => {
                if success {
                    if let Some(player_entity) = client_entity_list.player_entity {
                        commands.add(move |world: &mut World| {
                            let mut player = world.entity_mut(player_entity);
                            if let Some(mut quest_state) = player.get_mut::<QuestState>() {
                                if let Some(active_quest) = quest_state.active_quests[slot].as_ref()
                                {
                                    if active_quest.quest_id == quest_id {
                                        quest_state.active_quests[slot] = None;
                                    }
                                }
                            }
                        });
                    }
                }
            }
            Ok(ServerMessage::QuestTriggerResult {
                success,
                trigger_hash,
            }) => {
                if success {
                    quest_trigger_events.send(QuestTriggerEvent::ApplyRewards(trigger_hash));
                }
            }
            Ok(ServerMessage::RunNpcDeathTrigger { npc_id }) => {
                if let Some(npc_data) = game_data.npcs.get_npc(npc_id) {
                    quest_trigger_events.send(QuestTriggerEvent::DoTrigger(
                        npc_data.death_quest_trigger_name.as_str().into(),
                    ));
                }
            }
            Ok(ServerMessage::SetHotbarSlot { slot_index, slot }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let mut player = world.entity_mut(player_entity);
                        if let Some(mut hotbar) = player.get_mut::<Hotbar>() {
                            hotbar.set_slot(slot_index, slot);
                        }
                    });
                }
            }
            Ok(ServerMessage::LearnSkillSuccess { skill_slot, skill_id, updated_skill_points }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let mut player = world.entity_mut(player_entity);
                        if let Some(mut skill_list) = player.get_mut::<SkillList>() {
                            if let Some(skill_slot) =
                                skill_list.get_slot_mut(skill_slot)
                            {
                                *skill_slot = skill_id;
                            }
                        }
                    });

                    commands
                        .entity(player_entity)
                        .insert(updated_skill_points);
                }
            }
            Ok(ServerMessage::LearnSkillError { error }) => match error {
                LearnSkillError::AlreadyLearnt => chatbox_events.send(ChatboxEvent::System(
                    "Failed to learn skill, you already know it.".to_string(),
                )),
                LearnSkillError::JobRequirement => chatbox_events.send(ChatboxEvent::System(
                    "Failed to learn skill, you do not satisfy the job requirement.".to_string(),
                )),
                LearnSkillError::SkillRequirement => {
                    chatbox_events.send(ChatboxEvent::System(
                        "Failed to learn skill, you do not satisfy the skill requirement."
                            .to_string(),
                    ))
                }
                LearnSkillError::AbilityRequirement => {
                    chatbox_events.send(ChatboxEvent::System(
                        "Failed to learn skill, you do not satisfy the ability requirement."
                            .to_string(),
                    ))
                }
                LearnSkillError::Full => chatbox_events.send(ChatboxEvent::System(
                    "Failed to learn skill, you have too many skills.".to_string(),
                )),
                LearnSkillError::InvalidSkillId => chatbox_events.send(ChatboxEvent::System(
                    "Failed to learn skill, invalid skill.".to_string(),
                )),
                LearnSkillError::SkillPointRequirement => {
                    chatbox_events.send(ChatboxEvent::System(
                        "Failed to learn skill, not enough skill points.".to_string(),
                    ))
                }
            },
            Ok(ServerMessage::SkillRemoved { skill_slot, skill_id, skill_points }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let mut player = world.entity_mut(player_entity);
                        player.insert(skill_points);
                        if let Some(mut skills) = player.get_mut::<SkillList>() {
                            if let Some(slot) = skills.get_slot_mut(skill_slot) {
                                if *slot == Some(skill_id) {
                                    *slot = None;
                                }
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::LevelUpSkillSuccess { skill_slot, skill_id, skill_points }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let mut player = world.entity_mut(player_entity);
                        player.insert(skill_points);

                        if let Some(mut skill_list) = player.get_mut::<SkillList>() {
                            if let Some(skill_slot) = skill_list.get_slot_mut(skill_slot) {
                                *skill_slot = Some(skill_id);
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::LevelUpSkillError { error, skill_points }) => {
                match error {
                    LevelUpSkillError::Failed => chatbox_events.send(ChatboxEvent::System(
                        "Failed to level up skill.".to_string(),
                    )),
                    LevelUpSkillError::JobRequirement => {
                        chatbox_events.send(ChatboxEvent::System(
                            "Failed to level up skill, you do not satisfy the job requirement."
                                .to_string(),
                        ))
                    }
                    LevelUpSkillError::SkillRequirement => {
                        chatbox_events.send(ChatboxEvent::System(
                            "Failed to level up skill, you do not satisfy the skill requirement."
                                .to_string(),
                        ))
                    }
                    LevelUpSkillError::AbilityRequirement => {
                        chatbox_events.send(ChatboxEvent::System(
                            "Failed to level up skill, you do not satisfy the ability requirement."
                                .to_string(),
                        ))
                    }
                    LevelUpSkillError::MoneyRequirement => {
                        chatbox_events.send(ChatboxEvent::System(
                            "Failed to level up skill, not enough money.".to_string(),
                        ))
                    }
                    LevelUpSkillError::SkillPointRequirement => {
                        chatbox_events.send(ChatboxEvent::System(
                            "Failed to level up skill, not enough skill points.".to_string(),
                        ))
                    }
                }

                if let Some(player_entity) = client_entity_list.player_entity {
                    commands
                        .entity(player_entity)
                        .insert(skill_points);
                }
            }
            Ok(ServerMessage::UseEmote { entity_id, motion_id, is_stop }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    let new_command = NextCommand::with_emote(motion_id, is_stop);
                    commands.entity(entity).insert(new_command);
                }
            }
            Ok(ServerMessage::SitToggle { entity_id }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.add(move |world: &mut World| {
                        let mut character = world.entity_mut(entity);
                        let is_sitting =
                            matches!(character.get::<Command>(), Some(Command::Sit(_)));

                        if let Some(mut next_command) = character.get_mut::<NextCommand>() {
                            if is_sitting {
                                // If next command is already set then the command system will make the
                                // entity stand up before performing next command. So we only need to
                                // explicitly start to stand up if next command is not set.
                                if next_command.is_none() {
                                    *next_command = NextCommand::with_standing();
                                }
                            } else {
                                *next_command = NextCommand::with_sitting();
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::UseItem { entity_id, item }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    use_item_events.send(UseItemEvent { entity, item });
                }
            }
            Ok(ServerMessage::CastSkillSelf { entity_id, skill_id, cast_motion_id }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.entity(entity).insert(NextCommand::with_cast_skill(
                        skill_id,
                        None,
                        cast_motion_id,
                        None,
                        None,
                    ));

                    if client_entity_list.player_entity == Some(entity) {
                        if let Some(skill_data) = game_data.skills.get_skill(skill_id) {
                            match skill_data.cooldown {
                                SkillCooldown::Skill { duration } => {
                                    commands.add(move |world: &mut World| {
                                        let mut character = world.entity_mut(entity);

                                        if let Some(mut cooldowns) = character.get_mut::<Cooldowns>() {
                                            cooldowns.set_skill_cooldown(skill_id, duration);
                                        }
                                    });
                                },
                                SkillCooldown::Group { group, duration } => {
                                    commands.add(move |world: &mut World| {
                                        let mut character = world.entity_mut(entity);

                                        if let Some(mut cooldowns) = character.get_mut::<Cooldowns>() {
                                            cooldowns.set_skill_group_cooldown(group.get(), duration);
                                        }
                                    });
                                },
                            }
                        }
                    }
                }
            }
            Ok(ServerMessage::CastSkillTargetEntity { entity_id, skill_id, target_entity_id, target_distance: _, target_position: _, cast_motion_id }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    if let Some(target_entity) = client_entity_list.get(target_entity_id) {
                        commands.entity(entity).insert(NextCommand::with_cast_skill(
                            skill_id,
                            Some(CommandCastSkillTarget::Entity(target_entity)),
                            cast_motion_id,
                            None,
                            None,
                        ));
                    }

                    if client_entity_list.player_entity == Some(entity) {
                        if let Some(skill_data) = game_data.skills.get_skill(skill_id) {
                            match skill_data.cooldown {
                                SkillCooldown::Skill { duration } => {
                                    commands.add(move |world: &mut World| {
                                        let mut character = world.entity_mut(entity);

                                        if let Some(mut cooldowns) = character.get_mut::<Cooldowns>() {
                                            cooldowns.set_skill_cooldown(skill_id, duration);
                                        }
                                    });
                                },
                                SkillCooldown::Group { group, duration } => {
                                    commands.add(move |world: &mut World| {
                                        let mut character = world.entity_mut(entity);

                                        if let Some(mut cooldowns) = character.get_mut::<Cooldowns>() {
                                            cooldowns.set_skill_group_cooldown(group.get(), duration);
                                        }
                                    });
                                },
                            }
                        }
                    }
                }
            }
            Ok(ServerMessage::CastSkillTargetPosition { entity_id, skill_id, target_position, cast_motion_id }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.entity(entity).insert(NextCommand::with_cast_skill(
                        skill_id,
                        Some(CommandCastSkillTarget::Position(target_position)),
                        cast_motion_id,
                        None,
                        None,
                    ));

                    if client_entity_list.player_entity == Some(entity) {
                        if let Some(skill_data) = game_data.skills.get_skill(skill_id) {
                            match skill_data.cooldown {
                                SkillCooldown::Skill { duration } => {
                                    commands.add(move |world: &mut World| {
                                        let mut character = world.entity_mut(entity);

                                        if let Some(mut cooldowns) = character.get_mut::<Cooldowns>() {
                                            cooldowns.set_skill_cooldown(skill_id, duration);
                                        }
                                    });
                                },
                                SkillCooldown::Group { group, duration } => {
                                    commands.add(move |world: &mut World| {
                                        let mut character = world.entity_mut(entity);

                                        if let Some(mut cooldowns) = character.get_mut::<Cooldowns>() {
                                            cooldowns.set_skill_group_cooldown(group.get(), duration);
                                        }
                                    });
                                },
                            }
                        }
                    }
                }
            }
            Ok(ServerMessage::CancelCastingSkill { entity_id, reason: _ }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.add(move |world: &mut World| {
                        let mut character = world.entity_mut(entity);

                        if let Some(mut command) = character.get_mut::<Command>() {
                            if matches!(*command, Command::CastSkill(_)) {
                                *command = Command::with_stop();
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::StartCastingSkill { entity_id: _ }) => {
                // Nah bruv
            }
            Ok(ServerMessage::FinishCastingSkill { entity_id, skill_id }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.add(move |world: &mut World| {
                        let mut character = world.entity_mut(entity);

                        if let Some(mut command) = character.get_mut::<Command>() {
                            if let Command::CastSkill(command_cast_skill) = command.as_mut() {
                                if command_cast_skill.skill_id == skill_id {
                                    command_cast_skill.ready_action = true;
                                    return;
                                }
                             }
                        }

                        if let Some(mut next_command) = character.get_mut::<NextCommand>() {
                            if let Some(Command::CastSkill(command_cast_skill)) = (*next_command).as_mut() {
                                if command_cast_skill.skill_id == skill_id {
                                    command_cast_skill.ready_action = true;
                                    return;
                                }
                            }
                        }

                        if let Some(command) = character.get::<Command>() {
                            if let Some(next_command) = character.get::<NextCommand>() {
                                log::error!("FinishCastingSkill entity was not in expected state, command: {:?}, next command: {:?}, expected CastSkill({:?})", *command, *next_command, skill_id);
                            }
                        }
                    });

                    if let Some(use_ability) = game_data
                        .skills
                        .get_skill(skill_id)
                        .map(|skill_data| skill_data.use_ability.clone())
                    {
                        let is_player = client_entity_list.player_entity == Some(entity);
                        commands.add(move |world: &mut World| {
                            let mut target = world.entity_mut(entity);

                            for (use_ability_type, mut use_ability_value) in use_ability {
                                // We only apply health point modification to other entities
                                if !is_player && use_ability_type != AbilityType::Health {
                                    continue;
                                }

                                if use_ability_type == AbilityType::Mana {
                                    if let Some(ability_values) = target.get::<AbilityValues>() {
                                        let use_mana_rate =
                                            (100 - ability_values.get_save_mana()) as f32 / 100.0;

                                        use_ability_value =
                                            (use_ability_value as f32 * use_mana_rate) as i32;
                                    }
                                }

                                ability_values_add_value_exclusive(
                                    use_ability_type,
                                    -use_ability_value,
                                    &mut target,
                                );
                            }
                        });
                    }
                }
            }
            Ok(ServerMessage::ApplySkillEffect { entity_id, caster_entity_id, caster_intelligence, skill_id, effect_success, is_immediate }) => {
                if let Some(defender_entity) = client_entity_list.get(entity_id) {
                    let caster_entity = client_entity_list.get(caster_entity_id);

                    commands.add(move |world: &mut World| {
                        // Like RoseBrowser, record server-confirmed statuses now. A later
                        // packet in this batch may already clear them before the impact.
                        apply_received_skill_effect(
                            world,
                            defender_entity,
                            skill_id,
                            caster_intelligence,
                            effect_success,
                            is_immediate,
                        );
                        let Some(caster_entity) = caster_entity.filter(|_| !is_immediate) else {
                            return;
                        };
                        // Older servers also send unmarked GM effects: only a cast we
                        // actually saw can schedule a separate impact on the caster.
                        let current_skill = world.get::<Command>(caster_entity).and_then(Command::get_skill_id);
                        let next_skill = world.get::<NextCommand>(caster_entity).and_then(|next| {
                            next.as_ref().and_then(Command::get_skill_id)
                        });
                        if (current_skill != Some(skill_id) && next_skill != Some(skill_id))
                            || world.get::<PendingSkillTargetList>(caster_entity).is_none()
                        {
                            return;
                        }
                        let Some(mut pending_effects) = world.get_mut::<PendingSkillEffectList>(defender_entity) else {
                            return;
                        };
                        pending_effects.push(PendingSkillEffect::new(
                            skill_id,
                            Some(caster_entity),
                            caster_intelligence,
                            effect_success,
                        ));
                        if let Some(mut pending_targets) = world.get_mut::<PendingSkillTargetList>(caster_entity) {
                            pending_targets.push(PendingSkillTarget::new(skill_id, defender_entity));
                        }
                    });
                }
            }
            Ok(ServerMessage::NpcStoreTransactionError { error }) => {
                chatbox_events.send(ChatboxEvent::System(format!(
                    "Store transation failed with error {:?}",
                    error
                )));
                rosebrowser_events.send(RoseBrowserEvent(ServerMessage::NpcStoreTransactionError {
                    error,
                }));
            }
            Ok(ServerMessage::PartyCreate { entity_id }) => {
                if let Some(inviter_entity) = client_entity_list.get(entity_id) {
                    party_events.send(PartyEvent::InvitedCreate(inviter_entity));
                }
            }
            Ok(ServerMessage::PartyInvite { entity_id }) => {
                if let Some(inviter_entity) = client_entity_list.get(entity_id) {
                    party_events.send(PartyEvent::InvitedJoin(inviter_entity));
                }
            }
            Ok(ServerMessage::PartyAcceptCreate { entity_id }) => {
                if let Some(invited_entity) = client_entity_list.get(entity_id) {
                    commands.add(move |world: &mut World| {
                        if let Some(invited_entity_name) =
                            world.entity(invited_entity).get::<ClientEntityName>()
                        {
                            let message = format!(
                                "{} accepted your party invite.",
                                invited_entity_name.as_str()
                            );
                            world
                                .resource_mut::<Events<ChatboxEvent>>()
                                .send(ChatboxEvent::System(message));
                        }
                    });
                }

                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.entity(player_entity).insert(PartyInfo {
                        owner: PartyOwner::Player,
                        ..Default::default()
                    });
                    party_events.send(PartyEvent::Created);
                }
            }
            Ok(ServerMessage::PartyAcceptInvite { .. }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.entity(player_entity).insert(PartyInfo {
                        owner: PartyOwner::Unknown,
                        ..Default::default()
                    });
                    party_events.send(PartyEvent::Created);

                    commands.add(move |world: &mut World| {
                        if let Some(player_entity_name) =
                            world.entity(player_entity).get::<ClientEntityName>()
                        {
                            let message =
                                format!("{} has joined the party.", player_entity_name.as_str());
                            world
                                .resource_mut::<Events<ChatboxEvent>>()
                                .send(ChatboxEvent::System(message));
                        }
                    });
                }
            }
            Ok(ServerMessage::PartyRejectInvite { reason: _, entity_id }) => {
                if let Some(invited_entity) = client_entity_list.get(entity_id) {
                    commands.add(move |world: &mut World| {
                        if let Some(invited_entity_name) =
                            world.entity(invited_entity).get::<ClientEntityName>()
                        {
                            let message = format!(
                                "{} rejected your party invite.",
                                invited_entity_name.as_str()
                            );
                            world
                                .resource_mut::<Events<ChatboxEvent>>()
                                .send(ChatboxEvent::System(message));
                        }
                    });
                }
            }
            Ok(ServerMessage::PartyChangeOwner { entity_id }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    let is_player_owner =
                        Some(entity_id) == client_entity_list.player_entity_id;

                    commands.add(move |world: &mut World| {
                        if let Some(mut party_info) =
                            world.entity_mut(player_entity).get_mut::<PartyInfo>()
                        {
                            if is_player_owner {
                                party_info.owner = PartyOwner::Player;

                                if let Some(character_info) =
                                    world.entity(player_entity).get::<CharacterInfo>()
                                {
                                    let message = format!(
                                        "{} is now leader of the party.",
                                        &character_info.name
                                    );
                                    world
                                        .resource_mut::<Events<ChatboxEvent>>()
                                        .send(ChatboxEvent::System(message));
                                }
                            } else {
                                party_info.owner = PartyOwner::Unknown;

                                for member in party_info.members.iter() {
                                    if let PartyMemberInfo::Online(member_info_online) = member {
                                        if member_info_online.entity_id == entity_id {
                                            let message = format!(
                                                "{} is now leader of the party.",
                                                &member_info_online.name
                                            );

                                            party_info.owner = PartyOwner::Character(
                                                member_info_online.character_id,
                                            );

                                            world
                                                .resource_mut::<Events<ChatboxEvent>>()
                                                .send(ChatboxEvent::System(message));
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::PartyDelete) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    party_events.send(PartyEvent::Deleted);
                    commands.entity(player_entity).remove::<PartyInfo>();
                    chatbox_events.send(ChatboxEvent::System("You have left the party.".into()));
                }
            }
            Ok(ServerMessage::PartyMemberList {
                mut members,
                item_sharing,
                xp_sharing,
                ..
            }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let mut player = world.entity_mut(player_entity);

                        let joined = if !player.contains::<PartyInfo>() {
                            player.insert(PartyInfo {
                                item_sharing,
                                xp_sharing,
                                ..Default::default()
                            });

                            true
                        } else {
                            false
                        };

                        let mut party_info = player.get_mut::<PartyInfo>().unwrap();
                        if matches!(party_info.owner, PartyOwner::Unknown) {
                            party_info.owner = PartyOwner::Character(members[0].get_character_id());
                        }

                        let mut messages: ArrayVec<String, 10> = ArrayVec::new();
                        for member in members.iter() {
                            messages.push(format!("{} has joined the party.", member.get_name()));
                        }

                        party_info.members.append(&mut members);

                        let mut chatbox_events = world.resource_mut::<Events<ChatboxEvent>>();
                        for message in messages {
                            chatbox_events.send(ChatboxEvent::System(message));
                        }

                        if joined {
                            world
                                .resource_mut::<Events<PartyEvent>>()
                                .send(PartyEvent::Joined);
                        }
                    });
                }
            }
            Ok(ServerMessage::PartyMemberLeave {
                leaver_character_id,
                owner_character_id,
            }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let mut player = world.entity_mut(player_entity);
                        let player_unique_id =
                            player.get::<CharacterInfo>().map(|info| info.unique_id);

                        if let Some(mut party_info) = player.get_mut::<PartyInfo>() {
                            if player_unique_id == Some(owner_character_id) {
                                party_info.owner = PartyOwner::Player;
                            } else {
                                party_info.owner = PartyOwner::Character(owner_character_id);
                            }

                            if let Some(index) = party_info
                                .members
                                .iter()
                                .position(|x| x.get_character_id() == leaver_character_id)
                            {
                                let message = format!(
                                    "{} has left the party.",
                                    party_info.members[index].get_name()
                                );

                                party_info.members.remove(index);

                                world
                                    .resource_mut::<Events<ChatboxEvent>>()
                                    .send(ChatboxEvent::System(message));
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::PartyMemberDisconnect { character_id }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        if let Some(mut party_info) =
                            world.entity_mut(player_entity).get_mut::<PartyInfo>()
                        {
                            if let Some(party_member) = party_info
                                .members
                                .iter_mut()
                                .find(|x| x.get_character_id() == character_id)
                            {
                                if let PartyMemberInfo::Online(party_member_online) = party_member {
                                    let message =
                                        format!("{} has disconnected.", &party_member_online.name);

                                    *party_member =
                                        PartyMemberInfo::Offline(PartyMemberInfoOffline {
                                            character_id: party_member_online.character_id,
                                            name: party_member_online.name.clone(),
                                        });

                                    world
                                        .resource_mut::<Events<ChatboxEvent>>()
                                        .send(ChatboxEvent::System(message));
                                }
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::PartyMemberKicked { character_id }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        if world.get::<CharacterInfo>(player_entity).is_some_and(|info| info.unique_id == character_id) {
                            world.entity_mut(player_entity).remove::<PartyInfo>();
                            world.resource_mut::<Events<ChatboxEvent>>().send(ChatboxEvent::System("You have been kicked from the party.".into()));
                            return;
                        }
                        if let Some(mut party_info) =
                            world.entity_mut(player_entity).get_mut::<PartyInfo>()
                        {
                            if let Some(index) = party_info
                                .members
                                .iter()
                                .position(|x| x.get_character_id() == character_id)
                            {
                                let message = format!(
                                    "{} has been kicked from the party.",
                                    party_info.members[index].get_name()
                                );
                                party_info.members.remove(index);

                                world
                                    .resource_mut::<Events<ChatboxEvent>>()
                                    .send(ChatboxEvent::System(message));
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::PartyMemberUpdateInfo { member_info }) => {
                let member_entity = client_entity_list.get(member_info.entity_id);
                let player_entity = client_entity_list.player_entity;

                if member_entity.is_some() || player_entity.is_some() {
                    commands.add(move |world: &mut World| {
                        if let Some(mut member) = member_entity
                            .and_then(|member_entity| world.get_entity_mut(member_entity))
                        {
                            if let Some(mut basic_stats) = member.get_mut::<BasicStats>() {
                                basic_stats.concentration = member_info.concentration;
                            }

                            if let Some(mut health_points) = member.get_mut::<HealthPoints>() {
                                health_points.hp = member_info.health_points.hp;
                            }
                        }

                        if let Some(mut player) = player_entity
                            .and_then(|player_entity| world.get_entity_mut(player_entity))
                        {
                            if let Some(mut party_info) = player.get_mut::<PartyInfo>() {
                                if let Some(party_member) =
                                    party_info.members.iter_mut().find(|x| {
                                        x.get_character_id() == member_info.character_id
                                    })
                                {
                                    *party_member = PartyMemberInfo::Online(member_info);
                                }
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::PartyMemberRewardItem {
                client_entity_id,
                item,
            }) => {
                let member_entity = client_entity_list.get(client_entity_id);
                let item_name = game_data
                    .items
                    .get_base_item(item.get_item_reference())
                    .map(|item_data| item_data.name.clone());

                if let (Some(member_entity), Some(item_name)) = (member_entity, item_name) {
                    commands.add(move |world: &mut World| {
                        if let Some(member) = world.get_entity(member_entity) {
                            if let Some(member_entity_name) = member.get::<ClientEntityName>() {
                                let chat_message = format!(
                                    "{} has earned {}.",
                                    member_entity_name.as_str(),
                                    item_name
                                );
                                world
                                    .resource_mut::<Events<ChatboxEvent>>()
                                    .send(ChatboxEvent::System(chat_message));
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::PartyUpdateRules { item_sharing, xp_sharing }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        if let Some(mut party_info) =
                            world.entity_mut(player_entity).get_mut::<PartyInfo>()
                        {
                            party_info.item_sharing = item_sharing;
                            party_info.xp_sharing = xp_sharing;

                            let mut chatbox_events = world.resource_mut::<Events<ChatboxEvent>>();
                            chatbox_events
                                .send(ChatboxEvent::System("Party rules have changed.".into()));
                            chatbox_events.send(ChatboxEvent::System(format!(
                                "Experience points sharing: {}.",
                                match xp_sharing {
                                    PartyXpSharing::EqualShare => "Equal Share",
                                    PartyXpSharing::DistributedByLevel => "Distributed by Level",
                                }
                            )));
                            chatbox_events.send(ChatboxEvent::System(format!(
                                "Item sharing: {}.",
                                match item_sharing {
                                    PartyItemSharing::EqualLootDistribution =>
                                        "Equal Loot Distribution",
                                    PartyItemSharing::AcquisitionOrder => "Acquisition Order",
                                }
                            )));
                        }
                    });
                }
            }
            Ok(ServerMessage::UpdateSkillList { skill_list: update_skills }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let mut player = world.entity_mut(player_entity);
                        if let Some(mut skill_list) = player.get_mut::<SkillList>() {
                            for update_skill in update_skills {
                                if let Some(skill_slot) =
                                    skill_list.get_slot_mut(update_skill.skill_slot)
                                {
                                    *skill_slot = update_skill.skill_id;
                                }
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::OpenPersonalStore {
                entity_id,
                skin,
                title,
            }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.entity(entity).insert(PersonalStore {
                        title,
                        skin: skin as usize,
                    });
                }
            }
            Ok(ServerMessage::ClosePersonalStore { entity_id }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.entity(entity).remove::<PersonalStore>();
                }
            }
            Ok(ServerMessage::PersonalStoreItemList { sell_items, buy_items  }) => {
                personal_store_events.send(PersonalStoreEvent::SetItemList {
                    sell_items,
                    buy_items,
                });
            }
            Ok(ServerMessage::PersonalStoreTransaction {
                status,
                store_entity_id,
                update_store,
            }) => {
                if !update_store.is_empty() {
                    if let Some(entity) = client_entity_list.get(store_entity_id) {
                        match status {
                            PersonalStoreTransactionStatus::Cancelled => {}
                            PersonalStoreTransactionStatus::SoldOut
                            | PersonalStoreTransactionStatus::BoughtFromStore => {
                                personal_store_events.send(PersonalStoreEvent::UpdateSellList {
                                    entity,
                                    item_list: update_store,
                                });
                            }
                            PersonalStoreTransactionStatus::NoMoreNeed
                            | PersonalStoreTransactionStatus::SoldToStore => {
                                personal_store_events.send(PersonalStoreEvent::UpdateBuyList {
                                    entity,
                                    item_list: update_store,
                                });
                            }
                        }
                    }
                }

                match status {
                    PersonalStoreTransactionStatus::Cancelled => {
                        chatbox_events
                            .send(ChatboxEvent::System("Transaction failed.".to_string()));
                    }
                    PersonalStoreTransactionStatus::SoldOut => {
                        chatbox_events.send(ChatboxEvent::System(
                            "Transaction failed. Item has sold out.".to_string(),
                        ));
                    }
                    PersonalStoreTransactionStatus::NoMoreNeed => {
                        chatbox_events.send(ChatboxEvent::System(
                            "Transaction failed. Item is no longer wanted.".to_string(),
                        ));
                    }
                    _ => {}
                }
            }
            Ok(ServerMessage::PersonalStoreTransactionUpdateInventory { money, items }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let player = world.entity(player_entity);

                        if let Some(inventory) = player.get::<Inventory>() {
                            let transaction_price = money.0 - inventory.money.0;

                            if let Some((item_slot, transaction_item)) = items.first() {
                                let transaction_item = transaction_item.as_ref();
                                let inventory_item = inventory.get_item(*item_slot);
                                let (transaction_quantity, transaction_item) =
                                    match (transaction_item, inventory_item) {
                                        (Some(transaction_item), Some(inventory_item)) => (
                                            transaction_item.get_quantity() as i32
                                                - inventory_item.get_quantity() as i32,
                                            Some(inventory_item.get_item_reference()),
                                        ),
                                        (None, Some(inventory_item)) => (
                                            inventory_item.get_quantity() as i32,
                                            Some(inventory_item.get_item_reference()),
                                        ),
                                        (Some(transaction_item), None) => (
                                            transaction_item.get_quantity() as i32,
                                            Some(transaction_item.get_item_reference()),
                                        ),
                                        (None, None) => (0, None),
                                    };

                                let game_data = world.resource::<GameData>();
                                if let Some(item_data) = transaction_item
                                    .and_then(|item| game_data.items.get_base_item(item))
                                {
                                    let message = if transaction_quantity > 1 {
                                        format!(
                                            "You have {} {}x {} for {} Zuly.",
                                            if transaction_price < 0 {
                                                "purchased"
                                            } else {
                                                "sold"
                                            },
                                            transaction_quantity,
                                            item_data.name,
                                            transaction_price.abs()
                                        )
                                    } else {
                                        format!(
                                            "You have {} {} for {} Zuly.",
                                            if transaction_price < 0 {
                                                "purchased"
                                            } else {
                                                "sold"
                                            },
                                            item_data.name,
                                            transaction_price.abs()
                                        )
                                    };
                                    let mut chatbox_events =
                                        world.resource_mut::<Events<ChatboxEvent>>();
                                    chatbox_events.send(ChatboxEvent::System(message));
                                }
                            }
                        }

                        update_inventory_and_money(world, player_entity, items, Some(money));
                    });
                }
            }
            Ok(ServerMessage::BankOpen) => {
                commands.add(move |world: &mut World| {
                    let mut chatbox_events = world.resource_mut::<Events<BankEvent>>();
                    chatbox_events.send(BankEvent::Show);
                });
            }
            Ok(ServerMessage::BankSetItems { items, money }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    let mut slots = vec![None; 200];
                    for (bank_slot_index, item) in &items {
                        if let Some(slot) = slots.get_mut(usize::from(*bank_slot_index)) {
                            *slot = item.clone();
                        }
                    }
                    rosebrowser_events.send(RoseBrowserEvent(ServerMessage::BankSetItems { items, money }));

                    commands.add(move |world: &mut World| {
                        world.entity_mut(player_entity).insert(Bank { slots });

                        let mut chatbox_events = world.resource_mut::<Events<BankEvent>>();
                        chatbox_events.send(BankEvent::Show);
                    });
                }
            }
            Ok(ServerMessage::BankUpdateItems { items }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        if let Some(mut bank) = world.entity_mut(player_entity).get_mut::<Bank>() {
                            for (bank_slot_index, item) in items {
                                if let Some(slot) = bank.slots.get_mut(usize::from(bank_slot_index)) {
                                    *slot = item;
                                }
                            }
                        }
                    });
                }
            }
            Ok(message @ ServerMessage::BankTransactionMoney { inventory_money, .. }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        update_inventory_and_money(world, player_entity, Vec::new(), Some(inventory_money));
                    });
                    rosebrowser_events.send(RoseBrowserEvent(message));
                }
            }
            Ok(ServerMessage::BankTransaction {
                inventory_item_slot,
                inventory_item,
                inventory_money,
                bank_slot,
                bank_item,
            }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        if let Some(mut inventory) =
                            world.entity_mut(player_entity).get_mut::<Inventory>()
                        {
                            if let Some(item_slot) =
                                inventory.get_item_slot_mut(inventory_item_slot)
                            {
                                *item_slot = inventory_item;
                            }

                            if let Some(inventory_money) = inventory_money {
                                inventory.money = inventory_money;
                            }
                        }

                        if let Some(mut bank) = world.entity_mut(player_entity).get_mut::<Bank>() {
                            if let Some(bank_slot) = bank.slots.get_mut(bank_slot) {
                                *bank_slot = bank_item;
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::MoveToggle {
                entity_id,
                move_mode,
                .. // TODO: run_speed
            }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.entity(entity).insert(move_mode);
                }
            }
            Ok(ServerMessage::ChangeNpcId { entity_id, npc_id }) => {
                if let Some(entity) = client_entity_list.get(entity_id) {
                    commands.add(move |world: &mut World| {
                        let mut entity_mut = world.entity_mut(entity);
                        if let Some(mut npc) = entity_mut.get_mut::<Npc>() {
                            npc.id = npc_id;
                        }
                    });
                }
            }
            Ok(ServerMessage::ClanInfo { id, mark, level, points, money, name, description, position, contribution, skills }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.entity(player_entity).insert((
                        Clan {
                            unique_id: id,
                            name: name.clone(),
                            description,
                            mark,
                            money,
                            points,
                            level,
                            members: Vec::new(),
                            skills,
                        },
                        ClanMembership {
                            clan_unique_id: id,
                            mark,
                            level,
                            name,
                            position,
                            contribution,
                        }));
                }
            }
            Ok(ServerMessage::ClanUpdateInfo { id, mark, level, points, money, skills }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let mut entity_mut = world.entity_mut(player_entity);
                        if let Some(mut clan) = entity_mut.get_mut::<Clan>() {
                            clan.unique_id = id;
                            clan.mark = mark;
                            clan.level = level;
                            clan.points = points;
                            clan.money = money;
                            clan.skills = skills;
                        }
                        if let Some(mut membership) = entity_mut.get_mut::<ClanMembership>() {
                            if membership.clan_unique_id.get() == id.get() {
                                membership.mark = mark;
                                membership.level = level;
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::CharacterUpdateClan { client_entity_id, id, name, mark, level, position  }) => {
                if let Some(entity) = client_entity_list.get(client_entity_id) {
                    commands.entity(entity).insert(
                        ClanMembership {
                            clan_unique_id: id,
                            mark,
                            level,
                            name,
                            position,
                            contribution: ClanPoints(0),
                        });
                }
            }
            Ok(ServerMessage::ClanMemberConnected { name, channel_id  }) =>  {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let mut entity_mut = world.entity_mut(player_entity);
                        if let Some(mut clan) = entity_mut.get_mut::<Clan>() {
                            if let Some(member) = clan.find_member_mut(&name) {
                                member.channel_id = Some(channel_id);
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::ClanMemberDisconnected { name  }) =>  {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let mut entity_mut = world.entity_mut(player_entity);
                        if let Some(mut clan) = entity_mut.get_mut::<Clan>() {
                            if let Some(member) = clan.find_member_mut(&name) {
                                member.channel_id = None;
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::ClanCreateError { error }) =>  {
                match error {
                    ClanCreateError::Failed => {
                        message_box_events.send(MessageBoxEvent::Show { message: game_data.client_strings.clan_create_error.into(), modal: false, ok: None, cancel: None });
                    },
                    ClanCreateError::NameExists => {
                        message_box_events.send(MessageBoxEvent::Show { message: game_data.client_strings.clan_create_error_name.into(), modal: false, ok: None, cancel: None });
                    },
                    ClanCreateError::NoPermission => {
                        message_box_events.send(MessageBoxEvent::Show { message: game_data.client_strings.clan_create_error_permission.into(), modal: false, ok: None, cancel: None });
                    },
                    ClanCreateError::UnmetCondition => {
                        message_box_events.send(MessageBoxEvent::Show { message: game_data.client_strings.clan_create_error_condition.into(), modal: false, ok: None, cancel: None });
                    },
                }
            }
            Ok(ServerMessage::ClanMemberList { members }) =>  {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        let mut entity_mut = world.entity_mut(player_entity);
                        if let Some(mut clan) = entity_mut.get_mut::<Clan>() {
                            clan.members.clear();

                            for member in members {
                                clan.members.push(ClanMember {
                                    name: member.name,
                                    position: member.position,
                                    contribution: member.contribution,
                                    level: member.level,
                                    job: member.job,
                                    channel_id: member.channel_id,
                                });
                            }
                        }
                    });
                }
            }
            Ok(ServerMessage::UpdateHpMp { health_points, mana_points, .. }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.entity(player_entity).insert((health_points, mana_points));
                }
            }
            Ok(message @ (ServerMessage::CraftMakeItem { .. }
                | ServerMessage::CraftDisassembleItem { .. }
                | ServerMessage::CraftUpgradeItem { .. })) => {
                if let (Some(player_entity), ServerMessage::CraftMakeItem { update_items, money, .. }
                    | ServerMessage::CraftDisassembleItem { update_items, money, .. }
                    | ServerMessage::CraftUpgradeItem { update_items, money, .. }) = (client_entity_list.player_entity, &message)
                {
                    let update_items = update_items.clone();
                    let money = *money;
                    commands.add(move |world: &mut World| {
                        update_inventory_and_money(world, player_entity, update_items, money);
                    });
                }
                rosebrowser_events.send(RoseBrowserEvent(message));
            }
            Ok(message @ ServerMessage::EventCalendar { craft_rate, .. }) => {
                commands.add(move |world: &mut World| {
                    if let Some(mut rates) = world.get_resource_mut::<WorldRates>() {
                        rates.craft_rate = craft_rate;
                    }
                });
                rosebrowser_events.send(RoseBrowserEvent(message));
            }
            Ok(ServerMessage::CraftInsertGem { update_items }) => {
                if let Some(player_entity) = client_entity_list.player_entity {
                    commands.add(move |world: &mut World| {
                        update_inventory_and_money(world, player_entity, update_items, None);
                    });
                }
            }
            Ok(ServerMessage::CraftInsertGemError { .. }) => {
                log::warn!("Received unimplemented ServerMessage::CraftInsertGemError");
            }
            Ok(ServerMessage::RepairedItemUsingNpc { .. }) => {
                log::warn!("Received unimplemented ServerMessage::RepairedItemUsingNpc");
            }

            Ok(ServerMessage::LogoutSuccess) => {
                if let Some(titles) = title_session.as_deref_mut() {
                    *titles = TitleSession::default();
                }
                commands.remove_resource::<GameConnection>();
                break Ok(());
            }
            Ok(ServerMessage::LogoutFailed { .. }) => {
                log::warn!("Received unimplemented ServerMessage::LogoutFailed");
            }
            Ok(ServerMessage::LoginError { .. }) |
            Ok(ServerMessage::LoginSuccess { .. }) |
            Ok(ServerMessage::ChannelList { .. }) |
            Ok(ServerMessage::ChannelListError { .. }) |
            Ok(ServerMessage::JoinServerError {.. }) |
            Ok(ServerMessage::JoinServerSuccess { ..}) |
            Ok(ServerMessage::CharacterList { .. }) |
            Ok(ServerMessage::CharacterListAppend { .. }) |
            Ok(ServerMessage::CreateCharacterSuccess { .. }) |
            Ok(ServerMessage::CreateCharacterError { .. }) |
            Ok(ServerMessage::SelectCharacterSuccess { .. }) |
            Ok(ServerMessage::SelectCharacterError { .. }) |
            Ok(ServerMessage::DeleteCharacterStart { .. }) |
            Ok(ServerMessage::DeleteCharacterCancel { .. }) |
            Ok(ServerMessage::DeleteCharacterError { .. }) |
            Ok(ServerMessage::ReturnToCharacterSelect) => {
                // These should only be login / world server packets, not game server
                log::warn!("Received unexpected game server message");
            }
            Ok(ServerMessage::Dungeon(DungeonServerMessage::Status { entity_id, status_id, value, duration_ms })) => {
                if let (Some(entity), Some(status_id)) = (
                    client_entity_list.get(entity_id),
                    StatusEffectId::new(status_id),
                ) {
                    commands.add(move |world: &mut World| {
                        apply_received_status(
                            world,
                            entity,
                            status_id,
                            value,
                            Duration::from_millis(duration_ms.into()),
                        );
                    });
                }
            }
            Ok(ServerMessage::Pet(message))
                if rosebrowser_features::queue_pet_world_message(
                    &mut commands,
                    &client_entity_list,
                    &message,
                ) => {}
            Ok(message) if rosebrowser_features::is_message(&message) => {
                rosebrowser_events.send(RoseBrowserEvent(message));
            }
            Ok(_) => log::debug!("Received unsupported game server message"),
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                break Err(ConnectionError::ConnectionLost.into());
            }
            Err(crossbeam_channel::TryRecvError::Empty) => break Ok(()),
        }
    };

    if let Err(error) = result {
        // TODO: Store error somewhere to display to user
        log::warn!("Game server connection error: {}", error);
        if let Some(titles) = title_session.as_deref_mut() {
            *titles = TitleSession::default();
        }
        commands.remove_resource::<GameConnection>();
    } else if let Some(titles) = title_session.as_deref_mut() {
        titles.refresh_if_timed_out(&game_connection, std::time::Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use bevy::{
        ecs::system::CommandQueue,
        prelude::{App, IntoSystemConfigs, PreUpdate, Time, Update},
    };
    use rose_data::{AnimationEventFlags, SkillId, ZoneId};
    use rose_file_readers::{HostFilesystemDevice, VirtualFilesystem};
    use rose_game_common::{
        components::CharacterGender,
        messages::{server::StaffRole, ClientEntityId},
    };

    use super::*;
    use crate::{
        animation::AnimationFrameEvent,
        events::{HitEvent, SpawnEffectEvent},
        systems::{pending_skill_effect_system, visible_status_effects_system},
        FilesystemConfig,
    };

    #[test]
    fn monster_death_removal_requires_a_confirmed_death() {
        let mut world = World::new();
        let mut queue = CommandQueue::default();
        let (corpse, living, character) = {
            let mut commands = Commands::new(&mut queue, &world);
            let mut spawn = |id, entity_type, next_command| {
                commands
                    .spawn((
                        ClientEntity::new(ClientEntityId(id), entity_type),
                        HealthPoints::new(0),
                        next_command,
                    ))
                    .id()
            };
            let corpse = spawn(1, ClientEntityType::Monster, NextCommand::with_die());
            let living = spawn(2, ClientEntityType::Monster, NextCommand::with_stop());
            let character = spawn(3, ClientEntityType::Character, NextCommand::with_die());
            for entity in [corpse, living, character] {
                queue_remove_entity(&mut commands, entity);
            }
            (corpse, living, character)
        };
        queue.apply(&mut world);

        assert!(world.get::<Dead>(corpse).is_some());
        assert!(world.get::<ClientEntity>(corpse).is_none());
        assert!(world.get_entity(living).is_none());
        assert!(world.get_entity(character).is_none());
    }

    mod respawn {
        use std::sync::Arc;

        use bevy::{
            asset::AssetPlugin,
            prelude::{AddAsset, MinimalPlugins},
            time::TimeUpdateStrategy,
        };
        use enum_map::EnumMap;
        use rose_data::{
            CharacterMotionDatabase, EffectDatabase, JobClassDatabase, MotionId, NpcDatabase,
            QuestDatabase, SkillDatabase, SkyboxDatabase, SoundDatabase, StatusEffectDatabase,
            StringDatabase, WorldTicks, ZoneList,
        };
        use rose_data_json::{full_catalog_to_item_database, FullItemCatalog};
        use rose_file_readers::{RoseFile, RoseFileReader, StbFile, StlFile, StlType, ZscFile};
        use rose_game_common::{components::Team, data::Damage, messages::client::ClientMessage};

        use super::*;
        use crate::{
            animation::ZmoAsset,
            components::DamageDigits,
            events::{SpawnProjectileEvent, ZoneEvent},
            resources::DamageDigitsSpawner,
            systems::{game_zone_change_system, pending_damage_system},
        };

        const PLAYER_ID: ClientEntityId = ClientEntityId(1);
        const ATTACKER_ID: ClientEntityId = ClientEntityId(2);

        fn game_data() -> GameData {
            // These packets need ECS resources, but no real game data or extracted assets.
            let strings = || StlFile::from_entries(StlType::Normal, Vec::new(), 1);
            let string_database = Arc::new(StringDatabase {
                language: 0,
                encode_ability_type: |_| None,
                encode_clan_member_position: |_| None,
                encode_item_class: |_| None,
                encode_skill_target_filter: |_| None,
                encode_skill_type: |_| None,
                ability: strings(),
                clan: strings(),
                client_strings: strings(),
                item: EnumMap::from_fn(|_| strings()),
                item_prefix: strings(),
                item_class: strings(),
                job: strings(),
                job_class: strings(),
                npc: strings(),
                npc_store_tabs: strings(),
                planet: strings(),
                quest: strings(),
                skill: strings(),
                skill_target: strings(),
                skill_type: strings(),
                status_effect: strings(),
                union: strings(),
                zone: strings(),
            });
            let items = Arc::new(full_catalog_to_item_database(
                FullItemCatalog {
                    schema: None,
                    format_version: 1,
                    items: Vec::new(),
                    item_grades: Vec::new(),
                },
                string_database.clone(),
            ));
            let npcs = Arc::new(NpcDatabase::new(
                string_database.clone(),
                Vec::new(),
                Default::default(),
                Default::default(),
                EnumMap::from_fn(|_| MotionId::new(0)),
            ));
            let skills = Arc::new(SkillDatabase::new(string_database.clone(), Vec::new()));
            let zsc = || ZscFile {
                meshes: Vec::new(),
                materials: Vec::new(),
                effects: Vec::new(),
                objects: Vec::new(),
            };
            // STB1 with one row and column (the headers) and no data cells.
            let stb = b"STB1\x1c\0\0\0\x01\0\0\0\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
            GameData {
                ability_value_calculator: rose_game_irose::data::get_ability_value_calculator(
                    items.clone(),
                    skills.clone(),
                    npcs.clone(),
                ),
                animation_event_flags: Vec::new(),
                character_motion_database: Arc::new(CharacterMotionDatabase::new(
                    0,
                    Vec::new(),
                    Vec::new(),
                    EnumMap::from_fn(|_| MotionId::new(0)),
                    EnumMap::default(),
                )),
                client_strings: crate::client_catalogs::get_client_strings(string_database.clone())
                    .unwrap(),
                data_decoder: rose_data_irose::get_data_decoder(),
                effect_database: Arc::new(EffectDatabase::new(Vec::new(), Vec::new())),
                items,
                job_class: Arc::new(JobClassDatabase::new(string_database.clone(), Vec::new())),
                npcs,
                quests: Arc::new(QuestDatabase {
                    quests: Vec::new(),
                    strings: Default::default(),
                    triggers: Default::default(),
                    triggers_by_hash: Default::default(),
                }),
                skills,
                skybox: Arc::new(SkyboxDatabase::new(Vec::new())),
                sounds: Arc::new(SoundDatabase::new(Vec::new(), Vec::new(), 0, Vec::new(), 0)),
                status_effects: Arc::new(StatusEffectDatabase::new(
                    string_database.clone(),
                    Default::default(),
                    StatusEffectId::new(1).unwrap(),
                )),
                zone_list: Arc::new(ZoneList::new(string_database.clone(), Vec::new())),
                string_database,
                pvp_zones: Default::default(),
                ltb_event: Default::default(),
                zsc_event_object: zsc(),
                zsc_special_object: zsc(),
                stb_morph_object: StbFile::read(
                    RoseFileReader::from(&stb[..]),
                    &Default::default(),
                )
                .unwrap(),
                character_select_positions: Vec::new(),
            }
        }

        struct Fixture {
            app: App,
            server_tx: crossbeam_channel::Sender<ServerMessage>,
            client_rx: tokio::sync::mpsc::UnboundedReceiver<ClientMessage>,
            player: Entity,
        }

        impl Fixture {
            fn new() -> Self {
                let (server_tx, server_message_rx) = crossbeam_channel::unbounded();
                let (client_message_tx, client_rx) = tokio::sync::mpsc::unbounded_channel();
                let mut app = App::new();
                app.add_plugins((MinimalPlugins, AssetPlugin::default()))
                    .add_asset::<ZmoAsset>()
                    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                        100,
                    )))
                    .insert_resource(DamageDigitsSpawner {
                        texture_damage: Default::default(),
                        texture_damage_player: Default::default(),
                        texture_miss: Default::default(),
                        motion: Default::default(),
                    })
                    .insert_resource(game_data())
                    .insert_resource(GameConnection {
                        client_message_tx,
                        server_message_rx,
                    })
                    .init_resource::<ClientEntityList>()
                    .add_state::<AppState>()
                    .add_event::<ChatboxEvent>()
                    .add_event::<ClientEntityEvent>()
                    .add_event::<GameConnectionEvent>()
                    .add_event::<LoadZoneEvent>()
                    .add_event::<MessageBoxEvent>()
                    .add_event::<PartyEvent>()
                    .add_event::<PersonalStoreEvent>()
                    .add_event::<PlayerCommandEvent>()
                    .add_event::<QuestTriggerEvent>()
                    .add_event::<RoseBrowserEvent>()
                    .add_event::<SpawnProjectileEvent>()
                    .add_event::<UseItemEvent>()
                    .add_event::<ZoneEvent>()
                    .add_systems(PreUpdate, game_connection_system)
                    .add_systems(Update, (pending_damage_system, game_zone_change_system));
                let player = app
                    .world
                    .spawn((PlayerCharacter, PendingDamageList::default()))
                    .id();
                app.world.resource_mut::<ClientEntityList>().player_entity = Some(player);
                let mut fixture = Self {
                    app,
                    server_tx,
                    client_rx,
                    player,
                };
                fixture.join(PLAYER_ID, 100);
                let attacker = fixture
                    .app
                    .world
                    .spawn((
                        ClientEntity::new(ATTACKER_ID, ClientEntityType::Character),
                        Command::with_stop(),
                    ))
                    .id();
                fixture
                    .app
                    .world
                    .resource_mut::<ClientEntityList>()
                    .add(ATTACKER_ID, attacker);
                fixture
            }

            fn join(&mut self, entity_id: ClientEntityId, hp: i32) {
                self.server_tx
                    .send(ServerMessage::JoinZone {
                        entity_id,
                        experience_points: ExperiencePoints::new(0),
                        team: Team::default_character(),
                        health_points: HealthPoints::new(hp),
                        mana_points: ManaPoints::new(10),
                        world_ticks: WorldTicks(0),
                        craft_rate: 0,
                        world_price_rate: 0,
                        item_price_rate: 0,
                        town_price_rate: 0,
                    })
                    .unwrap();
                self.app.update();
            }

            fn attack(&self, defender_entity_id: ClientEntityId) {
                self.server_tx
                    .send(ServerMessage::AttackEntity {
                        entity_id: ATTACKER_ID,
                        target_entity_id: defender_entity_id,
                        distance: 0,
                        x: 0.0,
                        y: 0.0,
                        z: 0,
                    })
                    .unwrap();
            }

            fn damage(
                &self,
                defender_entity_id: ClientEntityId,
                is_killed: bool,
                is_immediate: bool,
            ) {
                self.server_tx
                    .send(ServerMessage::DamageEntity {
                        attacker_entity_id: ATTACKER_ID,
                        defender_entity_id,
                        damage: Damage {
                            amount: 4, // The kill flag wins over stale local HP.
                            is_critical: false,
                            apply_hit_stun: false,
                        },
                        is_killed,
                        is_immediate,
                        from_skill: None,
                    })
                    .unwrap();
            }

            fn assert_dead_player_is_joined(&self) {
                let player = self.app.world.entity(self.player);
                assert!(player.contains::<Dead>());
                assert!(player.get::<NextCommand>().unwrap().is_die());
                assert_eq!(player.get::<HealthPoints>().unwrap().hp, 0);
                assert!(player.get::<PendingDamageList>().unwrap().is_empty());
                assert_eq!(player.get::<ClientEntity>().map(|e| e.id), Some(PLAYER_ID));
                let entities = self.app.world.resource::<ClientEntityList>();
                assert_eq!(entities.get(PLAYER_ID), Some(self.player));
                assert_eq!(entities.player_entity_id, Some(PLAYER_ID));
            }
        }

        #[test]
        fn immediate_death_retains_player_identity_until_teleport_and_rejoin() {
            let mut fixture = Fixture::new();
            fixture.damage(PLAYER_ID, true, true);
            fixture.app.update();
            fixture.assert_dead_player_is_joined();

            let zone_id = ZoneId::new(2).unwrap();
            let mut loads = fixture
                .app
                .world
                .resource::<Events<LoadZoneEvent>>()
                .get_reader();
            fixture
                .server_tx
                .send(ServerMessage::Teleport {
                    entity_id: PLAYER_ID,
                    zone_id,
                    x: 100.0,
                    y: 200.0,
                    z: 0.0,
                    run_mode: 1,
                    ride_mode: 0,
                })
                .unwrap();
            fixture.app.update();

            let world = &mut fixture.app.world;
            assert!(world.get::<Dead>(fixture.player).is_some());
            assert!(world.get::<ClientEntity>(fixture.player).is_none());
            assert_eq!(world.resource::<ClientEntityList>().get(PLAYER_ID), None);
            assert_eq!(
                loads
                    .iter(world.resource::<Events<LoadZoneEvent>>())
                    .next()
                    .unwrap()
                    .id,
                zone_id
            );
            assert!(matches!(
                fixture.client_rx.try_recv(),
                Err(tokio::sync::mpsc::error::TryRecvError::Empty)
            ));
            world.send_event(ZoneEvent::Loaded(zone_id));
            fixture.app.update();
            assert!(matches!(
                fixture.client_rx.try_recv(),
                Ok(ClientMessage::JoinZoneRequest)
            ));

            let new_id = ClientEntityId(3);
            fixture.join(new_id, 30);
            let player = fixture.app.world.entity(fixture.player);
            assert!(!player.contains::<Dead>());
            assert!(player.contains::<CollisionPlayer>());
            assert!(player
                .get::<NextCommand>()
                .and_then(|next| next.as_ref())
                .is_some_and(Command::is_stop));
            assert_eq!(player.get::<HealthPoints>().unwrap().hp, 30);
            assert_eq!(player.get::<ClientEntity>().map(|e| e.id), Some(new_id));
            let entities = fixture.app.world.resource::<ClientEntityList>();
            assert_eq!(entities.get(new_id), Some(fixture.player));
            assert_eq!(entities.player_entity_id, Some(new_id));
        }

        #[test]
        fn queued_death_retains_player_identity_after_timeout() {
            let mut fixture = Fixture::new();
            fixture.attack(PLAYER_ID);
            fixture.damage(PLAYER_ID, true, false);
            fixture.app.update();

            let player = fixture.app.world.entity(fixture.player);
            assert!(!player.contains::<Dead>());
            assert_eq!(player.get::<HealthPoints>().unwrap().hp, 100);
            assert!(player
                .get::<PendingDamageList>()
                .unwrap()
                .has_fatal_damage());

            fixture
                .app
                .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(6)));
            fixture.app.update();
            fixture.assert_dead_player_is_joined();
        }

        #[test]
        fn pvp_kill_resolves_when_server_stop_cancels_the_attack() {
            let mut fixture = Fixture::new();
            let remote_id = ClientEntityId(3);
            let world = &mut fixture.app.world;
            let remote = world
                .spawn((
                    ClientEntity::new(remote_id, ClientEntityType::Character),
                    HealthPoints::new(100),
                    PendingDamageList::default(),
                ))
                .id();
            world
                .resource_mut::<ClientEntityList>()
                .add(remote_id, remote);

            for defender_id in [PLAYER_ID, remote_id] {
                fixture.attack(defender_id);
                fixture.damage(defender_id, false, false);
                fixture.damage(defender_id, true, false);
                fixture
                    .server_tx
                    .send(ServerMessage::StopMoveEntity {
                        entity_id: ATTACKER_ID,
                        x: 0.0,
                        y: 0.0,
                        z: 0,
                    })
                    .unwrap();
                fixture.app.update();
            }

            fixture.assert_dead_player_is_joined();
            let world = &fixture.app.world;
            let remote_character = world.entity(remote);
            assert!(remote_character.contains::<Dead>());
            assert!(remote_character.get::<NextCommand>().unwrap().is_die());
            assert_eq!(remote_character.get::<HealthPoints>().unwrap().hp, 0);
            assert!(remote_character
                .get::<PendingDamageList>()
                .unwrap()
                .is_empty());
            assert_eq!(
                world.resource::<ClientEntityList>().get(remote_id),
                Some(remote)
            );
        }

        #[test]
        fn rejoin_discards_queued_damage_from_before_the_teleport() {
            let mut fixture = Fixture::new();
            fixture.attack(PLAYER_ID);
            fixture.damage(PLAYER_ID, true, false);
            fixture.app.update();
            assert!(fixture
                .app
                .world
                .get::<PendingDamageList>(fixture.player)
                .unwrap()
                .has_fatal_damage());

            fixture
                .server_tx
                .send(ServerMessage::Teleport {
                    entity_id: PLAYER_ID,
                    zone_id: ZoneId::new(2).unwrap(),
                    x: 100.0,
                    y: 200.0,
                    z: 0.0,
                    run_mode: 1,
                    ride_mode: 0,
                })
                .unwrap();
            fixture.join(ClientEntityId(3), 30);
            fixture
                .app
                .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(6)));
            fixture.app.update();

            let player = fixture.app.world.entity(fixture.player);
            assert!(!player.contains::<Dead>());
            assert_eq!(player.get::<HealthPoints>().unwrap().hp, 30);
            assert!(player.get::<PendingDamageList>().unwrap().is_empty());
        }

        #[test]
        fn cancelled_npc_kills_still_remove_identity_and_clear_queued_damage() {
            let mut fixture = Fixture::new();
            let targets = [ClientEntityType::Npc, ClientEntityType::Monster]
                .into_iter()
                .enumerate()
                .map(|(index, entity_type)| {
                    let entity_id = ClientEntityId(3 + index);
                    let world = &mut fixture.app.world;
                    let entity = world
                        .spawn((
                            ClientEntity::new(entity_id, entity_type),
                            HealthPoints::new(10),
                            PendingDamageList::default(),
                            GlobalTransform::default(),
                        ))
                        .id();
                    world
                        .resource_mut::<ClientEntityList>()
                        .add(entity_id, entity);
                    fixture.damage(entity_id, false, false);
                    fixture.damage(entity_id, true, false);
                    (entity_id, entity)
                })
                .collect::<Vec<_>>();
            fixture.app.update();

            let world = &mut fixture.app.world;
            for (entity_id, entity) in targets {
                let corpse = world.entity(entity);
                assert!(corpse.contains::<Dead>());
                assert!(corpse.get::<NextCommand>().unwrap().is_die());
                assert_eq!(corpse.get::<HealthPoints>().unwrap().hp, 0);
                assert!(corpse.get::<PendingDamageList>().unwrap().is_empty());
                assert!(!corpse.contains::<ClientEntity>());
                assert_eq!(world.resource::<ClientEntityList>().get(entity_id), None);
            }
            assert_eq!(world.query::<&DamageDigits>().iter(world).count(), 2);
        }
    }

    #[test]
    #[ignore = "requires the extracted assets under rosebrowser/client/data"]
    fn monster_death_plays_motion_and_sound_after_server_removal() -> anyhow::Result<()> {
        check_monster_death(DeathCue::VisibilityRemoval)
    }

    #[test]
    #[ignore = "requires the extracted assets under rosebrowser/client/data"]
    fn monster_death_does_not_wait_for_an_attack_cancelled_by_server_stop() -> anyhow::Result<()> {
        check_monster_death(DeathCue::CancelledSwing)?;
        check_monster_death(DeathCue::ImpactAlreadyPassed)
    }

    #[test]
    #[ignore = "requires the extracted assets under rosebrowser/client/data"]
    fn monster_stops_attacking_but_waits_for_a_real_fatal_impact() -> anyhow::Result<()> {
        check_monster_death(DeathCue::SwingInProgress)?;
        check_monster_death(DeathCue::ProjectileInFlight)
    }

    #[test]
    #[ignore = "requires the extracted assets under rosebrowser/client/data"]
    fn confirmed_player_finisher_uses_server_speed_and_waits_for_contact() -> anyhow::Result<()> {
        check_monster_death(DeathCue::PlayerFinisher)?;
        check_monster_death(DeathCue::PlayerFinisherWithRemoval)
    }

    #[derive(PartialEq, Eq)]
    enum DeathCue {
        VisibilityRemoval,
        CancelledSwing,
        ImpactAlreadyPassed,
        SwingInProgress,
        ProjectileInFlight,
        PlayerFinisher,
        PlayerFinisherWithRemoval,
    }

    fn check_monster_death(cue: DeathCue) -> anyhow::Result<()> {
        use std::{sync::Arc, time::Instant};

        use bevy::{
            asset::{AssetPlugin, LoadState},
            hierarchy::BuildWorldChildren,
            prelude::{AddAsset, AssetServer, Assets, MinimalPlugins},
            time::TimeUpdateStrategy,
        };
        use rose_data::{CharacterMotionAction, EffectBulletMoveType, NpcId, NpcMotionAction};
        use rose_game_common::{
            components::{CharacterGender, Team},
            data::Damage,
        };

        use crate::{
            animation::{RoseAnimationPlugin, SkeletalAnimation, ZmoAsset},
            audio::{AudioSource, SpatialSound},
            components::{
                CharacterModel, DamageDigits, NpcModel, Projectile, ProjectileTarget, SoundCategory,
            },
            events::{ConversationDialogEvent, SpawnProjectileEvent},
            resources::{DamageDigitsSpawner, SoundCache},
            systems::{
                animation_effect_system, command_system, hit_event_system, pending_damage_system,
                sound_trigger_system,
            },
            ui::UiSoundEvent,
            vfs_asset_io::VfsAssetIo,
            Config,
        };

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let vfs = Arc::new(VirtualFilesystem::new(vec![Box::new(
            HostFilesystemDevice::new(root.join("rosebrowser/client/data")),
        )]));
        let data = crate::load_game_data_irose(
            &FilesystemConfig {
                shared_catalogs: root.join("rose-offline/rose-data-json/content"),
                client_catalogs: root.join("rosebrowser/content"),
                ..Default::default()
            },
            &vfs,
        )?;
        let npc_id = NpcId::new(111).unwrap(); // Level 37 Moldie
        let motion_path = data
            .npcs
            .get_npc_action_motion(npc_id, NpcMotionAction::Die)
            .unwrap()
            .path
            .clone();
        let sound_id = data.npcs.get_npc(npc_id).unwrap().die_sound_id.unwrap();
        assert!(vfs.exists(&data.sounds.get_sound(sound_id).unwrap().path));

        let (server_tx, server_message_rx) = crossbeam_channel::unbounded();
        let (client_message_tx, _client_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new();
        app.insert_resource(AssetServer::new(VfsAssetIo::new(vfs)))
            .add_plugins((MinimalPlugins, AssetPlugin::default(), RoseAnimationPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                100,
            )))
            .add_asset::<AudioSource>()
            .insert_resource(DamageDigitsSpawner {
                texture_damage: Default::default(),
                texture_damage_player: Default::default(),
                texture_miss: Default::default(),
                motion: Default::default(),
            })
            .insert_resource(SoundCache::new(data.sounds.len()))
            .insert_resource(data)
            .insert_resource(Config::default())
            .insert_resource(GameConnection {
                client_message_tx,
                server_message_rx,
            })
            .init_resource::<ClientEntityList>()
            .add_state::<AppState>()
            .add_event::<BankEvent>()
            .add_event::<ChatboxEvent>()
            .add_event::<ClientEntityEvent>()
            .add_event::<ConversationDialogEvent>()
            .add_event::<GameConnectionEvent>()
            .add_event::<HitEvent>()
            .add_event::<LoadZoneEvent>()
            .add_event::<MessageBoxEvent>()
            .add_event::<PartyEvent>()
            .add_event::<PersonalStoreEvent>()
            .add_event::<PlayerCommandEvent>()
            .add_event::<QuestTriggerEvent>()
            .add_event::<RoseBrowserEvent>()
            .add_event::<SpawnEffectEvent>()
            .add_event::<SpawnProjectileEvent>()
            .add_event::<UiSoundEvent>()
            .add_event::<UseItemEvent>()
            .add_systems(PreUpdate, game_connection_system)
            .add_systems(
                Update,
                (
                    animation_effect_system,
                    hit_event_system,
                    pending_damage_system,
                    command_system,
                    sound_trigger_system,
                )
                    .chain(),
            );
        let motion = app.world.resource::<AssetServer>().load(motion_path.path());
        let deadline = Instant::now() + Duration::from_secs(5);
        while app
            .world
            .resource::<Assets<ZmoAsset>>()
            .get(&motion)
            .is_none()
        {
            anyhow::ensure!(
                Instant::now() < deadline
                    && app.world.resource::<AssetServer>().get_load_state(&motion)
                        != LoadState::Failed,
                "could not load the Moldie death motion from the VFS"
            );
            app.update();
            std::thread::sleep(Duration::from_millis(5));
        }

        let player_finisher = matches!(
            cue,
            DeathCue::PlayerFinisher | DeathCue::PlayerFinisherWithRemoval
        );
        let removed = matches!(
            cue,
            DeathCue::VisibilityRemoval | DeathCue::PlayerFinisherWithRemoval
        );
        let attacker_id = ClientEntityId(1);
        let attacker = app
            .world
            .spawn((PlayerCharacter, Inventory::default(), Command::with_stop()))
            .id();
        app.world
            .resource_mut::<ClientEntityList>()
            .add(attacker_id, attacker);
        let monster_id = ClientEntityId(2);
        let spawn = || ServerMessage::SpawnEntityMonster {
            entity_id: monster_id,
            npc: Npc::new(npc_id, 0),
            position: Vec3::ZERO,
            team: Team::new(2),
            health: HealthPoints::new(10),
            spawn_command_state: SpawnCommandState::Stop,
            move_mode: MoveMode::Run,
            status_effects: Default::default(),
            owner_entity_id: None,
        };
        server_tx.send(spawn())?;
        app.update();
        let monster = app
            .world
            .resource::<ClientEntityList>()
            .get(monster_id)
            .unwrap();
        let bone = app.world.spawn_empty().id();
        let mut action_motions = enum_map::EnumMap::default();
        action_motions[NpcMotionAction::Die] = motion.clone();
        app.world
            .entity_mut(monster)
            .insert(NpcModel {
                npc_id,
                model_parts: Vec::new(),
                action_motions,
                root_bone_position: Vec3::ZERO,
            })
            .add_child(bone);

        let player_swing = if player_finisher {
            let swing = app.world.resource_mut::<Assets<ZmoAsset>>().add(ZmoAsset {
                num_frames: 20,
                fps: 10,
                frame_events: vec![0, 0, 0, 0, 0, 0, 21],
                interpolation_interval: 0.1,
                bones: Vec::new(),
                animation_texture: None,
            });
            let mut action_motions = enum_map::EnumMap::default();
            action_motions[CharacterMotionAction::Attack] = swing.clone();
            let mut abilities = app.world.get::<AbilityValues>(monster).unwrap().clone();
            abilities.attack_speed = 100;
            let mut stats = EffectivePlayerStats::from_abilities(&abilities, 300.0);
            stats.attack_speed = 300;
            app.world.entity_mut(attacker).insert((
                CharacterModel {
                    gender: CharacterGender::Male,
                    model_parts: Default::default(),
                    action_motions,
                },
                abilities,
                MoveMode::Run,
                MoveSpeed::new(300.0),
                Position::new(Vec3::new(1200.0, 0.0, 0.0)),
                FacingDirection::default(),
                NextCommand::default(),
            ));
            app.world.resource_mut::<ClientEntityList>().player_entity = Some(attacker);
            server_tx.send(ServerMessage::EffectivePlayerStats {
                entity_id: attacker_id,
                stats,
            })?;
            server_tx.send(ServerMessage::EffectivePlayerStats {
                entity_id: monster_id,
                stats: EffectivePlayerStats {
                    attack_speed: 20,
                    ..stats
                },
            })?;
            Some(swing)
        } else {
            None
        };

        let projectile = (cue == DeathCue::ProjectileInFlight).then(|| {
            app.world
                .spawn(Projectile {
                    target: ProjectileTarget::Entity { entity: monster },
                    source: attacker,
                    effect_id: None,
                    skill_id: None,
                    sound_id: None,
                    move_type: EffectBulletMoveType::Linear,
                    move_speed: 15.0,
                    parabola: None,
                    apply_damage: true,
                })
                .id()
        });
        if matches!(
            cue,
            DeathCue::ImpactAlreadyPassed | DeathCue::SwingInProgress
        ) {
            let swing = app.world.resource_mut::<Assets<ZmoAsset>>().add(ZmoAsset {
                num_frames: 20,
                fps: 10,
                frame_events: vec![0, 0, 21], // Weapon impact, then a long recovery.
                interpolation_interval: 0.1,
                bones: Vec::new(),
                animation_texture: None,
            });
            app.world.entity_mut(attacker).insert((
                Command::with_attack(monster),
                SkeletalAnimation::once(swing),
            ));
            if cue == DeathCue::ImpactAlreadyPassed {
                for _ in 0..5 {
                    app.update();
                }
                let swing = app.world.get::<SkeletalAnimation>(attacker).unwrap();
                assert!(swing.current_frame_index() > 2 && !swing.completed());
            }
        }
        app.world
            .entity_mut(monster)
            .insert(Command::with_attack(attacker));

        if cue == DeathCue::CancelledSwing || player_finisher {
            // The final attack is queued but has not started yet when the stop arrives.
            server_tx.send(ServerMessage::AttackEntity {
                entity_id: attacker_id,
                target_entity_id: monster_id,
                distance: 0,
                x: 0.0,
                y: 0.0,
                z: 0,
            })?;
        }
        server_tx.send(ServerMessage::DamageEntity {
            attacker_entity_id: attacker_id,
            defender_entity_id: monster_id,
            damage: Damage {
                amount: 4, // The confirmed kill wins over a stale local HP estimate of 10.
                is_critical: false,
                apply_hit_stun: false,
            },
            is_killed: true,
            is_immediate: false,
            from_skill: None,
        })?;
        if cue != DeathCue::VisibilityRemoval {
            server_tx.send(ServerMessage::StopMoveEntity {
                entity_id: attacker_id,
                x: 0.0,
                y: 0.0,
                z: 0,
            })?;
        }
        if removed {
            server_tx.send(ServerMessage::RemoveEntities {
                entity_ids: vec![monster_id],
            })?;
            server_tx.send(spawn())?;
        }
        app.update();
        if let Some(swing) = player_swing {
            assert_eq!(
                app.world
                    .get::<EffectivePlayerStats>(attacker)
                    .unwrap()
                    .attack_speed,
                300
            );
            assert!(app.world.get::<EffectivePlayerStats>(monster).is_none());
            assert!(app.world.get::<Dead>(monster).is_none());
            assert_eq!(app.world.get::<HealthPoints>(monster).unwrap().hp, 10);
            assert_eq!(
                app.world.get::<DetachedWeaponTarget>(monster).is_some(),
                removed
            );
            // Deferred commands can queue the final swing for the following update.
            if app
                .world
                .get::<Command>(attacker)
                .is_some_and(Command::is_stop)
            {
                app.update();
            }
            let command = app.world.get::<Command>(attacker);
            assert!(
                matches!(command, Some(Command::Attack(attack)) if attack.target == monster && attack.final_swing),
                "expected one last swing, got {command:?}"
            );
            assert_eq!(
                app.world
                    .get::<SkeletalAnimation>(attacker)
                    .unwrap()
                    .motion()
                    .id(),
                swing.id()
            );
            assert!(app
                .world
                .get::<NextCommand>(attacker)
                .unwrap()
                .as_ref()
                .is_some_and(Command::is_stop));
            // Frame 6 cannot be reached in four ticks at the fallback rate (100%).
            for _ in 0..4 {
                app.update();
                if app.world.get::<Dead>(monster).is_some() {
                    break;
                }
            }
            assert!(
                app.world
                    .get::<SkeletalAnimation>(attacker)
                    .unwrap()
                    .current_frame_index()
                    >= 6
            );
        }
        if matches!(
            cue,
            DeathCue::SwingInProgress | DeathCue::ProjectileInFlight
        ) {
            assert!(app.world.get::<Dead>(monster).is_none());
            assert!(app.world.get::<Command>(monster).unwrap().is_stop());
            assert_eq!(app.world.get::<HealthPoints>(monster).unwrap().hp, 10);
            if let Some(projectile) = projectile {
                // The in-flight projectile reaches the target after the attacker has stopped.
                app.world.despawn(projectile);
                app.world
                    .send_event(HitEvent::with_weapon(attacker, monster, None, None));
            }
            for _ in 0..5 {
                app.update();
                if app.world.get::<Dead>(monster).is_some() {
                    break;
                }
            }
        }

        let replacement = app.world.resource::<ClientEntityList>().get(monster_id);
        if removed {
            assert!(replacement.is_some_and(|entity| entity != monster));
        } else {
            assert!(replacement.is_none(), "the fatal hit was left pending");
        }
        assert!(app.world.get::<ClientEntity>(monster).is_none());
        assert!(app.world.get::<Dead>(monster).is_some());
        // In the stop case, the death command is inserted by an Update system.
        if !app.world.get::<Command>(monster).unwrap().is_die() {
            app.update();
        }
        assert!(app.world.get::<Command>(monster).unwrap().is_die());
        assert_eq!(app.world.get::<HealthPoints>(monster).unwrap().hp, 0);
        if cue != DeathCue::VisibilityRemoval {
            let mut digits = app.world.query::<&DamageDigits>();
            assert_eq!(
                digits
                    .iter(&app.world)
                    .filter(|digit| digit.damage == 4)
                    .count(),
                1
            );
        }
        assert_eq!(
            app.world
                .get::<SkeletalAnimation>(monster)
                .unwrap()
                .motion()
                .id(),
            motion.id()
        );
        assert!(app.world.resource::<SoundCache>().get(sound_id).is_some());

        app.update();
        assert!(
            app.world
                .get::<SkeletalAnimation>(monster)
                .unwrap()
                .current_frame_index()
                > 0
        );
        assert!(app.world.get_entity(bone).is_some());
        for _ in 0..100 {
            if app.world.get_entity(monster).is_none() {
                break;
            }
            app.update();
        }
        assert!(app.world.get_entity(monster).is_none());
        assert!(app.world.get_entity(monster).is_none());
        if player_finisher {
            assert!(app.world.get::<Command>(attacker).unwrap().is_stop());
        }
        assert_eq!(
            app.world.resource::<ClientEntityList>().get(monster_id),
            replacement
        );
        assert!(replacement.is_none_or(|entity| app.world.get::<Dead>(entity).is_none()));
        let mut sounds = app.world.query::<(&SpatialSound, &SoundCategory)>();
        assert_eq!(
            sounds
                .iter(&app.world)
                .filter(|(_, category)| matches!(category, SoundCategory::NpcSounds))
                .count(),
            1
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires the extracted assets under rosebrowser/client/data"]
    fn confirmed_buffs_are_displayed_without_an_impact_animation() -> anyhow::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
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
        let abilities = data.ability_value_calculator.calculate(
            &CharacterInfo {
                name: "Buff fixture".into(),
                gender: CharacterGender::Male,
                race: 0,
                birth_stone: 0,
                job: 0,
                face: 0,
                hair: 0,
                rank: 0,
                fame: 0,
                fame_b: 0,
                fame_g: 0,
                revive_zone_id: ZoneId::new(1).unwrap(),
                revive_position: Vec3::ZERO,
                unique_id: 1,
            },
            &Level::new(10),
            &Equipment::default(),
            &BasicStats::default(),
            &SkillList::default(),
            &StatusEffects::default(),
        );
        let (server_tx, server_message_rx) = crossbeam_channel::unbounded();
        let (client_message_tx, _client_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new();
        app.add_state::<AppState>()
            .init_resource::<Time>()
            .init_resource::<ClientEntityList>()
            .insert_resource(data)
            .insert_resource(GameConnection {
                client_message_tx,
                server_message_rx,
            })
            .add_event::<BankEvent>()
            .add_event::<ChatboxEvent>()
            .add_event::<ClientEntityEvent>()
            .add_event::<GameConnectionEvent>()
            .add_event::<LoadZoneEvent>()
            .add_event::<MessageBoxEvent>()
            .add_event::<PartyEvent>()
            .add_event::<PersonalStoreEvent>()
            .add_event::<PlayerCommandEvent>()
            .add_event::<QuestTriggerEvent>()
            .add_event::<RoseBrowserEvent>()
            .add_event::<SpawnEffectEvent>()
            .add_event::<AnimationFrameEvent>()
            .add_event::<HitEvent>()
            .add_event::<UseItemEvent>()
            .add_systems(PreUpdate, game_connection_system)
            .add_systems(
                Update,
                (pending_skill_effect_system, visible_status_effects_system).chain(),
            );

        let ids = [ClientEntityId(42), ClientEntityId(43)];
        let [player, nearby] = ids.map(|id| {
            let entity = app
                .world
                .spawn((
                    Command::with_stop(),
                    NextCommand::with_stop(),
                    abilities.clone(),
                    HealthPoints::new(abilities.get_max_health()),
                    MoveSpeed::new(abilities.get_run_speed()),
                    PendingSkillEffectList::default(),
                    PendingSkillTargetList::default(),
                    StatusEffects::default(),
                    VisibleStatusEffects::default(),
                ))
                .id();
            app.world.resource_mut::<ClientEntityList>().add(id, entity);
            entity
        });
        app.world.entity_mut(player).insert(PlayerCharacter);
        app.world.resource_mut::<ClientEntityList>().player_entity = Some(player);

        let speed = StatusEffectType::IncreaseMoveSpeed;
        let avoid = StatusEffectType::IncreaseAvoid;
        let effect = |entity_id, caster_entity_id, skill, effect_success, is_immediate| {
            ServerMessage::ApplySkillEffect {
                entity_id,
                caster_entity_id,
                caster_intelligence: 100,
                skill_id: SkillId::new(skill).unwrap(),
                effect_success,
                is_immediate,
            }
        };
        server_tx.send(effect(ids[0], ids[0], 3108, [true, true], true))?;
        server_tx.send(effect(ids[1], ids[1], 3108, [true, false], false))?;
        app.update();
        for (entity, got_avoid) in [(player, true), (nearby, false)] {
            let status = app.world.get::<StatusEffects>(entity).unwrap();
            assert_eq!(status.active[speed].as_ref().unwrap().id.get(), 46);
            assert_eq!(status.active[avoid].is_some(), got_avoid);
            assert!(app
                .world
                .get::<VisibleStatusEffects>(entity)
                .unwrap()
                .effects[speed]
                .is_some());
            assert!(app
                .world
                .get::<PendingSkillEffectList>(entity)
                .unwrap()
                .is_empty());
            assert!(app
                .world
                .get::<PendingSkillTargetList>(entity)
                .unwrap()
                .is_empty());
        }

        let first_avoid = app
            .world
            .get::<StatusEffects>(player)
            .unwrap()
            .get_status_effect_value(avoid);
        app.world
            .get_mut::<AbilityValues>(player)
            .unwrap()
            .adjust
            .avoid = 800;
        server_tx.send(effect(ids[0], ids[0], 3108, [true, true], true))?;
        app.update();
        assert_eq!(
            app.world
                .get::<StatusEffects>(player)
                .unwrap()
                .get_status_effect_value(avoid),
            first_avoid
        );

        let clear = |entity_id| ServerMessage::UpdateStatusEffects {
            entity_id,
            status_effects: Default::default(),
            updated_values: Vec::new(),
        };
        // The second buff and its removal can arrive in the same receive batch.
        server_tx.send(effect(ids[1], ids[1], 3108, [true, true], true))?;
        for entity_id in ids {
            server_tx.send(clear(entity_id))?;
        }
        app.update();
        for entity in [player, nearby] {
            let status = app.world.get::<StatusEffects>(entity).unwrap();
            assert!(status.active[speed].is_none() && status.active[avoid].is_none());
            assert!(app
                .world
                .get::<VisibleStatusEffects>(entity)
                .unwrap()
                .effects[speed]
                .is_none());
        }

        // Ordinary Power Support is visible even if the caster and impact queue are absent.
        app.world
            .entity_mut(player)
            .remove::<PendingSkillEffectList>();
        let power = StatusEffectType::IncreaseAttackPower;
        server_tx.send(effect(
            ids[0],
            ClientEntityId(44),
            1021,
            [true, false],
            false,
        ))?;
        app.update();
        assert_eq!(
            app.world.get::<StatusEffects>(player).unwrap().active[power]
                .as_ref()
                .unwrap()
                .id
                .get(),
            18
        );
        assert!(app
            .world
            .get::<VisibleStatusEffects>(player)
            .unwrap()
            .effects[power]
            .is_some());
        assert!(app.world.get::<PendingSkillEffectList>(player).is_none());

        // The visible caster's impact must not resurrect a status already removed.
        app.world
            .entity_mut(player)
            .insert(PendingSkillEffectList::default());
        let hit = StatusEffectType::IncreaseHit;
        server_tx.send(ServerMessage::CastSkillTargetEntity {
            entity_id: ids[1],
            skill_id: SkillId::new(1221).unwrap(),
            target_entity_id: ids[0],
            target_distance: 0.0,
            target_position: Vec3::ZERO.truncate(),
            cast_motion_id: None,
        })?;
        server_tx.send(effect(ids[0], ids[1], 1221, [true, false], false))?;
        app.update();
        assert!(app.world.get::<StatusEffects>(player).unwrap().active[hit].is_some());
        assert!(app
            .world
            .get::<VisibleStatusEffects>(player)
            .unwrap()
            .effects[hit]
            .is_some());
        assert_eq!(
            app.world
                .get::<PendingSkillTargetList>(nearby)
                .unwrap()
                .len(),
            1
        );
        server_tx.send(clear(ids[0]))?;
        app.world.send_event(AnimationFrameEvent::new(
            nearby,
            AnimationEventFlags::APPLY_PENDING_SKILL_EFFECT,
        ));
        app.update();
        assert_eq!(
            app.world.resource_mut::<Events<HitEvent>>().drain().count(),
            1
        );
        for kind in [power, hit] {
            assert!(app.world.get::<StatusEffects>(player).unwrap().active[kind].is_none());
            assert!(app
                .world
                .get::<VisibleStatusEffects>(player)
                .unwrap()
                .effects[kind]
                .is_none());
        }

        // Dungeon hazards use a direct status packet rather than a skill cast.
        let slow = StatusEffectType::DecreaseMoveSpeed;
        server_tx.send(ServerMessage::Dungeon(DungeonServerMessage::Status {
            entity_id: ids[0],
            status_id: 15,
            value: 120,
            duration_ms: 5000,
        }))?;
        app.update();
        assert_eq!(
            app.world
                .get::<StatusEffects>(player)
                .unwrap()
                .get_status_effect_value(slow),
            Some(120)
        );
        server_tx.send(clear(ids[0]))?;
        app.update();
        assert!(app.world.get::<StatusEffects>(player).unwrap().active[slow].is_none());

        let disguise = StatusEffectType::Disguise;
        server_tx.send(effect(ids[0], ids[0], 1841, [true, false], false))?;
        app.update();
        let effects = app.world.get::<StatusEffects>(player).unwrap();
        let active = effects.active[disguise].clone().unwrap();
        assert_eq!(active.id.get(), 33);
        assert!(effects.expire_times[disguise].is_some());

        let mut status_effects = enum_map::EnumMap::default();
        status_effects[disguise] = Some(active);
        server_tx.send(ServerMessage::UpdateStatusEffects {
            entity_id: ids[1],
            status_effects,
            updated_values: Vec::new(),
        })?;
        app.update();
        assert!(app.world.get::<StatusEffects>(nearby).unwrap().active[disguise].is_some());
        server_tx.send(clear(ids[1]))?;
        app.update();
        assert!(app.world.get::<StatusEffects>(nearby).unwrap().active[disguise].is_none());
        Ok(())
    }

    #[test]
    fn local_chat_replaces_only_the_speakers_bubble() {
        let mut world = World::new();
        world.init_resource::<Events<ChatboxEvent>>();
        let mut queue = CommandQueue::default();
        let (first, second) = {
            let mut commands = Commands::new(&mut queue, &world);
            let first = commands.spawn(ClientEntityName::new("Rose".into())).id();
            let second = commands.spawn(ClientEntityName::new("Rose".into())).id();
            queue_local_chat(&mut commands, first, "First message".into());
            queue_local_chat(&mut commands, second, "Other speaker".into());
            queue_local_chat(&mut commands, first, "Latest message".into());
            (first, second)
        };
        queue.apply(&mut world);

        assert_eq!(
            world.get::<ChatBubble>(first).unwrap().text,
            "Latest message"
        );
        assert_eq!(
            world.get::<ChatBubble>(second).unwrap().text,
            "Other speaker"
        );
    }

    #[test]
    fn say_uses_the_badge_from_a_sender_spawned_in_the_same_batch() {
        let mut world = World::new();
        world.init_resource::<Events<ChatboxEvent>>();
        let mut queue = CommandQueue::default();
        let senders = [
            ("Rose", Some(StaffRole::Admin)),
            ("Iris", Some(StaffRole::Support)),
            ("[ADMIN] Ordinary", None),
        ];
        {
            let mut commands = Commands::new(&mut queue, &world);
            for (name, role) in senders {
                let mut sender = commands.spawn(ClientEntityName::new(name.into()));
                if let Some(role) = role {
                    sender.insert(StaffBadge(role));
                }
                let sender = sender.id();
                queue_local_chat(&mut commands, sender, "Hello".into());
            }
        }
        queue.apply(&mut world);

        let mut events = world.resource_mut::<Events<ChatboxEvent>>();
        let mut events = events.drain();
        for (expected_name, expected_role) in senders {
            assert!(matches!(
                events.next(),
                Some(ChatboxEvent::Say(name, text, role))
                    if name == expected_name && text == "Hello" && role == expected_role
            ));
        }
        assert!(events.next().is_none());
    }
}
