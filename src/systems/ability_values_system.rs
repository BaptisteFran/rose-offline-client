use bevy::prelude::{
    Changed, DetectChanges, Entity, Or, ParamSet, Query, Ref, RemovedComponents, Res,
};

use rose_game_common::components::{
    AbilityValues, BasicStats, CharacterInfo, EffectivePlayerStats, Equipment, HealthPoints, Level,
    ManaPoints, MoveMode, MoveSpeed, Npc, SkillList, StatusEffects,
};

use crate::{resources::GameData, rosebrowser_features::achievement_titles::TitleBonuses};

pub fn ability_values_system(
    mut query_set: ParamSet<(
        Query<
            (
                &mut AbilityValues,
                &CharacterInfo,
                &Level,
                &Equipment,
                &BasicStats,
                &SkillList,
                &StatusEffects,
                Option<&TitleBonuses>,
            ),
            Or<(
                Changed<CharacterInfo>,
                Changed<Level>,
                Changed<Equipment>,
                Changed<BasicStats>,
                Changed<SkillList>,
                Changed<StatusEffects>,
                Changed<TitleBonuses>,
            )>,
        >,
        Query<
            (&mut AbilityValues, &Npc, &StatusEffects),
            Or<(Changed<Npc>, Changed<StatusEffects>)>,
        >,
        Query<(
            Entity,
            &mut AbilityValues,
            Ref<MoveMode>,
            &mut MoveSpeed,
            &mut HealthPoints,
            Option<&mut ManaPoints>,
            Option<Ref<EffectivePlayerStats>>,
        )>,
    )>,
    mut removed_effective_stats: RemovedComponents<EffectivePlayerStats>,
    game_data: Res<GameData>,
) {
    query_set.p0().for_each_mut(
        |(
            mut ability_values,
            character_info,
            level,
            equipment,
            basic_stats,
            skill_list,
            status_effects,
            title_bonuses,
        )| {
            *ability_values = game_data
                .ability_value_calculator
                .calculate_with_title_bonuses(
                    character_info,
                    level,
                    equipment,
                    basic_stats,
                    skill_list,
                    status_effects,
                    TitleBonuses::as_slice(title_bonuses),
                );
        },
    );

    query_set
        .p1()
        .for_each_mut(|(mut ability_values, npc, status_effects)| {
            // Update NPC ability values
            *ability_values = game_data
                .ability_value_calculator
                .calculate_npc(
                    npc.id,
                    status_effects,
                    ability_values.summon_owner_level,
                    ability_values.summon_skill_level,
                )
                .unwrap();
        });

    let cleared_stats: Vec<_> = removed_effective_stats.iter().collect();
    for (entity, mut abilities, mode, mut speed, mut hp, mp, effective) in &mut query_set.p2() {
        let local_changed =
            abilities.is_changed() || mode.is_changed() || cleared_stats.contains(&entity);
        if local_changed {
            abilities.is_driving = matches!(*mode, MoveMode::Drive);
        }

        let (pace, caps) = match effective {
            Some(stats) => (
                stats.move_speed,
                // A legacy stat change can arrive before the new snapshot. Do not clamp
                // a newer HP/MP update just because the local ability values changed.
                stats
                    .is_changed()
                    .then_some((stats.max_health, stats.max_mana)),
            ),
            None if local_changed => (
                abilities.get_move_speed(&mode),
                Some((abilities.get_max_health(), abilities.get_max_mana())),
            ),
            None => continue,
        };
        if (speed.speed - pace).abs() > f32::EPSILON {
            speed.speed = pace;
        }
        if let Some((max_hp, max_mp)) = caps {
            if hp.hp > max_hp {
                hp.hp = max_hp;
            }
            if let Some(mut mp) = mp {
                if mp.mp > max_mp {
                    mp.mp = max_mp;
                }
            }
        }
    }
}
