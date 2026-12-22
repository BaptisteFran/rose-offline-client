use std::time::{Duration, Instant};

use bevy::{
    ecs::query::WorldQuery,
    prelude::{Entity, EventReader, EventWriter, Mut, Query, Res, Time, World},
};

use rose_data::{
    AbilityType, AnimationEventFlags, SkillData, SkillId, StatusEffectId, StatusEffectType,
};
use rose_game_common::components::{
    AbilityValues, HealthPoints, ManaPoints, MoveSpeed, StatusEffects,
};

use crate::{
    animation::AnimationFrameEvent,
    bundles::ability_values_get_value,
    components::{PendingSkillEffectList, PendingSkillTargetList},
    events::HitEvent,
    resources::GameData,
};

#[derive(WorldQuery)]
#[world_query(mutable)]
struct SkillStatusTarget<'w> {
    ability_values: &'w AbilityValues,
    health_points: Option<&'w HealthPoints>,
    mana_points: Option<&'w ManaPoints>,
    move_speed: Option<&'w MoveSpeed>,
    status_effects: &'w mut StatusEffects,
}

#[derive(WorldQuery)]
#[world_query(mutable)]
pub struct SkillEffectTarget<'w> {
    entity: Entity,
    ability_values: &'w AbilityValues,
    health_points: &'w mut HealthPoints,
    mana_points: Option<&'w mut ManaPoints>,
    pending_skill_effect_list: &'w mut PendingSkillEffectList,
}

fn apply_timed_skill_effects(
    skill_data: &SkillData,
    game_data: &GameData,
    now: Instant,
    target: &mut SkillStatusTargetItem,
    caster_intelligence: i32,
    effect_success: [bool; 2],
) {
    for (skill_effect_index, success) in effect_success.iter().enumerate() {
        if !success {
            continue;
        }

        let status_effect_data = skill_data
            .status_effects
            .get(skill_effect_index)
            .and_then(|x| x.as_ref())
            .and_then(|status_effect_id| {
                game_data
                    .status_effects
                    .get_status_effect(*status_effect_id)
            });
        if let Some(status_effect_data) = status_effect_data {
            let adjust_value = if matches!(
                status_effect_data.status_effect_type,
                StatusEffectType::AdditionalDamageRate
            ) {
                skill_data.power as i32
            } else if let Some(skill_add_ability) =
                skill_data.add_ability[skill_effect_index].as_ref()
            {
                // Match the server and IngStatus.applySkill: recasts scale from the
                // pre-buff ability value, not the value after the current buff.
                let values = target.ability_values;
                let ability_value = match skill_add_ability.ability_type {
                    AbilityType::Attack => values.get_base_attack_power(),
                    AbilityType::Defence => values.get_base_defence(),
                    AbilityType::Hit => values.get_base_hit(),
                    AbilityType::Resistance => values.get_base_resistance(),
                    AbilityType::Avoid => values.get_base_avoid(),
                    AbilityType::Speed => values.get_base_run_speed() as i32,
                    AbilityType::AttackSpeed => values.get_base_attack_speed(),
                    AbilityType::Critical => values.get_base_critical(),
                    AbilityType::MaxHealth => values.get_base_max_health(),
                    AbilityType::MaxMana => values.get_base_max_mana(),
                    ability_type => ability_values_get_value(
                        ability_type,
                        values,
                        None,
                        None,
                        target.health_points,
                        None,
                        None,
                        target.mana_points,
                        target.move_speed,
                        None,
                        None,
                        None,
                        None,
                        None,
                    )
                    .unwrap_or_default(),
                };

                game_data
                    .ability_value_calculator
                    .calculate_skill_adjust_value(
                        skill_add_ability,
                        caster_intelligence,
                        ability_value,
                    )
            } else {
                0
            };

            target.status_effects.apply_status_effect(
                status_effect_data,
                now + skill_data.status_effect_duration,
                adjust_value,
            );
        }
    }
}

fn apply_instant_abilities(
    skill_data: &SkillData,
    game_data: &GameData,
    target: &mut SkillEffectTargetItem,
    caster_intelligence: i32,
    effect_success: [bool; 2],
) {
    for (skill_effect_index, success) in effect_success.iter().enumerate() {
        if !success {
            continue;
        }

        let add_ability = skill_data
            .add_ability
            .get(skill_effect_index)
            .and_then(|x| x.as_ref());
        if let Some(add_ability) = add_ability {
            match add_ability.ability_type {
                AbilityType::Health => {
                    target.health_points.hp = i32::min(
                        target.ability_values.get_max_health(),
                        target.health_points.hp
                            + game_data
                                .ability_value_calculator
                                .calculate_skill_adjust_value(
                                    add_ability,
                                    caster_intelligence,
                                    target.health_points.hp,
                                ),
                    );
                }
                AbilityType::Mana => {
                    if let Some(mana_points) = target.mana_points.as_mut() {
                        mana_points.mp = i32::min(
                            target.ability_values.get_max_mana(),
                            mana_points.mp + add_ability.value,
                        );
                    }
                }
                AbilityType::Stamina | AbilityType::Money => {
                    log::warn!(
                        "Unimplemented skill status effect add ability_type {:?}, value {}",
                        add_ability.ability_type,
                        add_ability.value
                    )
                }
                _ => {}
            }
        }
    }
}

pub(super) fn apply_received_skill_effect(
    world: &mut World,
    target_entity: Entity,
    skill_id: SkillId,
    caster_intelligence: i32,
    effect_success: [bool; 2],
    is_immediate: bool,
) {
    if !effect_success.iter().any(|success| *success) {
        return;
    }
    let now = world
        .resource::<Time>()
        .last_update()
        .unwrap_or_else(Instant::now);
    world.resource_scope(|world, game_data: Mut<GameData>| {
        let Some(skill_data) = game_data.skills.get_skill(skill_id) else {
            return;
        };
        let mut query = world.query::<SkillStatusTarget>();
        if let Ok(mut target) = query.get_mut(world, target_entity) {
            apply_timed_skill_effects(
                skill_data,
                &game_data,
                now,
                &mut target,
                caster_intelligence,
                effect_success,
            );
        }
        if is_immediate {
            let mut query = world.query::<SkillEffectTarget>();
            if let Ok(mut target) = query.get_mut(world, target_entity) {
                apply_instant_abilities(
                    skill_data,
                    &game_data,
                    &mut target,
                    caster_intelligence,
                    effect_success,
                );
            }
        }
    });
}

pub(super) fn apply_received_status(
    world: &mut World,
    entity: Entity,
    status_id: StatusEffectId,
    value: i32,
    duration: Duration,
) {
    let now = world
        .resource::<Time>()
        .last_update()
        .unwrap_or_else(Instant::now);
    world.resource_scope(|world, game_data: Mut<GameData>| {
        if let (Some(mut effects), Some(data)) = (
            world.get_mut::<StatusEffects>(entity),
            game_data.status_effects.get_status_effect(status_id),
        ) {
            effects.apply_status_effect(data, now + duration, value);
        }
    });
}

pub fn pending_skill_effect_system(
    mut query_caster: Query<(Entity, &mut PendingSkillTargetList)>,
    mut query_target: Query<SkillEffectTarget>,
    mut animation_frame_events: EventReader<AnimationFrameEvent>,
    mut hit_events: EventWriter<HitEvent>,
    game_data: Res<GameData>,
) {
    // Only the impact flash and instant ability changes wait for the animation.
    for event in animation_frame_events.iter() {
        if !event
            .flags
            .contains(AnimationEventFlags::APPLY_PENDING_SKILL_EFFECT)
        {
            continue;
        }

        if let Ok((caster_entity, mut caster_pending_skill_target_list)) =
            query_caster.get_mut(event.entity)
        {
            // Find all our skill targets
            for pending_skill_target in caster_pending_skill_target_list.drain(..) {
                if let Ok(mut target) = query_target.get_mut(pending_skill_target.defender_entity) {
                    // Apply any skill affects from caster_entity
                    let mut i = 0;
                    while i < target.pending_skill_effect_list.len() {
                        if target.pending_skill_effect_list[i].caster_entity != Some(caster_entity)
                        {
                            i += 1;
                            continue;
                        }

                        let pending_skill_effect = target
                            .pending_skill_effect_list
                            .pending_skill_effects
                            .remove(i);

                        if let Some(skill_data) =
                            game_data.skills.get_skill(pending_skill_effect.skill_id)
                        {
                            hit_events.send(HitEvent::with_skill_effect(
                                event.entity,
                                target.entity,
                                pending_skill_effect.skill_id,
                                None,
                            ));

                            apply_instant_abilities(
                                skill_data,
                                &game_data,
                                &mut target,
                                pending_skill_effect.caster_intelligence,
                                pending_skill_effect.effect_success,
                            );
                        }
                    }
                }
            }
        }
    }
}
