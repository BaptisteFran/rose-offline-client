use bevy::{
    hierarchy::{BuildChildren, DespawnRecursiveExt},
    prelude::{
        Changed, Commands, ComputedVisibility, Entity, EventWriter, GlobalTransform, Query, Res,
        Transform, Visibility,
    },
};
use rose_data::StatusEffectType;
use rose_game_common::components::StatusEffects;

use crate::{
    components::{VisibleStatusEffect, VisibleStatusEffects},
    events::SpawnEffectEvent,
    resources::GameData,
};

pub fn visible_status_effects_system(
    mut commands: Commands,
    mut query_status_effects: Query<
        (Entity, &StatusEffects, &mut VisibleStatusEffects),
        Changed<StatusEffects>,
    >,
    mut spawn_effect_events: EventWriter<SpawnEffectEvent>,
    game_data: Res<GameData>,
) {
    for (entity, status_effects, mut visible_status_effects) in query_status_effects.iter_mut() {
        for (effect_type, active_status_effect) in status_effects.active.iter() {
            let visible_status_effect = &mut visible_status_effects.effects[effect_type];

            // Potion regen keeps its status icon and item effect, but no persistent aura.
            let aura_id = match effect_type {
                StatusEffectType::IncreaseHp | StatusEffectType::IncreaseMp => None,
                _ => active_status_effect.as_ref().map(|status| status.id),
            };
            if visible_status_effect.map(|(id, _)| id) == aura_id {
                continue;
            }
            if let Some((_, root)) = visible_status_effect.take() {
                commands.entity(root).despawn_recursive();
            }

            let Some(aura_id) = aura_id else {
                continue;
            };
            let Some(file_id) = game_data
                .status_effects
                .get_status_effect(aura_id)
                .and_then(|status| status.effect_file_id)
            else {
                continue;
            };
            let root = commands
                .spawn((
                    VisibleStatusEffect {
                        status_effect_type: effect_type,
                    },
                    Transform::default(),
                    GlobalTransform::default(),
                    Visibility::default(),
                    ComputedVisibility::default(),
                ))
                .id();
            commands.entity(entity).add_child(root);
            *visible_status_effect = Some((aura_id, root));

            spawn_effect_events.send(SpawnEffectEvent::StatusAura {
                root,
                file_id,
                trailing: matches!(
                    effect_type,
                    StatusEffectType::IncreaseHit
                        | StatusEffectType::DecreaseHit
                        | StatusEffectType::IncreaseAvoid
                        | StatusEffectType::DecreaseAvoid
                ),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Arc};

    use bevy::prelude::{
        AddAsset, App, AssetPlugin, AssetServer, Children, Image, IntoSystemConfigs, Mesh,
        SpatialBundle, TaskPoolPlugin, Update, World,
    };
    use rose_data::StatusEffectId;
    use rose_file_readers::{HostFilesystemDevice, VirtualFilesystem};
    use rose_game_common::components::ActiveStatusEffect;

    use super::*;
    use crate::{
        animation::ZmoAsset,
        render::{EffectMeshMaterial, ParticleMaterial},
        systems::spawn_effect_system,
        vfs_asset_io::VfsAssetIo,
        FilesystemConfig, VfsResource,
    };

    fn aura_tree(world: &World, root: Entity) -> Vec<Entity> {
        let mut tree = vec![root];
        let mut next = 0;
        while next < tree.len() {
            if let Some(children) = world.get::<Children>(tree[next]) {
                tree.extend(children.iter().copied());
            }
            next += 1;
        }
        tree
    }

    #[test]
    #[ignore = "requires the extracted assets under rosebrowser/client/data"]
    fn status_aura_trees_are_replaced_and_cleared_without_hiding_potion_statuses(
    ) -> anyhow::Result<()> {
        use StatusEffectType::*;

        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let vfs = Arc::new(VirtualFilesystem::new(vec![Box::new(
            HostFilesystemDevice::new(repo.join("rosebrowser/client/data")),
        )]));
        let data = crate::load_game_data_irose(
            &FilesystemConfig {
                shared_catalogs: repo.join("rose-offline/rose-data-json/content"),
                client_catalogs: repo.join("rosebrowser/content"),
                ..Default::default()
            },
            &vfs,
        )?;
        let cases = [
            (IncreaseHp, 1, 0),
            (IncreaseMp, 4, 0),
            (IncreaseHit, 24, 3),
            (DecreaseHit, 25, 3),
            (IncreaseAvoid, 28, 6),
            (DecreaseAvoid, 29, 6),
        ];
        let active = |id| ActiveStatusEffect {
            id: StatusEffectId::new(id).unwrap(),
            value: 1,
        };
        let mut status = StatusEffects::default();
        for (kind, id, _) in cases {
            let entry = active(id);
            let row = data.status_effects.get_status_effect(entry.id).unwrap();
            assert_eq!(row.status_effect_type, kind);
            assert!(row.effect_file_id.is_some());
            status.active[kind] = Some(entry);
        }

        let mut app = App::new();
        app.insert_resource(AssetServer::new(VfsAssetIo::new(vfs.clone())))
            .insert_resource(VfsResource { vfs })
            .insert_resource(data)
            .add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .add_asset::<ParticleMaterial>()
            .add_asset::<EffectMeshMaterial>()
            .add_asset::<Image>()
            .add_asset::<Mesh>()
            .add_asset::<ZmoAsset>()
            .add_event::<SpawnEffectEvent>()
            .add_systems(
                Update,
                (visible_status_effects_system, spawn_effect_system).chain(),
            );
        let actor = app
            .world
            .spawn((
                SpatialBundle::default(),
                status,
                VisibleStatusEffects::default(),
            ))
            .id();
        app.update();

        let aura =
            |world: &World, kind| world.get::<VisibleStatusEffects>(actor).unwrap().effects[kind];
        for (kind, id, groups) in cases {
            assert_eq!(
                app.world.get::<StatusEffects>(actor).unwrap().active[kind]
                    .as_ref()
                    .unwrap()
                    .id
                    .get(),
                id
            );
            if groups == 0 {
                assert!(aura(&app.world, kind).is_none());
            } else {
                let (visible_id, root) = aura(&app.world, kind).unwrap();
                assert_eq!(visible_id.get(), id);
                assert_eq!(app.world.get::<Children>(root).unwrap().len(), groups);
            }
        }

        let initial_hit = aura(&app.world, IncreaseHit).unwrap().1;
        let initial_tree = aura_tree(&app.world, initial_hit);
        let avoid = aura(&app.world, IncreaseAvoid).unwrap();

        app.world.get_mut::<StatusEffects>(actor).unwrap().active[IncreaseHit]
            .as_mut()
            .unwrap()
            .value += 1;
        app.update();
        assert_eq!(
            aura_tree(&app.world, aura(&app.world, IncreaseHit).unwrap().1),
            initial_tree
        );

        app.world.get_mut::<StatusEffects>(actor).unwrap().active[IncreaseHit] = Some(active(51));
        app.update();
        assert!(initial_tree
            .iter()
            .all(|&entity| app.world.get_entity(entity).is_none()));
        let (replacement_id, replacement_root) = aura(&app.world, IncreaseHit).unwrap();
        assert_eq!(replacement_id.get(), 51);
        assert_eq!(
            app.world.get::<Children>(replacement_root).unwrap().len(),
            3
        );
        assert_eq!(aura(&app.world, IncreaseAvoid), Some(avoid));

        let all_auras = aura_tree(&app.world, actor);
        *app.world.get_mut::<StatusEffects>(actor).unwrap() = StatusEffects::default();
        app.update();
        assert!(all_auras[1..]
            .iter()
            .all(|&entity| app.world.get_entity(entity).is_none()));
        assert!(app
            .world
            .get::<VisibleStatusEffects>(actor)
            .unwrap()
            .effects
            .values()
            .all(Option::is_none));
        Ok(())
    }
}
