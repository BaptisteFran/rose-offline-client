use std::{f32::consts::FRAC_PI_2, sync::OnceLock, time::Duration};

use bevy::{
    asset::LoadState,
    prelude::{
        apply_deferred, in_state, App, AssetServer, Assets, BuildChildren, Commands, Component,
        ComputedVisibility, DespawnRecursiveExt, DetectChanges, Entity, GlobalTransform, Handle,
        Image, IntoSystemConfigs, Local, Mesh, PostUpdate, PreUpdate, Query, Ref, Res, ResMut,
        Resource, Time, Transform, Vec3, Visibility, With, World,
    },
    render::mesh::skinning::SkinnedMesh,
    transform::TransformSystem,
};
use rand::{seq::SliceRandom, Rng};
use rose_data::{NpcId, NpcMotionAction, PetDatabase, PetKindData};
use rose_file_readers::{VfsPathBuf, ZscFile};
use rose_game_common::messages::{
    pet::{PetAppearance, PetMotionKind, PET_EQUIPMENT_SLOTS},
    ClientEntityId,
};

use super::PetCatalog;
use crate::{
    animation::{RoseAnimationSystem, SkeletalAnimation, ZmoAsset},
    components::{
        ClientEntity, ClientEntityType, Command, Dead, DummyBoneOffset, NextCommand, NpcModel,
    },
    render::ObjectMaterial,
    resources::{AppState, GameData, VfsResource},
    zms_asset_loader::ZmsNoSkinAssetLoader,
    Config,
};

const ACCESSORY_MODELS: &str = "3DDATA/PET/PET_ACCE.ZSC";
const CLIP_START_WINDOW: Duration = Duration::from_secs(2);
const IDLE_VARIANT_CHANCE: f64 = 0.15;

#[derive(Component)]
pub(in crate::rosebrowser_features) struct WorldPet {
    pub(super) appearance: PetAppearance,
    wardrobe: Wardrobe,
    pose: PetPose,
}

fn is_server_monster(world: &World, entity: Entity, id: ClientEntityId) -> bool {
    world
        .get::<ClientEntity>(entity)
        .is_some_and(|spawn| spawn.id == id && spawn.entity_type == ClientEntityType::Monster)
}

pub(super) fn attach_appearance(world: &mut World, entity: Entity, appearance: PetAppearance) {
    if !is_server_monster(world, entity, appearance.entity_id) {
        return;
    }
    if let Some(mut pet) = world.get_mut::<WorldPet>(entity) {
        if appearance.kind != pet.appearance.kind {
            pet.pose = PetPose::default();
        }
        pet.appearance = appearance;
    } else {
        world.entity_mut(entity).insert(WorldPet {
            appearance,
            wardrobe: Wardrobe::default(),
            pose: PetPose::default(),
        });
    }
}

pub(super) fn attach_motion(
    world: &mut World,
    entity: Entity,
    entity_id: ClientEntityId,
    kind: PetMotionKind,
    id: u16,
) {
    if !is_server_monster(world, entity, entity_id) {
        return;
    }
    let now = world
        .get_resource::<Time>()
        .map_or(Duration::ZERO, Time::elapsed);
    if let Some(mut pet) = world.get_mut::<WorldPet>(entity) {
        pet.pose.request = Some(MotionRequest {
            kind,
            id,
            start_by: now + CLIP_START_WINDOW,
        });
    }
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<PetCatalog>()
        .init_resource::<BasePetPose>()
        .add_systems(PreUpdate, restore_base_pose)
        .add_systems(
            PostUpdate,
            (update_pet_poses, update_equipment, apply_deferred)
                .chain()
                .after(RoseAnimationSystem)
                .before(TransformSystem::TransformPropagate)
                .run_if(in_state(AppState::Game)),
        );
}

fn confirmed_kind<'a>(
    catalog: &'a PetDatabase,
    appearance: &PetAppearance,
    npc_id: NpcId,
) -> Option<&'a PetKindData> {
    catalog
        .get_kind(appearance.kind)
        .filter(|kind| kind.npc_id == npc_id)
}

fn is_relative_asset(path: &VfsPathBuf) -> bool {
    let path = path.path();
    path.extension().is_some()
        && path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

fn clothes_texture(catalog: &PetDatabase, item: u16) -> Option<&str> {
    let row = catalog
        .items
        .clothes
        .iter()
        .find(|row| row.item_number == usize::from(item) && item != 0)?;
    let clothes = catalog
        .clothes
        .iter()
        .find(|clothes| clothes.id == row.clothes)?;
    Some(clothes.texture.as_str())
}

#[derive(Debug, PartialEq)]
struct Accessory {
    model: usize,
    dummy: usize,
    scale: f32,
}

fn accessory(catalog: &PetDatabase, slot: usize, item: u16) -> Option<Accessory> {
    let row = catalog
        .items
        .accessories
        .iter()
        .find(|row| row.item_number == usize::from(item) && item != 0)?;
    let accessory = catalog.get_accessory(row.accessory)?;
    if usize::from(accessory.slot) != slot {
        return None;
    }
    let dummy = catalog
        .accessory_dummies
        .get(usize::from(accessory.attach))
        .copied()
        .unwrap_or(accessory.attach);
    Some(Accessory {
        model: usize::from(accessory.model),
        dummy: usize::from(dummy),
        scale: if accessory.scale == 0 {
            1.0
        } else {
            f32::from(accessory.scale) / 100.0
        },
    })
}

fn accessory_parent(
    root: Entity,
    skin: &SkinnedMesh,
    offset: &DummyBoneOffset,
    dummy: usize,
) -> Entity {
    offset
        .index
        .checked_add(dummy)
        .and_then(|index| skin.joints.get(index).copied())
        .unwrap_or(root)
}

#[derive(Default)]
struct Wardrobe {
    applied: Option<(u16, [u16; PET_EQUIPMENT_SLOTS])>,
    pending_texture: Option<Handle<Image>>,
    base_materials: Vec<(Entity, Handle<ObjectMaterial>)>,
    accessories: Vec<Entity>,
}

fn restore_materials(
    wardrobe: &mut Wardrobe,
    parts: &mut Query<&mut Handle<ObjectMaterial>, With<Handle<Mesh>>>,
) {
    for (part, base) in wardrobe.base_materials.drain(..) {
        if let Ok(mut material) = parts.get_mut(part) {
            *material = base;
        }
    }
}

fn apply_clothes(
    wardrobe: &mut Wardrobe,
    model: &NpcModel,
    texture: Handle<Image>,
    parts: &mut Query<&mut Handle<ObjectMaterial>, With<Handle<Mesh>>>,
    materials: &mut Assets<ObjectMaterial>,
) {
    for &part in &model.model_parts {
        let Ok(mut handle) = parts.get_mut(part) else {
            continue;
        };
        if let Some(mut dressed) = materials.get(&*handle).cloned() {
            dressed.base_texture = Some(texture.clone());
            wardrobe.base_materials.push((part, handle.clone()));
            *handle = materials.add(dressed);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn update_equipment(
    mut commands: Commands,
    mut pets: Query<(
        Entity,
        &mut WorldPet,
        Ref<NpcModel>,
        Ref<SkinnedMesh>,
        &DummyBoneOffset,
    )>,
    mut parts: Query<&mut Handle<ObjectMaterial>, With<Handle<Mesh>>>,
    catalog: Res<PetCatalog>,
    config: Res<Config>,
    game_data: Res<GameData>,
    vfs: Res<VfsResource>,
    accessory_models: Local<OnceLock<Option<ZscFile>>>,
    asset_server: Res<AssetServer>,
    images: Res<Assets<Image>>,
    mut materials: ResMut<Assets<ObjectMaterial>>,
) {
    for (entity, mut pet, model, skin, offset) in &mut pets {
        let pet = &mut *pet;
        let appearance = &pet.appearance;
        let key = (appearance.kind, appearance.equipment);
        let wardrobe = &mut pet.wardrobe;
        if wardrobe.applied != Some(key) || model.is_changed() || skin.is_changed() {
            restore_materials(wardrobe, &mut parts);
            for accessory in wardrobe.accessories.drain(..) {
                if let Some(part) = commands.get_entity(accessory) {
                    part.despawn_recursive();
                }
            }
            wardrobe.applied = Some(key);
            wardrobe.pending_texture = None;
            if key.1.iter().all(|&item| item == 0) {
                continue;
            }
            let Some(catalog) = catalog.get(&config) else {
                continue;
            };
            if confirmed_kind(catalog, appearance, model.npc_id).is_none() {
                continue;
            }

            // model_parts also includes hands' weapon meshes. Bundled pet NPCs
            // have neither; avoid tinting weapons on a custom NPC model.
            if game_data
                .npcs
                .get_npc(model.npc_id)
                .is_some_and(|npc| npc.right_hand_part_index == 0 && npc.left_hand_part_index == 0)
            {
                wardrobe.pending_texture = clothes_texture(catalog, appearance.equipment[0])
                    .map(VfsPathBuf::new)
                    .filter(|path| is_relative_asset(path) && vfs.vfs.exists(path))
                    .map(|path| asset_server.load(path.path()));
            }
            if !skin.joints.is_empty() {
                for (slot, &item) in appearance.equipment.iter().enumerate().skip(1) {
                    let Some(accessory) = accessory(catalog, slot, item) else {
                        continue;
                    };
                    let models = accessory_models.get_or_init(|| {
                        match vfs.vfs.read_file(ACCESSORY_MODELS) {
                            Ok(models) => Some(models),
                            Err(error) => {
                                log::warn!("Pet accessories unavailable: {error:#}");
                                None
                            }
                        }
                    });
                    let Some(models) = models else { break };
                    let parent = accessory_parent(entity, &skin, offset, accessory.dummy);
                    let parent = if commands.get_entity(parent).is_some() {
                        parent
                    } else {
                        entity
                    };
                    wardrobe.accessories.extend(spawn_accessory(
                        &mut commands,
                        &vfs,
                        &asset_server,
                        &mut materials,
                        models,
                        accessory,
                        parent,
                    ));
                }
            }
        }

        if let Some(texture) = wardrobe.pending_texture.take() {
            if images.get(&texture).is_some() {
                apply_clothes(wardrobe, &model, texture, &mut parts, &mut materials);
            } else if !matches!(
                asset_server.get_load_state(&texture),
                LoadState::Failed | LoadState::Unloaded
            ) {
                wardrobe.pending_texture = Some(texture);
            }
        }
    }
}

fn spawn_accessory(
    commands: &mut Commands,
    vfs: &VfsResource,
    asset_server: &AssetServer,
    materials: &mut Assets<ObjectMaterial>,
    models: &ZscFile,
    accessory: Accessory,
    parent: Entity,
) -> Vec<Entity> {
    let Some(model) = models.objects.get(accessory.model) else {
        return Vec::new();
    };
    let mut parts = Vec::new();
    for part in &model.parts {
        let (Some(mesh), Some(material)) = (
            models.meshes.get(usize::from(part.mesh_id)),
            models.materials.get(usize::from(part.material_id)),
        ) else {
            continue;
        };
        if !is_relative_asset(mesh)
            || !is_relative_asset(&material.path)
            || !vfs.vfs.exists(mesh)
            || !vfs.vfs.exists(&material.path)
        {
            continue;
        }
        // Web draws each part as a rigid mesh, with only the PET_ACCE scale
        // and dummy attachment, not the ZSC part's skinning or offsets.
        let mesh = asset_server.load::<Mesh, _>(ZmsNoSkinAssetLoader::convert_path(mesh.path()));
        let material = materials.add(ObjectMaterial {
            base_texture: Some(asset_server.load(material.path.path())),
            alpha_value: (material.alpha != 1.0).then_some(material.alpha),
            alpha_enabled: material.alpha_enabled,
            alpha_test: material.alpha_test,
            two_sided: material.two_sided,
            z_test_enabled: material.z_test_enabled,
            z_write_enabled: material.z_write_enabled,
            ..Default::default()
        });
        let part = commands
            .spawn((
                mesh,
                material,
                Transform::from_scale(Vec3::splat(accessory.scale)),
                GlobalTransform::default(),
                Visibility::default(),
                ComputedVisibility::default(),
            ))
            .id();
        commands.entity(parent).add_child(part);
        parts.push(part);
    }
    parts
}

#[derive(Default)]
struct PetPose {
    request: Option<MotionRequest>,
    clip: Option<PetClip>,
    idle_loop: Option<usize>,
}

#[derive(Debug)]
struct MotionRequest {
    kind: PetMotionKind,
    id: u16,
    start_by: Duration,
}

struct PetClip {
    animation: SkeletalAnimation,
    start_by: Option<Duration>,
}

fn motion_path(catalog: &PetDatabase, group: u16, kind: PetMotionKind, id: u16) -> Option<&str> {
    let path = match kind {
        PetMotionKind::Emotion => {
            let emotion = catalog
                .get_emotion(id)
                .filter(|emotion| emotion.group == group)?;
            emotion.motion.as_str()
        }
        PetMotionKind::Special => catalog
            .get_group(group)?
            .specials
            .iter()
            .find(|special| special.id == id)?
            .motion
            .as_str(),
    };
    (!path.trim().is_empty()).then_some(path)
}

#[derive(Default, Resource)]
struct BasePetPose(Vec<(Entity, Transform)>);

fn restore_base_pose(mut base: ResMut<BasePetPose>, mut transforms: Query<&mut Transform>) {
    for (joint, original) in base.0.drain(..) {
        if let Ok(mut transform) = transforms.get_mut(joint) {
            *transform = original;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn update_pet_poses(
    mut pets: Query<(
        &mut WorldPet,
        &NpcModel,
        &SkinnedMesh,
        &Command,
        &NextCommand,
        Option<&Dead>,
        Option<&SkeletalAnimation>,
    )>,
    mut transforms: Query<&mut Transform>,
    mut base: ResMut<BasePetPose>,
    catalog: Res<PetCatalog>,
    config: Res<Config>,
    asset_server: Res<AssetServer>,
    motions: Res<Assets<ZmoAsset>>,
    time: Res<Time>,
) {
    let now = time.elapsed();
    let mut rng = rand::thread_rng();
    for (mut pet, model, skin, command, next, dead, normal_animation) in &mut pets {
        let pet = &mut *pet;
        let pose = &mut pet.pose;
        if dead.is_some() || !command.is_stop() || next.is_some() || skin.joints.is_empty() {
            *pose = PetPose::default();
            continue;
        }
        let Some(catalog) = catalog.get(&config) else {
            continue;
        };
        let Some(kind) = confirmed_kind(catalog, &pet.appearance, model.npc_id) else {
            *pose = PetPose::default();
            continue;
        };

        let idle_loop = normal_animation
            .filter(|anim| {
                anim.motion() == &model.action_motions[NpcMotionAction::Stop] && !anim.completed()
            })
            .map(|anim| anim.current_loop_count());
        let finished_loop =
            matches!((pose.idle_loop, idle_loop), (Some(last), Some(current)) if current > last);
        pose.idle_loop = idle_loop;

        let requested = pose
            .request
            .take()
            .filter(|request| now < request.start_by)
            .and_then(|request| {
                Some((
                    motion_path(catalog, kind.group, request.kind, request.id)?,
                    request.start_by,
                ))
            });
        let next_clip = requested.or_else(|| {
            if pose.clip.is_some() || !finished_loop || !rng.gen_bool(IDLE_VARIANT_CHANCE) {
                return None;
            }
            let path = catalog
                .get_group(kind.group)?
                .idle_motions
                .choose(&mut rng)?;
            (!path.trim().is_empty()).then_some((path.as_str(), now + CLIP_START_WINDOW))
        });
        if let Some((path, start_by)) = next_clip {
            let path = VfsPathBuf::new(path);
            if is_relative_asset(&path) {
                pose.clip = Some(PetClip {
                    animation: SkeletalAnimation::once(asset_server.load(path.path())),
                    start_by: Some(start_by),
                });
            }
        }
        if let Some(clip) = pose.clip.as_mut() {
            if !sample_clip(
                clip,
                skin,
                &time,
                &asset_server,
                &motions,
                &mut transforms,
                &mut base,
            ) {
                pose.clip = None;
            }
        }
    }
}

fn sample_clip(
    clip: &mut PetClip,
    skin: &SkinnedMesh,
    time: &Time,
    asset_server: &AssetServer,
    motions: &Assets<ZmoAsset>,
    transforms: &mut Query<&mut Transform>,
    base: &mut BasePetPose,
) -> bool {
    if clip
        .start_by
        .is_some_and(|deadline| time.elapsed() >= deadline)
    {
        return false;
    }
    let animation = &mut clip.animation;
    let Some(motion) = motions.get(animation.motion()) else {
        return !matches!(
            asset_server.get_load_state(animation.motion()),
            LoadState::Failed | LoadState::Unloaded
        );
    };
    if motion.fps == 0 || motion.num_frames == 0 || animation.advance(motion, time) {
        return false;
    }
    clip.start_by = None;

    // Layer only the visible joint pose over the normal animator, without
    // replacing SkeletalAnimation, editing commands or emitting frame events.
    let fraction = animation.current_frame_fract();
    let frame = animation.current_frame_index();
    let next = animation.next_frame_index();
    let weight = animation
        .interpolate_weight()
        .map_or(1.0, |weight| (weight * FRAC_PI_2).sin());
    for (index, &joint) in skin.joints.iter().enumerate() {
        let position = motion.sample_translation(index, fraction, frame, next);
        let rotation = motion.sample_rotation(index, fraction, frame, next);
        let scale = motion.sample_scale(index, fraction, frame, next);
        if position.is_none() && rotation.is_none() && scale.is_none() {
            continue;
        }
        let Ok(mut transform) = transforms.get_mut(joint) else {
            continue;
        };
        base.0.push((joint, *transform));
        if let Some(position) = position {
            transform.translation = transform.translation.lerp(position, weight);
        }
        if let Some(rotation) = rotation {
            transform.rotation = transform.rotation.slerp(rotation, weight);
        }
        if let Some(scale) = scale {
            transform.scale = transform.scale.lerp(Vec3::splat(scale), weight);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use bevy::{
        asset::AssetPlugin,
        ecs::system::{CommandQueue, SystemState},
        prelude::{AddAsset, Events, TaskPoolPlugin},
    };
    use rose_game_common::messages::pet::PetMessage;
    use rose_network_common::Packet;
    use rose_network_irose::pet_packets::PacketServerPet;

    use super::*;
    use crate::{
        animation::{AnimationFrameEvent, ZmoAssetBone},
        resources::ClientEntityList,
    };

    fn catalog() -> PetDatabase {
        serde_json::from_str::<PetDatabase>(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../rose-offline/rose-data-json/content/pets.json"
        )))
        .unwrap()
        .build_index()
    }

    fn appearance(entity_id: ClientEntityId) -> PetAppearance {
        PetAppearance {
            entity_id,
            owner_entity_id: Some(ClientEntityId(7)),
            kind: 2,
            name: "Ronya".into(),
            equipment: [1001, 1004, 1002, 1003],
            run_speed: 640,
        }
    }

    #[test]
    fn equipment_uses_item_numbers_and_checked_dummy_mapping() {
        let mut catalog = catalog();
        assert_eq!(
            clothes_texture(&catalog, 1001),
            Some("3DDATA/PET/BODY/RONYA_AVATAR_HALLOWEEN_1112.DDS")
        );
        assert_eq!(clothes_texture(&catalog, 1), None);
        assert_eq!(clothes_texture(&catalog, 0), None);
        for (slot, item, model, dummy) in [(1, 1004, 3, 0), (2, 1002, 1, 8), (3, 1003, 2, 3)] {
            assert_eq!(
                accessory(&catalog, slot, item),
                Some(Accessory {
                    model,
                    dummy,
                    scale: 1.0
                })
            );
        }
        assert_eq!(accessory(&catalog, 1, 1002), None);
        assert_eq!(accessory(&catalog, 2, 1), None);
        assert_eq!(accessory(&catalog, 2, 0), None);

        let mut world = World::new();
        let root = world.spawn_empty().id();
        let bone = world.spawn_empty().id();
        let dummy = world.spawn_empty().id();
        let skin = SkinnedMesh {
            joints: vec![bone, dummy],
            ..Default::default()
        };
        let offset = DummyBoneOffset::new(1);
        assert_eq!(accessory_parent(root, &skin, &offset, 0), dummy);
        assert_eq!(accessory_parent(root, &skin, &offset, 8), root);

        catalog.accessory_dummies.clear();
        let row = catalog
            .accessories
            .iter_mut()
            .find(|row| row.id == 1)
            .unwrap();
        row.scale = 125;
        assert_eq!(
            accessory(&catalog, 2, 1002),
            Some(Accessory {
                model: 1,
                dummy: 4,
                scale: 1.25
            })
        );
        catalog
            .accessories
            .iter_mut()
            .find(|row| row.id == 1)
            .unwrap()
            .scale = 0;
        assert_eq!(accessory(&catalog, 2, 1002).unwrap().scale, 1.0);
    }

    #[test]
    fn clips_match_the_server_pet_kind_and_motion_subtype() {
        let catalog = catalog();
        let appearance = appearance(ClientEntityId(1));
        assert!(confirmed_kind(&catalog, &appearance, NpcId::new(1895).unwrap()).is_none());
        let group = confirmed_kind(&catalog, &appearance, NpcId::new(1885).unwrap())
            .unwrap()
            .group;
        assert_eq!(
            motion_path(&catalog, group, PetMotionKind::Emotion, 2),
            Some("3DDATA/MOTION/NPC/RONYA/RONYA_SKILL01.ZMO")
        );
        assert_eq!(
            motion_path(&catalog, group, PetMotionKind::Special, 1),
            Some("3DDATA/MOTION/NPC/RONYA/RONYA_EAT.ZMO")
        );
        assert_eq!(
            motion_path(&catalog, group, PetMotionKind::Special, 2),
            Some("3DDATA/MOTION/NPC/RONYA/RONYA_WATER.ZMO")
        );
        assert_eq!(
            motion_path(&catalog, group, PetMotionKind::Special, 3),
            None
        );
        assert_eq!(motion_path(&catalog, 0, PetMotionKind::Emotion, 2), None);
        assert_eq!(catalog.get_group(group).unwrap().idle_motions.len(), 4);
    }

    #[test]
    fn packet_dispatch_captures_the_spawn_not_the_reused_wire_id() {
        use super::super::{decode_server, queue_world_message};
        use rose_game_common::messages::server::ServerMessage;

        fn queue(commands: &mut Commands, list: &ClientEntityList, message: PetMessage) {
            let packet = Packet::from(&PacketServerPet { message: &message });
            let Some(ServerMessage::Pet(decoded)) = decode_server(&packet).unwrap() else {
                panic!("expected a pet reply")
            };
            assert!(queue_world_message(commands, list, &decoded));
        }

        let mut world = World::new();
        let mut buffer = CommandQueue::default();
        let mut list = ClientEntityList::default();
        let id = ClientEntityId(42);
        let motion = PetMessage::Motion {
            entity_id: id,
            kind: PetMotionKind::Special,
            id: 2,
        };
        let original = {
            let mut commands = Commands::new(&mut buffer, &world);
            let original = commands
                .spawn(ClientEntity::new(id, ClientEntityType::Monster))
                .id();
            list.add(id, original);
            queue(&mut commands, &list, PetMessage::Appearance(appearance(id)));
            queue(&mut commands, &list, motion.clone());
            original
        };
        buffer.apply(&mut world);
        let registered = world.get::<WorldPet>(original).unwrap();
        let request = registered.pose.request.as_ref().unwrap();
        assert_eq!((request.kind, request.id), (PetMotionKind::Special, 2));

        let replacement = {
            let mut commands = Commands::new(&mut buffer, &world);
            queue(&mut commands, &list, PetMessage::Appearance(appearance(id)));
            queue(&mut commands, &list, motion.clone());
            commands.entity(original).despawn_recursive();
            list.remove(id);
            queue(&mut commands, &list, PetMessage::Appearance(appearance(id)));
            let replacement = commands
                .spawn(ClientEntity::new(id, ClientEntityType::Monster))
                .id();
            list.add(id, replacement);
            queue(&mut commands, &list, motion);
            assert!(!queue_world_message(
                &mut commands,
                &list,
                &PetMessage::List { pets: vec![] }
            ));
            replacement
        };
        buffer.apply(&mut world);
        assert!(world.get_entity(original).is_none());
        assert!(world.get::<WorldPet>(replacement).is_none());
    }

    fn assets_app() -> App {
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()));
        app
    }

    #[test]
    fn changing_clothes_does_not_mutate_a_shared_material_and_can_restore_it() {
        let mut app = assets_app();
        app.add_asset::<ObjectMaterial>().add_asset::<Image>();
        let base_texture = app
            .world
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        let clothes = app
            .world
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        let shared = app
            .world
            .resource_mut::<Assets<ObjectMaterial>>()
            .add(ObjectMaterial {
                base_texture: Some(base_texture.clone()),
                two_sided: true,
                ..Default::default()
            });
        let part = app
            .world
            .spawn((Handle::<Mesh>::default(), shared.clone()))
            .id();
        let bystander = app
            .world
            .spawn((Handle::<Mesh>::default(), shared.clone()))
            .id();
        let model = NpcModel {
            npc_id: NpcId::new(1885).unwrap(),
            model_parts: vec![part],
            action_motions: Default::default(),
            root_bone_position: Vec3::ZERO,
        };
        let mut wardrobe = Wardrobe::default();
        let mut state = SystemState::<(
            Query<&mut Handle<ObjectMaterial>, With<Handle<Mesh>>>,
            ResMut<Assets<ObjectMaterial>>,
        )>::new(&mut app.world);
        let (mut parts, mut materials) = state.get_mut(&mut app.world);
        apply_clothes(
            &mut wardrobe,
            &model,
            clothes.clone(),
            &mut parts,
            &mut materials,
        );
        let dressed = materials.get(parts.get(part).unwrap()).unwrap();
        assert_eq!(dressed.base_texture.as_ref(), Some(&clothes));
        assert!(dressed.two_sided);
        assert_eq!(parts.get(bystander).unwrap(), &shared);
        assert_eq!(
            materials.get(&shared).unwrap().base_texture.as_ref(),
            Some(&base_texture)
        );
        restore_materials(&mut wardrobe, &mut parts);
        assert_eq!(parts.get(part).unwrap(), &shared);
    }

    #[test]
    fn pet_overlay_releases_the_pose_on_completion_or_movement_without_frame_events() {
        fn tick(app: &mut App, millis: u64) {
            let mut time = app.world.resource_mut::<Time>();
            let instant = time.startup() + Duration::from_millis(millis);
            time.update_with_instant(instant);
            app.update();
        }

        let mut app = assets_app();
        app.add_asset::<ZmoAsset>()
            .add_event::<AnimationFrameEvent>()
            .init_resource::<Time>()
            .init_resource::<BasePetPose>()
            .insert_resource(Config::default())
            .insert_resource(PetCatalog(OnceLock::from(Some(catalog()))))
            .add_systems(PreUpdate, restore_base_pose)
            .add_systems(PostUpdate, update_pet_poses);
        let original = Transform::from_translation(Vec3::X);
        let joint = app.world.spawn(original).id();
        let id = ClientEntityId(42);
        let idle = Handle::<ZmoAsset>::default();
        let actor = app
            .world
            .spawn((
                ClientEntity::new(id, ClientEntityType::Monster),
                NpcModel {
                    npc_id: NpcId::new(1885).unwrap(),
                    model_parts: vec![],
                    action_motions: Default::default(),
                    root_bone_position: Vec3::ZERO,
                },
                SkinnedMesh {
                    joints: vec![joint],
                    ..Default::default()
                },
                Command::with_stop(),
                NextCommand::default(),
                SkeletalAnimation::repeat(idle.clone(), None),
            ))
            .id();
        attach_appearance(&mut app.world, actor, appearance(id));
        let motion = app.world.resource_mut::<Assets<ZmoAsset>>().add(ZmoAsset {
            num_frames: 2,
            fps: 10,
            frame_events: vec![1, 2],
            interpolation_interval: 0.001,
            bones: vec![ZmoAssetBone {
                translation: vec![Vec3::Y; 2],
                ..Default::default()
            }],
            animation_texture: None,
        });
        let start = |app: &mut App| {
            app.world.get_mut::<WorldPet>(actor).unwrap().pose.clip = Some(PetClip {
                animation: SkeletalAnimation::once(motion.clone()),
                start_by: Some(CLIP_START_WINDOW),
            });
        };
        start(&mut app);
        tick(&mut app, 0);
        tick(&mut app, 50);
        assert_eq!(
            app.world.get::<Transform>(joint).unwrap().translation,
            Vec3::Y
        );
        tick(&mut app, 250);
        assert_eq!(app.world.get::<Transform>(joint).unwrap(), &original);
        assert!(app
            .world
            .get::<WorldPet>(actor)
            .unwrap()
            .pose
            .clip
            .is_none());

        start(&mut app);
        tick(&mut app, 275);
        assert_eq!(
            app.world.get::<Transform>(joint).unwrap().translation,
            Vec3::Y
        );
        app.world
            .entity_mut(actor)
            .insert(NextCommand::with_move(Vec3::Z, None, None));
        tick(&mut app, 300);
        assert_eq!(app.world.get::<Transform>(joint).unwrap(), &original);
        assert!(app
            .world
            .get::<WorldPet>(actor)
            .unwrap()
            .pose
            .clip
            .is_none());
        assert!(app.world.get::<Command>(actor).unwrap().is_stop());
        assert!(app.world.get::<NextCommand>(actor).unwrap().is_some());
        assert_eq!(
            app.world.get::<SkeletalAnimation>(actor).unwrap().motion(),
            &idle
        );
        assert!(app
            .world
            .resource::<Events<AnimationFrameEvent>>()
            .is_empty());
    }
}
