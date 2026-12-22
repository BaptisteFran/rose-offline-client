use bevy::{
    ecs::query::WorldQuery,
    prelude::{
        Assets, Commands, Entity, EventReader, GlobalTransform, Or, Query, Res, ResMut, Time, With,
    },
};

use rose_data::{AnimationEventFlags, SkillId};
use rose_game_common::{components::HealthPoints, data::Damage};

use crate::{
    animation::{SkeletalAnimation, ZmoAsset},
    components::{
        CharacterModel, ClientEntity, ClientEntityType, Command, CommandCastSkillState, Dead,
        DetachedWeaponTarget, ModelHeight, NextCommand, PendingDamageList, Projectile,
        ProjectileTarget, Vehicle,
    },
    events::SpawnProjectileEvent,
    resources::{ClientEntityList, DamageDigitsSpawner, GameData},
};

// After 5 seconds, expire pending damage and apply immediately
const MAX_DAMAGE_AGE: f32 = 5.0;

#[derive(WorldQuery)]
#[world_query(mutable)]
pub struct DamageTarget<'w> {
    entity: Entity,
    client_entity: Option<&'w ClientEntity>,
    health_points: &'w mut HealthPoints,
    pending_damage_list: &'w mut PendingDamageList,
    transform: Option<&'w GlobalTransform>,
    model_height: Option<&'w ModelHeight>,
}

fn apply_damage(
    commands: &mut Commands,
    target: &mut DamageTargetItem,
    damage: Damage,
    is_killed: bool,
    client_entity_list: &mut ClientEntityList,
) {
    if is_killed || target.health_points.hp < damage.amount as i32 {
        target.health_points.hp = 0;
    } else {
        target.health_points.hp -= damage.amount as i32;
    }

    if is_killed {
        let mut entity = commands.entity(target.entity);
        entity
            .insert((Dead, NextCommand::with_die()))
            .remove::<DetachedWeaponTarget>();

        // Like an animated hit, a fatal fallback hit leaves characters joined until they leave the zone.
        if let Some(client) = target
            .client_entity
            .filter(|client| client.entity_type != ClientEntityType::Character)
        {
            entity.remove::<ClientEntity>();
            client_entity_list.remove(client.id);
        }
    }
}

fn matches_impact(command: &Command, defender: Entity, skill_id: Option<SkillId>) -> bool {
    match command {
        Command::Attack(attack) => skill_id.is_none() && attack.target == defender,
        // Area skills may damage multiple defenders, not just the command's target.
        Command::CastSkill(cast) => skill_id == Some(cast.skill_id),
        _ => false,
    }
}

pub fn pending_damage_system(
    mut commands: Commands,
    mut query_target: Query<DamageTarget, Or<(With<ClientEntity>, With<DetachedWeaponTarget>)>>,
    query_attacker: Query<(
        &Command,
        Option<&NextCommand>,
        Option<&Vehicle>,
        Option<&CharacterModel>,
    )>,
    query_motion: Query<&SkeletalAnimation>,
    query_projectile: Query<&Projectile>,
    mut projectile_events: EventReader<SpawnProjectileEvent>,
    dead_entities: Query<(), With<Dead>>,
    time: Res<Time>,
    motions: Res<Assets<ZmoAsset>>,
    game_data: Res<GameData>,
    damage_digits: Res<DamageDigitsSpawner>,
    mut client_entity_list: ResMut<ClientEntityList>,
) {
    let delta_time = time.delta_seconds();
    // These projectiles may still be deferred Bevy spawns in this Update.
    let spawning_projectiles: Vec<_> = projectile_events.iter().collect();
    let can_play_impact = |attacker, defender, skill_id| {
        let matches_projectile = |source, target, projectile_skill, apply_damage| {
            apply_damage
                && source == attacker
                && projectile_skill == skill_id
                && matches!(target, ProjectileTarget::Entity { entity } if entity == defender)
        };
        if query_projectile.iter().any(|projectile| {
            matches_projectile(
                projectile.source,
                projectile.target,
                projectile.skill_id,
                projectile.apply_damage,
            )
        }) || spawning_projectiles.iter().any(|projectile| {
            matches_projectile(
                projectile.source,
                projectile.target,
                projectile.source_skill_id,
                projectile.apply_damage,
            )
        }) {
            return true;
        }

        let Ok((active, next, vehicle, _)) = query_attacker.get(attacker) else {
            return false;
        };
        let next = next.and_then(|next| next.as_ref());
        if next.is_some_and(|command| matches_impact(command, defender, skill_id)) {
            return true;
        }
        if !matches_impact(active, defender, skill_id) {
            return false;
        }
        if let Command::CastSkill(cast) = active {
            if cast.cast_skill_state != CommandCastSkillState::Action {
                return cast.ready_action || !next.is_some_and(Command::is_stop);
            }
        }

        let flags = if skill_id.is_some() {
            AnimationEventFlags::EFFECT_SKILL_HIT
                | AnimationEventFlags::EFFECT_SKILL_FIRE_BULLET
                | AnimationEventFlags::EFFECT_SKILL_ACTION
        } else {
            AnimationEventFlags::EFFECT_WEAPON_ATTACK_HIT
                | AnimationEventFlags::EFFECT_WEAPON_FIRE_BULLET
        };
        std::iter::once(attacker)
            .chain(vehicle.map(|vehicle| vehicle.driver_model_entity))
            .filter_map(|entity| query_motion.get(entity).ok())
            .any(|animation| {
                !animation.completed()
                    && motions.get(animation.motion()).is_none_or(|motion| {
                        animation.has_remaining_frame_event(motion, |event| {
                            game_data
                                .animation_event_flags
                                .get(event as usize)
                                .is_some_and(|event_flags| event_flags.intersects(flags))
                        })
                    })
            })
    };

    for mut target in query_target.iter_mut() {
        let is_npc = target.client_entity.is_none_or(|client| {
            matches!(
                client.entity_type,
                ClientEntityType::Monster | ClientEntityType::Npc
            )
        });
        let mut i = 0;
        while i < target.pending_damage_list.len() {
            let pending_damage = &mut target.pending_damage_list[i];
            pending_damage.age += delta_time;

            // An authoritative NPC kill cannot wait for an attack that has been
            // cancelled (usually by the server's stop after a killing blow).
            let orphaned_kill = pending_damage.is_kill
                && is_npc
                && !pending_damage.is_immediate
                && pending_damage.attacker.is_some_and(|attacker| {
                    !can_play_impact(
                        attacker,
                        target.entity,
                        pending_damage.from_skill.map(|(skill, _)| skill),
                    )
                });
            let expired = pending_damage.age > MAX_DAMAGE_AGE
                || pending_damage
                    .attacker
                    .is_none_or(|attacker| dead_entities.contains(attacker));
            if orphaned_kill
                && !expired
                && pending_damage.is_delayed_weapon_kill()
                && !pending_damage.final_swing_queued
            {
                // The server can send Attack -> lethal Damage -> Stop in one batch.
                // If that stop overtook the local swing, present that one confirmed hit,
                // without reviving the repeat-attack command or replacing another action.
                if let Some(attacker) = pending_damage.attacker.filter(|attacker| {
                    Some(*attacker) == client_entity_list.player_entity
                        && query_attacker
                            .get(*attacker)
                            .is_ok_and(|(active, next, _, model)| {
                                model.is_some()
                                    && next.is_some_and(|next| {
                                        next.as_ref().is_none_or(Command::is_stop)
                                    })
                                    && match active {
                                        Command::Stop => true,
                                        Command::Move(movement) => {
                                            movement.target == Some(target.entity)
                                        }
                                        Command::Attack(attack) => {
                                            attack.target == target.entity && !attack.final_swing
                                        }
                                        _ => false,
                                    }
                            })
                }) {
                    pending_damage.final_swing_queued = true;
                    commands
                        .entity(attacker)
                        .insert(NextCommand::with_attack(target.entity));
                    i += 1;
                    continue;
                }
            }
            if pending_damage.is_immediate || orphaned_kill || expired {
                let pending_damage = target.pending_damage_list.remove(i);
                apply_damage(
                    &mut commands,
                    &mut target,
                    pending_damage.damage,
                    pending_damage.is_kill,
                    &mut client_entity_list,
                );
                if is_npc && pending_damage.is_kill {
                    if let Some(transform) = target.transform {
                        damage_digits.spawn(
                            &mut commands,
                            transform,
                            target.model_height.map_or(1.8, |height| height.height),
                            pending_damage.damage.amount,
                            false,
                        );
                    }
                    target.pending_damage_list.clear();
                    break;
                }
            } else {
                i += 1;
            }
        }
    }
}
