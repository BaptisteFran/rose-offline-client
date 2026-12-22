use bevy::{
    ecs::system::{SystemParam, SystemState},
    math::Vec3,
    prelude::{
        AssetServer, Assets, BuildChildren, Commands, Component, DespawnRecursiveExt, Entity,
        Handle, Parent, Query, Res, ResMut, SpatialBundle, Time, Transform, World,
    },
    render::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
};
use rose_data::VehicleMotionAction;
use rose_game_common::components::{CharacterGender, Equipment, MoveMode};

use super::character_model_system::{set_pat_parts_hidden, CharacterVisualRoot};
use crate::{
    animation::{SkeletalAnimation, ZmoAsset},
    components::{CharacterModel, Command, DummyBoneOffset, PersonalStore, Vehicle},
    model_loader::{ModelLoader, MountAppearanceCatalog, MountState, SpawnedVehicle, PAT_PARTS},
    render::{EffectMeshMaterial, ObjectMaterial, ParticleMaterial},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransportRequest {
    Pat([usize; 4], CharacterGender),
    Mount(usize, CharacterGender),
}

#[derive(Component)]
pub struct TransportVisual {
    request: TransportRequest,
    model: Option<Entity>,
    playback: Option<CosmeticPlayback>,
}

impl TransportVisual {
    pub(super) fn is_pat_visible(&self) -> bool {
        self.model.is_some() && matches!(self.request, TransportRequest::Pat(..))
    }
}

struct CosmeticPlayback {
    skin: SkinnedMesh,
    motions: [Handle<ZmoAsset>; 3],
    rider_motions: [Handle<ZmoAsset>; 3],
    named_seat: Option<(Entity, Transform)>,
    motion: Option<SkeletalAnimation>,
    rider_motion: Option<SkeletalAnimation>,
}

type LocalTransforms<'w, 's> = Query<'w, 's, (&'static mut Transform, Option<&'static Parent>)>;

#[derive(SystemParam)]
pub struct VehicleModelParams<'w, 's> {
    commands: Commands<'w, 's>,
    actors: Query<
        'w,
        's,
        (
            Entity,
            &'static Equipment,
            &'static MoveMode,
            &'static CharacterModel,
            &'static CharacterVisualRoot,
            Option<&'static Command>,
            Option<&'static MountState>,
            Option<&'static PersonalStore>,
            Option<&'static mut TransportVisual>,
        ),
    >,
    skins: Query<'w, 's, &'static SkinnedMesh>,
    transforms: LocalTransforms<'w, 's>,
    asset_server: Res<'w, AssetServer>,
    model_loader: Res<'w, ModelLoader>,
    mount_catalog: Option<Res<'w, MountAppearanceCatalog>>,
    object_materials: ResMut<'w, Assets<ObjectMaterial>>,
    particle_materials: ResMut<'w, Assets<ParticleMaterial>>,
    effect_materials: ResMut<'w, Assets<EffectMeshMaterial>>,
    inverse_bindposes: ResMut<'w, Assets<SkinnedMeshInverseBindposes>>,
    motions: Res<'w, Assets<ZmoAsset>>,
    time: Res<'w, Time>,
}

pub fn vehicle_model_system(world: &mut World, state: &mut SystemState<VehicleModelParams>) {
    reconcile_models(state.get_mut(world));
    // The following sound system must not address an old PAT hierarchy.
    state.apply(world);
}

fn reconcile_models(mut params: VehicleModelParams) {
    let commands = &mut params.commands;
    for (actor, equipment, mode, character, visual, command, mount, store, mut current) in
        &mut params.actors
    {
        let requested = if store.is_some() {
            None
        } else if *mode == MoveMode::Drive {
            Some(TransportRequest::Pat(
                PAT_PARTS.map(|slot| {
                    equipment
                        .get_vehicle_item(slot)
                        .map_or(0, |item| item.item.item_number)
                }),
                character.gender,
            ))
        } else {
            mount.map(|mount| TransportRequest::Mount(mount.item_number, character.gender))
        };
        if current.as_ref().map(|state| state.request) == requested {
            if let Some(playback) = current
                .as_deref_mut()
                .and_then(|state| state.playback.as_mut())
            {
                let action = match (command, mode) {
                    (Some(Command::Move(_)), MoveMode::Walk) => 1,
                    (Some(Command::Move(_)), _) => 2,
                    _ => 0,
                };
                play_motion(
                    &mut playback.motion,
                    &playback.motions[action],
                    &playback.skin,
                    &params.motions,
                    &params.time,
                    &mut params.transforms,
                );
                if let Some((joint, offset)) = playback.named_seat {
                    if let Some(position) = joint_position(&params.transforms, actor, joint) {
                        if let Ok((mut pose, _)) = params.transforms.get_mut(visual.0) {
                            *pose = offset.with_translation(position + offset.translation);
                        }
                    }
                }
                if let Ok(skin) = params.skins.get(actor) {
                    play_motion(
                        &mut playback.rider_motion,
                        &playback.rider_motions[action],
                        skin,
                        &params.motions,
                        &params.time,
                        &mut params.transforms,
                    );
                }
            }
            continue;
        }

        if let Some(old) = &current {
            if let Some(old_model) = old.model {
                // Detach the avatar before deleting the vehicle and its bones.
                commands.entity(actor).add_child(visual.0);
                commands.entity(visual.0).insert(Transform::IDENTITY);
                if old.is_pat_visible() {
                    set_pat_parts_hidden(commands, character, false);
                }
                if old.playback.is_none() {
                    let visual = visual.0;
                    commands
                        .entity(actor)
                        .remove::<Vehicle>()
                        .remove::<SkeletalAnimation>()
                        .remove::<SkinnedMesh>()
                        .remove::<DummyBoneOffset>();
                    commands.add(move |world: &mut World| move_animation_rig(world, visual, actor));
                }
                commands.entity(old_model).despawn_recursive();
            }
        }
        let Some(request) = requested else {
            commands.entity(actor).remove::<TransportVisual>();
            continue;
        };

        let root = commands.spawn(SpatialBundle::default()).id();
        let outcome = match request {
            TransportRequest::Mount(item, gender) => params
                .mount_catalog
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("no local mount catalog"))
                .and_then(|catalog| {
                    params.model_loader.spawn_mount_model(
                        commands,
                        &params.asset_server,
                        &mut params.object_materials,
                        &mut params.particle_materials,
                        &mut params.effect_materials,
                        &mut params.inverse_bindposes,
                        root,
                        catalog,
                        item,
                        gender,
                    )
                })
                .map(|mount| {
                    commands
                        .entity(root)
                        .insert(Transform::from_scale(Vec3::splat(mount.scale)));
                    Some(CosmeticPlayback {
                        skin: mount.skin,
                        motions: mount.motions,
                        rider_motions: std::array::from_fn(|_| mount.rider_motion.clone()),
                        named_seat: Some((mount.seat_bone, mount.seat_offset)),
                        motion: None,
                        rider_motion: None,
                    })
                }),
            TransportRequest::Pat(_, gender) => params
                .model_loader
                .spawn_vehicle_model(
                    commands,
                    &params.asset_server,
                    &mut params.object_materials,
                    &mut params.particle_materials,
                    &mut params.effect_materials,
                    &mut params.inverse_bindposes,
                    root,
                    visual.0,
                    equipment,
                    gender,
                )
                .ok_or_else(|| anyhow::anyhow!("missing or incompatible PAT model"))
                .map(|pat| {
                    commands
                        .entity(pat.model.driver_dummy_entity)
                        .add_child(visual.0);
                    set_pat_parts_hidden(commands, character, true);
                    if pat.is_ride {
                        let clips =
                            |motions: &enum_map::EnumMap<VehicleMotionAction, Handle<ZmoAsset>>| {
                                [
                                    motions[VehicleMotionAction::Stop].clone(),
                                    motions[VehicleMotionAction::Move].clone(),
                                    motions[VehicleMotionAction::Move].clone(),
                                ]
                            };
                        Some(CosmeticPlayback {
                            skin: pat.skin,
                            motions: clips(&pat.model.vehicle_action_motions),
                            rider_motions: clips(&pat.model.character_action_motions),
                            named_seat: None,
                            motion: None,
                            rider_motion: None,
                        })
                    } else {
                        attach_legacy_vehicle(commands, actor, root, pat);
                        None
                    }
                }),
        };
        let (model, playback) = match outcome {
            Ok(playback) => {
                commands.entity(actor).add_child(root);
                (Some(root), playback)
            }
            Err(error) => {
                log::warn!(
                    "No native visual for {request:?}: {error:#}; keeping the avatar visible"
                );
                commands.entity(root).despawn_recursive();
                (None, None)
            }
        };
        // Remember negative results too, until the server changes the model key.
        commands.entity(actor).insert(TransportVisual {
            request,
            model,
            playback,
        });
    }
}

fn attach_legacy_vehicle(
    commands: &mut Commands,
    actor: Entity,
    root: Entity,
    pat: SpawnedVehicle,
) {
    let driver_model_entity = pat.model.driver_model_entity;
    commands.entity(actor).insert(Vehicle {
        driver_model_entity,
        vehicle_model_entity: root,
        action_motions: pat.model.character_action_motions.clone(),
    });
    commands.entity(root).insert(pat.model);
    commands.add(move |world: &mut World| move_animation_rig(world, actor, driver_model_entity));
    commands
        .entity(actor)
        .insert((pat.skin, pat.dummy_bone_offset));
}

fn move_animation_rig(world: &mut World, from: Entity, to: Entity) {
    let Some(mut source) = world.get_entity_mut(from) else {
        return;
    };
    let rig = source.take::<(SkinnedMesh, DummyBoneOffset)>();
    let animation = source.take::<SkeletalAnimation>();
    if let Some(mut target) = world.get_entity_mut(to) {
        if let Some(rig) = rig {
            target.insert(rig);
        }
        if let Some(animation) = animation {
            target.insert(animation);
        }
    }
}

// Like MountPawn, take the animated bone origin in actor space, without
// passing the mount's bone rotation or scale on to the avatar.
fn joint_position(transforms: &LocalTransforms, actor: Entity, mut joint: Entity) -> Option<Vec3> {
    let mut point = Vec3::ZERO;
    while joint != actor {
        let (local, parent) = transforms.get(joint).ok()?;
        point = local.transform_point(point);
        joint = parent?.get();
    }
    Some(point)
}

// Cosmetic loops are sampled separately, after the actor's command-driven
// animation. In particular, they don't emit gameplay animation-frame events.
fn play_motion(
    state: &mut Option<SkeletalAnimation>,
    motion: &Handle<ZmoAsset>,
    skin: &SkinnedMesh,
    motions: &Assets<ZmoAsset>,
    time: &Time,
    transforms: &mut LocalTransforms,
) {
    let Some(asset) = motions.get(motion) else {
        return;
    };
    let animation = state.get_or_insert_with(|| SkeletalAnimation::repeat(motion.clone(), None));
    if animation.motion() != motion {
        *animation = SkeletalAnimation::repeat(motion.clone(), None);
    }
    animation.advance(asset, time);
    let (fraction, frame, next) = (
        animation.current_frame_fract(),
        animation.current_frame_index(),
        animation.next_frame_index(),
    );
    for (index, &joint) in skin.joints.iter().enumerate() {
        let Ok((mut pose, _)) = transforms.get_mut(joint) else {
            continue;
        };
        if let Some(translation) = asset.sample_translation(index, fraction, frame, next) {
            pose.translation = translation;
        }
        if let Some(rotation) = asset.sample_rotation(index, fraction, frame, next) {
            pose.rotation = rotation;
        }
    }
}

#[cfg(test)]
mod mobility_seat_tests {
    use super::*;
    use bevy::{hierarchy::BuildWorldChildren, math::Quat};

    #[test]
    fn named_seat_is_relative_to_actor_and_does_not_scale_the_rider_offset() {
        let mut world = World::new();
        let actor = world.spawn(Transform::from_xyz(90.0, 0.0, 0.0)).id();
        let monster = world
            .spawn(
                Transform::from_scale(Vec3::splat(2.0))
                    .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)),
            )
            .id();
        let joint = world.spawn(Transform::from_xyz(1.0, 2.0, 0.0)).id();
        world.entity_mut(actor).add_child(monster);
        world.entity_mut(monster).add_child(joint);
        let mut state: SystemState<LocalTransforms> = SystemState::new(&mut world);
        let transforms = state.get_mut(&mut world);
        let origin = joint_position(&transforms, actor, joint).unwrap();
        assert!((origin - Vec3::new(0.0, 4.0, -2.0)).length() < 1e-5);
    }

    #[test]
    #[ignore = "requires extracted web VFS assets"]
    fn mobility_web_vfs_switches_mount_ride_cart_and_falls_back() -> anyhow::Result<()> {
        use bevy::{
            asset::AssetPlugin,
            prelude::{AddAsset, App, ImagePlugin, Mesh, MinimalPlugins, PostUpdate, Update},
        };
        use rose_data::{EquipmentItem, ItemReference, VehiclePartIndex, ZoneId};
        use rose_game_common::components::CharacterInfo;
        use std::path::Path;

        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let config = crate::FilesystemConfig {
            devices: vec![crate::FilesystemDeviceConfig::Directory(
                workspace
                    .join("rosebrowser/client/data")
                    .to_string_lossy()
                    .into_owned(),
            )],
            shared_catalogs: workspace.join("rose-offline/rose-data-json/content"),
            client_catalogs: workspace.join("rosebrowser/content"),
            ..Default::default()
        };
        let vfs = config.create_virtual_filesystem().unwrap();
        let game_data = crate::load_game_data_irose(&config, &vfs)?;
        let loader = crate::load_model_indexes(vfs.clone(), &game_data, None)?;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(AssetServer::new(crate::vfs_asset_io::VfsAssetIo::new(vfs)))
            .add_plugins((AssetPlugin::default(), ImagePlugin::default()))
            .add_asset::<Mesh>()
            .add_asset::<crate::zms_asset_loader::ZmsMaterialNumFaces>()
            .add_asset::<SkinnedMeshInverseBindposes>()
            .add_asset::<ObjectMaterial>()
            .add_asset::<ParticleMaterial>()
            .add_asset::<EffectMeshMaterial>()
            .add_asset::<ZmoAsset>()
            .init_asset_loader::<crate::zms_asset_loader::ZmsAssetLoader>()
            .init_asset_loader::<crate::animation::ZmoAssetLoader>()
            .insert_resource(loader)
            .insert_resource(MountAppearanceCatalog::load(config.shared_assets())?)
            .add_systems(Update, crate::systems::character_model_update_system)
            .add_systems(PostUpdate, vehicle_model_system);

        let actor = app
            .world
            .spawn((
                SpatialBundle::default(),
                Equipment::default(),
                MoveMode::Run,
                CharacterInfo {
                    name: "rider".to_owned(),
                    gender: CharacterGender::Male,
                    race: 0,
                    birth_stone: 0,
                    job: 0,
                    face: 1,
                    hair: 1,
                    rank: 0,
                    fame: 0,
                    fame_b: 0,
                    fame_g: 0,
                    revive_zone_id: ZoneId::new(1).unwrap(),
                    revive_position: Vec3::ZERO,
                    unique_id: 1,
                },
            ))
            .id();
        app.update();
        let visual = app.world.get::<CharacterVisualRoot>(actor).unwrap().0;
        let avatar_joint = app.world.get::<SkinnedMesh>(actor).unwrap().joints[0];
        assert_eq!(app.world.get::<Parent>(visual).unwrap().get(), actor);

        app.world.entity_mut(actor).insert(MountState {
            item_number: 6501,
            run_speed: 1099.0,
        });
        app.update();
        let mount_model = app
            .world
            .get::<TransportVisual>(actor)
            .unwrap()
            .model
            .unwrap();
        assert!(app.world.get::<Vehicle>(actor).is_none());
        assert_eq!(
            app.world.get::<SkinnedMesh>(actor).unwrap().joints[0],
            avatar_joint
        );
        app.update();
        assert_ne!(
            app.world.get::<Transform>(visual).unwrap().translation,
            Vec3::ZERO
        );

        let part = |id| EquipmentItem::new(ItemReference::vehicle(id), 50);
        let mut carpet = Equipment::default();
        for (slot, item) in PAT_PARTS.into_iter().zip([785, 786, 787]) {
            carpet.equipped_vehicle[slot] = part(item);
        }
        app.world
            .entity_mut(actor)
            .remove::<MountState>()
            .insert((carpet, MoveMode::Drive));
        app.update();
        assert!(app.world.get_entity(mount_model).is_none());
        let ride = app.world.get::<TransportVisual>(actor).unwrap();
        let ride_model = ride.model.unwrap();
        assert_eq!(app.world.get::<Parent>(visual).unwrap().get(), ride_model);
        let ride_animation = ride.playback.as_ref().unwrap();
        assert_eq!(ride_animation.skin.joints.len(), 17);
        assert!(ride_animation.motions[0].is_strong());
        assert!(app.world.get::<Vehicle>(actor).is_none());

        app.world
            .get_mut::<Equipment>(actor)
            .unwrap()
            .equipped_vehicle[VehiclePartIndex::Body] = part(1);
        app.update();
        assert!(app.world.get_entity(ride_model).is_none());
        let cart_model = app
            .world
            .get::<Vehicle>(actor)
            .unwrap()
            .vehicle_model_entity;
        assert_eq!(
            app.world.get::<SkinnedMesh>(visual).unwrap().joints[0],
            avatar_joint
        );

        app.world
            .get_mut::<Equipment>(actor)
            .unwrap()
            .equipped_vehicle[VehiclePartIndex::Body] = part(9999);
        app.update();
        assert!(app.world.get_entity(cart_model).is_none());
        assert!(app.world.get::<Vehicle>(actor).is_none());
        assert_eq!(app.world.get::<Parent>(visual).unwrap().get(), actor);
        assert_eq!(
            app.world.get::<SkinnedMesh>(actor).unwrap().joints[0],
            avatar_joint
        );
        assert!(app
            .world
            .get::<TransportVisual>(actor)
            .unwrap()
            .model
            .is_none());
        Ok(())
    }
}
