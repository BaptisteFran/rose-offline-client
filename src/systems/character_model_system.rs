use std::collections::HashSet;

use bevy::{
    prelude::{
        AssetServer, Assets, BuildChildren, Commands, Component, DespawnRecursiveExt,
        DetectChanges, Entity, Query, Ref, RemovedComponents, Res, ResMut, SpatialBundle,
        Visibility, World,
    },
    render::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
};

use rose_game_common::components::{CharacterInfo, Costume, Equipment};

use super::vehicle_model_system::TransportVisual;
use crate::{
    animation::SkeletalAnimation,
    components::{
        CharacterBlinkTimer, CharacterModel, CharacterModelPart, DummyBoneOffset, ModelHeight,
        PersonalStore, RemoveColliderCommand, Vehicle,
    },
    model_loader::ModelLoader,
    render::{EffectMeshMaterial, ObjectMaterial, ParticleMaterial},
};

// Move the entire visual subtree to a seat, including rigid or root-attached
// parts. The network entity and its transform never leave the scene root.
#[derive(Component)]
pub struct CharacterVisualRoot(pub(super) Entity);

pub(super) fn set_pat_parts_hidden(commands: &mut Commands, model: &CharacterModel, hidden: bool) {
    let parts: Vec<_> = [
        CharacterModelPart::Weapon,
        CharacterModelPart::SubWeapon,
        CharacterModelPart::Back,
    ]
    .into_iter()
    .flat_map(|part| model.model_parts[part].1.iter().copied())
    .collect();
    commands.add(move |world: &mut World| {
        for part in parts {
            if let Some(mut visibility) = world.get_mut::<Visibility>(part) {
                *visibility = if hidden {
                    Visibility::Hidden
                } else {
                    Visibility::Inherited
                };
            }
        }
    });
}

pub fn character_model_update_system(
    mut commands: Commands,
    mut query: Query<(
        Entity,
        Ref<CharacterInfo>,
        Ref<Equipment>,
        Option<Ref<Costume>>,
        Option<&mut CharacterModel>,
        Option<&CharacterVisualRoot>,
        Option<Ref<PersonalStore>>,
        Option<&Vehicle>,
        Option<&TransportVisual>,
    )>,
    rigs: Query<(&SkinnedMesh, &DummyBoneOffset)>,
    mut removed_costumes: RemovedComponents<Costume>,
    mut removed_stores: RemovedComponents<PersonalStore>,
    asset_server: Res<AssetServer>,
    model_loader: Res<ModelLoader>,
    mut object_materials: ResMut<Assets<ObjectMaterial>>,
    mut particle_materials: ResMut<Assets<ParticleMaterial>>,
    mut effect_mesh_materials: ResMut<Assets<EffectMeshMaterial>>,
    mut skinned_mesh_inverse_bindposes_assets: ResMut<Assets<SkinnedMeshInverseBindposes>>,
) {
    let cleared_costumes: HashSet<_> = removed_costumes.iter().collect();
    let closed_stores: HashSet<_> = removed_stores.iter().collect();
    for (entity, info, equipment, costume, current_model, visual, store, vehicle, transport) in
        &mut query
    {
        if !info.is_changed()
            && !equipment.is_changed()
            && !costume.as_ref().is_some_and(|costume| costume.is_changed())
            && !store.as_ref().is_some_and(|store| store.is_changed())
            && !cleared_costumes.contains(&entity)
            && !closed_stores.contains(&entity)
        {
            continue;
        }

        let rig_entity = vehicle.map_or(entity, |vehicle| vehicle.driver_model_entity);
        let pat_visible = transport.is_some_and(TransportVisual::is_pat_visible);
        if let (Some(mut model), Some(visual)) = (current_model, visual) {
            if info.gender == model.gender {
                if let Ok((skin, dummy_offset)) = rigs.get(rig_entity) {
                    model_loader.update_character_equipment(
                        &mut commands,
                        &asset_server,
                        &mut object_materials,
                        &mut skinned_mesh_inverse_bindposes_assets,
                        &mut particle_materials,
                        &mut effect_mesh_materials,
                        visual.0,
                        &info,
                        &equipment,
                        costume.as_deref(),
                        &mut model,
                        dummy_offset,
                        skin,
                    );
                    if pat_visible {
                        set_pat_parts_hidden(&mut commands, &model, true);
                    }
                    if vehicle.is_none() {
                        commands
                            .entity(entity)
                            .remove_and_despawn_collider()
                            .remove::<ModelHeight>();
                    }
                    continue;
                }
            }
        }

        if store.is_some() {
            continue;
        }

        commands
            .entity(entity)
            .remove_and_despawn_collider()
            .remove::<ModelHeight>();
        let visual_root = if let Some(visual) = visual {
            commands.entity(visual.0).despawn_descendants();
            commands.entity(rig_entity).remove::<SkeletalAnimation>();
            visual.0
        } else {
            let root = commands.spawn(SpatialBundle::default()).id();
            commands
                .entity(entity)
                .add_child(root)
                .insert(CharacterVisualRoot(root));
            root
        };
        let (model, skin, dummy_offset) = model_loader.spawn_character_model(
            &mut commands,
            &asset_server,
            &mut object_materials,
            &mut particle_materials,
            &mut effect_mesh_materials,
            &mut skinned_mesh_inverse_bindposes_assets,
            visual_root,
            &info,
            &equipment,
            costume.as_deref(),
        );
        if pat_visible {
            set_pat_parts_hidden(&mut commands, &model, true);
        }
        commands
            .entity(entity)
            .insert((model, CharacterBlinkTimer::new()));
        commands.entity(rig_entity).insert((skin, dummy_offset));
    }
}
