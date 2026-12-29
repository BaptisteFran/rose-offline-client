use std::{borrow::Cow, collections::HashMap, sync::Arc};

use anyhow::{ensure, Context};
use arrayvec::ArrayVec;
use bevy::{
    math::{Mat4, Quat, Vec3},
    prelude::{
        AssetServer, Assets, BuildChildren, Color, Commands, Component, ComputedVisibility,
        DespawnRecursiveExt, Entity, GlobalTransform, Handle, Image, Mesh, Resource, SpatialBundle,
        Transform, Visibility,
    },
    render::{
        mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
        view::NoFrustumCulling,
    },
};
use enum_map::{enum_map, EnumMap};

use rose_data::{
    is_ride_part_type, CharacterMotionAction, CharacterMotionDatabase, EffectDatabase,
    EquipmentIndex, EquipmentItem, ItemClass, ItemDatabase, ItemReference, ItemType, NpcDatabase,
    NpcId, NpcMotionAction, VehicleMotionAction, VehiclePartIndex, VehicleType,
};
use rose_data_json::FullCharacterMotionCatalog;
use rose_file_readers::{
    ChrFile, RoseFile, RoseFileReader, VfsPathBuf, VirtualFilesystem, ZmdFile, ZmoChannel, ZmoFile,
    ZscFile,
};
use rose_game_common::components::{
    CharacterGender, CharacterInfo, Costume, DroppedItem, Equipment, EquipmentItemDatabase,
};
use serde::Deserialize;

use crate::{
    animation::{AnimatedAccessory, SkeletalAnimation, ZmoAsset},
    asset_source::AssetDirectory,
    components::{
        CharacterModel, CharacterModelPart, CharacterModelPartIndex, DummyBoneOffset,
        ItemDropModel, NpcModel, PersonalStoreModel, VehicleModel,
    },
    effect_loader::spawn_effect,
    render::{
        EffectMeshMaterial, ObjectMaterial, ObjectMaterialGlow, ParticleMaterial, RefinedPart,
        TrailEffect,
    },
    zms_asset_loader::ZmsMaterialNumFaces,
};

const TRAIL_COLOURS: [Color; 9] = [
    Color::rgba(1.0, 0.0, 0.0, 1.0),
    Color::rgba(0.0, 1.0, 0.0, 1.0),
    Color::rgba(0.0, 0.0, 1.0, 1.0),
    Color::rgba(0.0, 0.0, 0.0, 1.0),
    Color::rgba(1.0, 1.0, 1.0, 1.0),
    Color::rgba(1.0, 1.0, 0.0, 1.0),
    Color::rgba(0.6, 0.6, 0.6, 1.0),
    Color::rgba(1.0, 0.0, 1.0, 1.0),
    Color::rgba(1.0, 0.5, 0.0, 1.0),
];

const CART_SKELETON_PATH: &str = "3DDATA/PAT/CART/CART01.ZMD";

pub(crate) const PAT_PARTS: [VehiclePartIndex; 4] = [
    VehiclePartIndex::Body,
    VehiclePartIndex::Engine,
    VehiclePartIndex::Leg,
    VehiclePartIndex::Arms,
];

#[derive(Deserialize)]
struct MountAppearance {
    item_number: usize,
    npc_id: NpcId,
    scale: Option<f32>,
    rider: MountRider,
}

#[derive(Deserialize)]
struct MountRider {
    bone: String,
    #[serde(default)]
    position: [f32; 3],
    #[serde(default)]
    rotation: [f32; 3],
    motion: Option<usize>,
}

#[derive(Deserialize)]
struct MountAppearances {
    format_version: u32,
    mounts: Vec<MountAppearance>,
}

/// Mounted on the server, independently of whether local visual assets exist.
#[derive(Component)]
pub(crate) struct MountState {
    pub item_number: usize,
    pub run_speed: f32,
}

#[derive(Resource)]
pub(crate) struct MountAppearanceCatalog {
    mounts: HashMap<usize, MountAppearance>,
    motion_paths: Vec<Vec<Option<String>>>,
}

impl MountAppearanceCatalog {
    pub(crate) fn load(assets: AssetDirectory<'_>) -> anyhow::Result<Self> {
        let mounts: MountAppearances = assets.read_json("mounts.json")?;
        ensure!(
            mounts.format_version == 1,
            "unsupported mounts.json version"
        );
        let motions: FullCharacterMotionCatalog = assets.read_json("character_motions.json")?;
        Self::from_rows(mounts.mounts, motions.motion_paths)
    }

    pub(crate) fn contains(&self, item_number: usize) -> bool {
        self.mounts.contains_key(&item_number)
    }

    fn from_rows(
        rows: Vec<MountAppearance>,
        motion_paths: Vec<Vec<Option<String>>>,
    ) -> anyhow::Result<Self> {
        let mut mounts = HashMap::with_capacity(rows.len());
        for row in rows {
            let item_number = row.item_number;
            ensure!(item_number != 0, "reserved mount item number 0");
            ensure!(
                mounts.insert(item_number, row).is_none(),
                "duplicate mount {item_number}"
            );
        }
        Ok(Self {
            mounts,
            motion_paths,
        })
    }
}

pub(crate) struct SpawnedMount {
    pub skin: SkinnedMesh,
    pub seat_bone: Entity,
    pub seat_offset: Transform,
    pub scale: f32,
    // Stop, walk, run, from this NPC's CHR entry.
    pub motions: [Handle<ZmoAsset>; 3],
    pub rider_motion: Handle<ZmoAsset>,
}

pub(crate) struct SpawnedVehicle {
    pub model: VehicleModel,
    pub skin: SkinnedMesh,
    pub dummy_bone_offset: DummyBoneOffset,
    pub is_ride: bool,
}

#[derive(Resource)]
pub struct ModelLoader {
    vfs: Arc<VirtualFilesystem>,
    character_motion_database: Arc<CharacterMotionDatabase>,
    effect_database: Arc<EffectDatabase>,
    item_database: Arc<ItemDatabase>,
    npc_database: Arc<NpcDatabase>,
    trail_effect_image: Handle<Image>,
    specular_image: Handle<Image>,

    // Male
    skeleton_male: ZmdFile,
    face_male: ZscFile,
    hair_male: ZscFile,
    head_male: ZscFile,
    body_male: ZscFile,
    arms_male: ZscFile,
    feet_male: ZscFile,

    // Female
    skeleton_female: ZmdFile,
    face_female: ZscFile,
    hair_female: ZscFile,
    head_female: ZscFile,
    body_female: ZscFile,
    arms_female: ZscFile,
    feet_female: ZscFile,

    // Gender neutral
    face_item: ZscFile,
    back: ZscFile,
    weapon: ZscFile,
    sub_weapon: ZscFile,

    // Vehicle
    skeleton_cart: ZmdFile,
    skeleton_castle_gear: ZmdFile,
    vehicle: ZscFile,

    // Npc
    npc_chr: ChrFile,
    npc_zsc: ZscFile,

    // Field Item
    field_item: ZscFile,
    field_item_motion_path: String,
}

impl ModelLoader {
    pub fn new(
        vfs: Arc<VirtualFilesystem>,
        character_motion_database: Arc<CharacterMotionDatabase>,
        effect_database: Arc<EffectDatabase>,
        item_database: Arc<ItemDatabase>,
        npc_database: Arc<NpcDatabase>,
        trail_effect_image: Handle<Image>,
        specular_image: Handle<Image>,
    ) -> Result<ModelLoader, anyhow::Error> {
        Ok(ModelLoader {
            // Male
            skeleton_male: vfs.read_file::<ZmdFile, _>("3DDATA/AVATAR/MALE.ZMD")?,
            face_male: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_MFACE.ZSC")?,
            hair_male: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_MHAIR.ZSC")?,
            head_male: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_MCAP.ZSC")?,
            body_male: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_MBODY.ZSC")?,
            arms_male: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_MARMS.ZSC")?,
            feet_male: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_MFOOT.ZSC")?,

            // Female
            skeleton_female: vfs.read_file::<ZmdFile, _>("3DDATA/AVATAR/FEMALE.ZMD")?,
            face_female: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_WFACE.ZSC")?,
            hair_female: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_WHAIR.ZSC")?,
            head_female: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_WCAP.ZSC")?,
            body_female: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_WBODY.ZSC")?,
            arms_female: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_WARMS.ZSC")?,
            feet_female: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_WFOOT.ZSC")?,

            // Gender neutral
            face_item: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_FACEIEM.ZSC")?, // Not a typo
            back: vfs.read_file::<ZscFile, _>("3DDATA/AVATAR/LIST_BACK.ZSC")?,
            weapon: vfs.read_file::<ZscFile, _>("3DDATA/WEAPON/LIST_WEAPON.ZSC")?,
            sub_weapon: vfs.read_file::<ZscFile, _>("3DDATA/WEAPON/LIST_SUBWPN.ZSC")?,

            // Vehicle
            skeleton_cart: vfs.read_file::<ZmdFile, _>(CART_SKELETON_PATH)?,
            skeleton_castle_gear: vfs
                .read_file::<ZmdFile, _>("3DDATA/PAT/CASTLEGEAR/CASTLEGEAR02/CASTLEGEAR02.ZMD")?,
            vehicle: vfs.read_file::<ZscFile, _>("3DDATA/PAT/LIST_PAT.ZSC")?,

            // NPC
            npc_chr: vfs.read_file::<ChrFile, _>("3DDATA/NPC/LIST_NPC.CHR")?,
            npc_zsc: vfs.read_file::<ZscFile, _>("3DDATA/NPC/PART_NPC.ZSC")?,

            // Field items
            field_item: vfs.read_file::<ZscFile, _>("3DDATA/ITEM/LIST_FIELDITEM.ZSC")?,
            field_item_motion_path: "3DDATA/MOTION/ITEM_ANI.ZMO".to_string(),

            vfs,
            character_motion_database,
            effect_database,
            item_database,
            npc_database,
            trail_effect_image,
            specular_image,
        })
    }

    pub fn get_skeleton(&self, gender: CharacterGender) -> &ZmdFile {
        match gender {
            CharacterGender::Male => &self.skeleton_male,
            CharacterGender::Female => &self.skeleton_female,
        }
    }

    pub fn get_model_list(
        &self,
        gender: CharacterGender,
        model_part: CharacterModelPart,
    ) -> &ZscFile {
        match model_part {
            CharacterModelPart::CharacterFace => match gender {
                CharacterGender::Male => &self.face_male,
                CharacterGender::Female => &self.face_female,
            },
            CharacterModelPart::CharacterHair => match gender {
                CharacterGender::Male => &self.hair_male,
                CharacterGender::Female => &self.hair_female,
            },
            CharacterModelPart::FaceItem => &self.face_item,
            CharacterModelPart::Head => match gender {
                CharacterGender::Male => &self.head_male,
                CharacterGender::Female => &self.head_female,
            },
            CharacterModelPart::Body => match gender {
                CharacterGender::Male => &self.body_male,
                CharacterGender::Female => &self.body_female,
            },
            CharacterModelPart::Hands => match gender {
                CharacterGender::Male => &self.arms_male,
                CharacterGender::Female => &self.arms_female,
            },
            CharacterModelPart::Feet => match gender {
                CharacterGender::Male => &self.feet_male,
                CharacterGender::Female => &self.feet_female,
            },
            CharacterModelPart::Back => &self.back,
            CharacterModelPart::Weapon => &self.weapon,
            CharacterModelPart::SubWeapon => &self.sub_weapon,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_npc_model(
        &self,
        commands: &mut Commands,
        asset_server: &AssetServer,
        effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
        particle_materials: &mut Assets<ParticleMaterial>,
        object_materials: &mut Assets<ObjectMaterial>,
        skinned_mesh_inverse_bindposes_assets: &mut Assets<SkinnedMeshInverseBindposes>,
        model_entity: Entity,
        npc_id: NpcId,
    ) -> Option<(NpcModel, SkinnedMesh, DummyBoneOffset)> {
        let npc_model_data = self.npc_chr.npcs.get(&npc_id.get())?;
        let (skinned_mesh, root_bone_position, dummy_bone_offset) = if let Some(skeleton) = self
            .npc_chr
            .skeleton_files
            .get(npc_model_data.skeleton_index as usize)
            .and_then(|p| self.vfs.read_file::<ZmdFile, _>(p).ok())
        {
            (
                spawn_skeleton(
                    commands,
                    model_entity,
                    &skeleton,
                    skinned_mesh_inverse_bindposes_assets,
                ),
                if let Some(root_bone) = skeleton.bones.first() {
                    Vec3::new(
                        root_bone.position.x,
                        root_bone.position.z,
                        -root_bone.position.y,
                    ) / 100.0
                } else {
                    Vec3::ZERO
                },
                skeleton.bones.len(),
            )
        } else {
            (SkinnedMesh::default(), Vec3::ZERO, 0)
        };

        let mut model_parts = Vec::with_capacity(16);
        for model_id in npc_model_data.model_ids.iter() {
            let mut parts = spawn_model(
                commands,
                asset_server,
                object_materials,
                model_entity,
                &self.npc_zsc,
                *model_id as usize,
                Some(&skinned_mesh),
                None,
                dummy_bone_offset,
                false,
                &self.specular_image,
                None,
            );
            model_parts.append(&mut parts);
        }

        for (link_dummy_bone_id, effect_id) in npc_model_data.effect_ids.iter() {
            if let Some(effect_path) = self.npc_chr.effect_files.get(*effect_id as usize) {
                if let Some(dummy_bone_entity) = skinned_mesh
                    .joints
                    .get(dummy_bone_offset + *link_dummy_bone_id as usize)
                {
                    if let Some(effect_entity) = spawn_effect(
                        &self.vfs,
                        commands,
                        asset_server,
                        particle_materials,
                        effect_mesh_materials,
                        effect_path.into(),
                        false,
                        None,
                    ) {
                        commands.entity(*dummy_bone_entity).add_child(effect_entity);
                        model_parts.push(effect_entity);
                    }
                }
            }
        }

        if let Some(npc_data) = self.npc_database.get_npc(npc_id) {
            if npc_data.right_hand_part_index != 0 {
                let mut parts = spawn_model(
                    commands,
                    asset_server,
                    object_materials,
                    model_entity,
                    &self.weapon,
                    npc_data.right_hand_part_index as usize,
                    Some(&skinned_mesh),
                    None,
                    dummy_bone_offset,
                    false,
                    &self.specular_image,
                    None,
                );
                model_parts.append(&mut parts);
            }

            if npc_data.left_hand_part_index != 0 {
                let mut parts = spawn_model(
                    commands,
                    asset_server,
                    object_materials,
                    model_entity,
                    &self.sub_weapon,
                    npc_data.left_hand_part_index as usize,
                    Some(&skinned_mesh),
                    None,
                    dummy_bone_offset,
                    false,
                    &self.specular_image,
                    None,
                );
                model_parts.append(&mut parts);
            }
        }

        let action_motions = enum_map! {
            action => {
                if let Some(motion_data) = self.npc_database.get_npc_action_motion(npc_id, action) {
                    asset_server.load(motion_data.path.path())
                } else {
                    Handle::default()
                }
            }
        };

        Some((
            NpcModel {
                npc_id,
                model_parts,
                action_motions,
                root_bone_position,
            },
            skinned_mesh,
            DummyBoneOffset::new(dummy_bone_offset),
        ))
    }

    pub fn spawn_personal_store_model(
        &self,
        commands: &mut Commands,
        asset_server: &AssetServer,
        object_materials: &mut Assets<ObjectMaterial>,
        model_entity: Entity,
        skin: usize,
    ) -> PersonalStoreModel {
        let root_bone = commands
            .spawn((
                Visibility::default(),
                ComputedVisibility::default(),
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();
        commands.entity(model_entity).add_child(root_bone);

        let model_parts = spawn_model(
            commands,
            asset_server,
            object_materials,
            root_bone,
            &self.field_item,
            260 + skin,
            None,
            None,
            0,
            false,
            &self.specular_image,
            None,
        );

        PersonalStoreModel {
            skin,
            model: root_bone,
            model_parts,
        }
    }

    pub fn spawn_item_drop_model(
        &self,
        commands: &mut Commands,
        asset_server: &AssetServer,
        object_materials: &mut Assets<ObjectMaterial>,
        model_entity: Entity,
        dropped_item: Option<&DroppedItem>,
    ) -> (ItemDropModel, Handle<ZmoAsset>) {
        let model_id = match dropped_item {
            Some(DroppedItem::Item(item)) => self
                .item_database
                .get_base_item(item.get_item_reference())
                .map(|item_data| item_data.field_model_index)
                .unwrap_or(0) as usize,
            Some(DroppedItem::Money(_)) => 0,
            _ => 0,
        };

        let root_bone = commands
            .spawn((
                Visibility::default(),
                ComputedVisibility::default(),
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();
        commands.entity(model_entity).add_child(root_bone);

        (
            ItemDropModel {
                dropped_item: dropped_item.cloned(),
                root_bone,
                model_parts: spawn_model(
                    commands,
                    asset_server,
                    object_materials,
                    root_bone,
                    &self.field_item,
                    model_id,
                    None,
                    None,
                    0,
                    false,
                    &self.specular_image,
                    None,
                ),
            },
            asset_server.load(&self.field_item_motion_path),
        )
    }

    pub fn load_character_action_motions(
        &self,
        asset_server: &AssetServer,
        character_info: &CharacterInfo,
        equipment: &Equipment,
    ) -> EnumMap<CharacterMotionAction, Handle<ZmoAsset>> {
        let weapon_motion_type = self
            .item_database
            .get_equipped_weapon_item_data(equipment, EquipmentIndex::Weapon)
            .map(|item_data| item_data.motion_type)
            .unwrap_or(0) as usize;
        let gender_index = match character_info.gender {
            CharacterGender::Male => 0,
            CharacterGender::Female => 1,
        };
        let get_motion = |action| {
            if let Some(motion_data) = self.character_motion_database.get_character_action_motion(
                action,
                weapon_motion_type,
                gender_index,
            ) {
                return asset_server.load(motion_data.path.path());
            }

            if gender_index == 1 {
                if let Some(motion_data) = self
                    .character_motion_database
                    .get_character_action_motion(action, weapon_motion_type, 0)
                {
                    return asset_server.load(motion_data.path.path());
                }
            }

            if let Some(motion_data) =
                self.character_motion_database
                    .get_character_action_motion(action, 0, gender_index)
            {
                return asset_server.load(motion_data.path.path());
            }

            if gender_index == 1 {
                if let Some(motion_data) = self
                    .character_motion_database
                    .get_character_action_motion(action, 0, 0)
                {
                    return asset_server.load(motion_data.path.path());
                }
            }

            Handle::default()
        };
        enum_map! {
            action => get_motion(action),
        }
    }

    fn spawn_weapon_trail(
        &self,
        commands: &mut Commands,
        model_list: &ZscFile,
        model_id: usize,
        base_effect_index: usize,
        colour: Color,
        duration: f32,
    ) -> Option<Entity> {
        let object = model_list.objects.get(model_id)?;
        let start_position = object.effects.get(base_effect_index)?.position;
        let end_position = object.effects.get(base_effect_index + 1)?.position;
        Some(
            commands
                .spawn((
                    TrailEffect {
                        colour,
                        duration,
                        start_offset: Vec3::new(
                            start_position.x,
                            start_position.z,
                            -start_position.y,
                        ) / 100.0,
                        end_offset: Vec3::new(end_position.x, end_position.z, -end_position.y)
                            / 100.0,
                        trail_texture: self.trail_effect_image.clone_weak(),
                        distance_per_point: 10.0 / 100.0,
                    },
                    Transform::default(),
                    GlobalTransform::default(),
                    Visibility::default(),
                    ComputedVisibility::default(),
                ))
                .id(),
        )
    }

    fn spawn_character_gem_effect(
        &self,
        commands: &mut Commands,
        asset_server: &AssetServer,
        particle_materials: &mut Assets<ParticleMaterial>,
        effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
        model_list: &ZscFile,
        model_parts: &[Entity],
        item_model_id: usize,
        gem_item_number: usize,
        gem_position: usize,
    ) -> Option<Entity> {
        let gem_item = self.item_database.get_gem_item(gem_item_number)?;
        let gem_effect_id = gem_item.gem_effect_id?;
        let gem_effect = self.effect_database.get_effect(gem_effect_id)?;
        let effect_file_id = gem_effect.point_effects.get(0)?;
        let effect_file = self.effect_database.get_effect_file(*effect_file_id)?;

        let zsc_object = model_list.objects.get(item_model_id)?;
        let gem_effect_point = zsc_object.effects.get(gem_position)?;
        let parent_part_entity = model_parts.get(gem_effect_point.parent.unwrap_or(0) as usize)?;

        let effect_entity = spawn_effect(
            &self.vfs,
            commands,
            asset_server,
            particle_materials,
            effect_mesh_materials,
            effect_file.into(),
            false,
            None,
        )?;

        commands
            .entity(*parent_part_entity)
            .add_child(effect_entity);

        commands.entity(effect_entity).insert(
            Transform::from_translation(
                Vec3::new(
                    gem_effect_point.position.x,
                    gem_effect_point.position.z,
                    -gem_effect_point.position.y,
                ) / 100.0,
            )
            .with_rotation(Quat::from_xyzw(
                gem_effect_point.rotation.x,
                gem_effect_point.rotation.z,
                -gem_effect_point.rotation.y,
                gem_effect_point.rotation.w,
            )),
        );

        Some(effect_entity)
    }

    pub fn spawn_character_weapon_trail(
        &self,
        commands: &mut Commands,
        equipment: &Equipment,
        weapon_bone_entity: Entity,
        subweapon_bone_entity: Entity,
    ) -> ArrayVec<Entity, 2> {
        let weapon_item_number = if let Some(weapon_item_number) = equipment.equipped_items
            [EquipmentIndex::Weapon]
            .as_ref()
            .map(|equipment_item| equipment_item.item.item_number)
        {
            weapon_item_number
        } else {
            return ArrayVec::default();
        };

        let weapon_item_data = if let Some(weapon_item_data) =
            self.item_database.get_weapon_item(weapon_item_number)
        {
            weapon_item_data
        } else {
            return ArrayVec::default();
        };

        let weapon_effect_data = if let Some(weapon_effect_data) = weapon_item_data
            .effect_id
            .and_then(|id| self.effect_database.get_effect(id))
        {
            weapon_effect_data
        } else {
            return ArrayVec::default();
        };

        let trail_colour_index =
            if let Some(trail_colour_index) = weapon_effect_data.trail_colour_index {
                trail_colour_index
            } else {
                return ArrayVec::default();
            };

        let colour = TRAIL_COLOURS
            .get(trail_colour_index.get())
            .cloned()
            .unwrap_or(Color::WHITE);

        let mut parts = ArrayVec::new();

        if let Some(trail_entity) = self.spawn_weapon_trail(
            commands,
            &self.weapon,
            weapon_item_number,
            0,
            colour,
            weapon_effect_data.trail_duration.as_secs_f32(),
        ) {
            commands.entity(weapon_bone_entity).add_child(trail_entity);
            parts.push(trail_entity);
        }

        // If the weapon is dual wield, add trail to the off hand weapon
        if matches!(
            weapon_item_data.item_data.class,
            ItemClass::Katar | ItemClass::DualSwords
        ) {
            if let Some(trail_entity) = self.spawn_weapon_trail(
                commands,
                &self.weapon,
                weapon_item_number,
                2,
                colour,
                weapon_effect_data.trail_duration.as_secs_f32(),
            ) {
                commands
                    .entity(subweapon_bone_entity)
                    .add_child(trail_entity);
                parts.push(trail_entity);
            }
        }

        parts
    }

    pub(crate) fn visual_equipment<'a>(
        &self,
        gender: CharacterGender,
        equipment: &'a Equipment,
        costume: Option<&Costume>,
    ) -> Cow<'a, Equipment> {
        overlay_costume(equipment, costume, |_, item| {
            self.has_equipment_model(gender, item.item)
        })
    }

    pub(crate) fn has_equipment_model(&self, gender: CharacterGender, item: ItemReference) -> bool {
        EquipmentIndex::try_from(item.item_type).is_ok()
            && self.item_database.get_base_item(item).is_some()
            && self.model_has_assets(
                self.get_model_list(gender, CharacterModelPart::from(item.item_type)),
                item.item_number,
            )
    }

    fn model_has_assets(&self, list: &ZscFile, id: usize) -> bool {
        list.objects.get(id).is_some_and(|object| {
            !object.parts.is_empty()
                && object.parts.iter().all(|part| {
                    list.meshes.get(part.mesh_id as usize).is_some_and(|mesh| {
                        !mesh.path().as_os_str().is_empty() && self.vfs.exists(mesh)
                    }) && list
                        .materials
                        .get(part.material_id as usize)
                        .is_some_and(|material| {
                            !material.path.path().as_os_str().is_empty()
                                && self.vfs.exists(&material.path)
                        })
                })
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_character_model(
        &self,
        commands: &mut Commands,
        asset_server: &AssetServer,
        object_materials: &mut Assets<ObjectMaterial>,
        particle_materials: &mut Assets<ParticleMaterial>,
        effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
        skinned_mesh_inverse_bindposes_assets: &mut Assets<SkinnedMeshInverseBindposes>,
        model_entity: Entity,
        character_info: &CharacterInfo,
        equipment: &Equipment,
        costume: Option<&Costume>,
    ) -> (CharacterModel, SkinnedMesh, DummyBoneOffset) {
        let equipment = &*self.visual_equipment(character_info.gender, equipment, costume);
        let skeleton = self.get_skeleton(character_info.gender);
        let dummy_bone_offset = skeleton.bones.len();
        let skinned_mesh = spawn_skeleton(
            commands,
            model_entity,
            skeleton,
            skinned_mesh_inverse_bindposes_assets,
        );
        let mut model_parts = EnumMap::default();

        for model_part in [
            CharacterModelPart::CharacterFace,
            CharacterModelPart::CharacterHair,
            CharacterModelPart::Head,
            CharacterModelPart::FaceItem,
            CharacterModelPart::Body,
            CharacterModelPart::Hands,
            CharacterModelPart::Feet,
            CharacterModelPart::Back,
            CharacterModelPart::Weapon,
            CharacterModelPart::SubWeapon,
        ] {
            if let Some(model_id) =
                get_model_part_index(&self.item_database, character_info, equipment, model_part)
            {
                model_parts[model_part] = (
                    model_id,
                    self.spawn_character_model_part(
                        character_info,
                        model_part,
                        commands,
                        asset_server,
                        object_materials,
                        skinned_mesh_inverse_bindposes_assets,
                        model_entity,
                        model_id,
                        &skinned_mesh,
                        dummy_bone_offset,
                        equipment,
                        particle_materials,
                        effect_mesh_materials,
                    ),
                );
            }
        }

        (
            CharacterModel {
                gender: character_info.gender,
                model_parts,
                action_motions: self.load_character_action_motions(
                    asset_server,
                    character_info,
                    equipment,
                ),
            },
            skinned_mesh,
            DummyBoneOffset::new(dummy_bone_offset),
        )
    }

    fn spawn_character_model_part(
        &self,
        character_info: &CharacterInfo,
        model_part: CharacterModelPart,
        commands: &mut Commands,
        asset_server: &AssetServer,
        object_materials: &mut Assets<ObjectMaterial>,
        bindposes: &mut Assets<SkinnedMeshInverseBindposes>,
        model_entity: Entity,
        index: CharacterModelPartIndex,
        skinned_mesh: &SkinnedMesh,
        dummy_bone_offset: usize,
        equipment: &Equipment,
        particle_materials: &mut Assets<ParticleMaterial>,
        effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
    ) -> Vec<Entity> {
        let model_list = self.get_model_list(character_info.gender, model_part);
        let model_id = index.id;
        let refinement = refinement_glow(index, |grade| {
            self.item_database
                .get_item_grade(grade)
                .map(|row| row.glow_colour)
        });

        let default_bone = model_part.default_bone_id(dummy_bone_offset);
        if let Some(item) = accessory_item(model_part, model_id) {
            if let Some(parts) = self.spawn_accessory(
                commands,
                asset_server,
                object_materials,
                bindposes,
                model_entity,
                default_bone.and_then(|bone| skinned_mesh.joints.get(bone).copied()),
                item,
                refinement,
            ) {
                return parts;
            }
        }

        let mut model_parts = spawn_model(
            commands,
            asset_server,
            object_materials,
            model_entity,
            model_list,
            model_id,
            Some(skinned_mesh),
            default_bone,
            dummy_bone_offset,
            matches!(model_part, CharacterModelPart::CharacterFace),
            &self.specular_image,
            refinement,
        );

        if matches!(model_part, CharacterModelPart::Weapon) {
            let weapon_trail_entities = self.spawn_character_weapon_trail(
                commands,
                equipment,
                skinned_mesh.joints[dummy_bone_offset],
                skinned_mesh.joints[dummy_bone_offset + 1],
            );
            model_parts.extend(weapon_trail_entities.into_iter());
        }

        if matches!(model_part, CharacterModelPart::Weapon) {
            if let Some(item) = equipment.get_equipment_item(EquipmentIndex::Weapon) {
                if item.has_socket && item.gem > 300 {
                    if let Some(item_data) =
                        self.item_database.get_weapon_item(item.item.item_number)
                    {
                        if let Some(gem_effect_entity) = self.spawn_character_gem_effect(
                            commands,
                            asset_server,
                            particle_materials,
                            effect_mesh_materials,
                            model_list,
                            &model_parts,
                            model_id,
                            item.gem as usize,
                            item_data.gem_position as usize,
                        ) {
                            model_parts.push(gem_effect_entity);
                        }
                    }
                }
            }
        }

        if matches!(model_part, CharacterModelPart::SubWeapon) {
            if let Some(item) = equipment.get_equipment_item(EquipmentIndex::SubWeapon) {
                if item.has_socket && item.gem > 300 {
                    if let Some(item_data) = self
                        .item_database
                        .get_sub_weapon_item(item.item.item_number)
                    {
                        if let Some(gem_effect_entity) = self.spawn_character_gem_effect(
                            commands,
                            asset_server,
                            particle_materials,
                            effect_mesh_materials,
                            model_list,
                            &model_parts,
                            model_id,
                            item.gem as usize,
                            item_data.gem_position as usize,
                        ) {
                            model_parts.push(gem_effect_entity);
                        }
                    }
                }
            }
        }

        model_parts
    }

    // The jROSE importer encodes a CHR index in the field graphic. The avatar
    // ZSC for these pieces is just a placeholder. The CHR owns the real meshes
    // and its own miniature skeleton, animated independently of the wearer.
    #[allow(clippy::too_many_arguments)]
    fn spawn_accessory(
        &self,
        commands: &mut Commands,
        server: &AssetServer,
        materials: &mut Assets<ObjectMaterial>,
        bindposes: &mut Assets<SkinnedMeshInverseBindposes>,
        avatar_root: Entity,
        attachment: Option<Entity>,
        item: ItemReference,
        refinement: Option<ObjectMaterialGlow>,
    ) -> Option<Vec<Entity>> {
        let attachment = attachment?;
        let graphic = self.item_database.get_base_item(item)?.field_model_index;
        let id = accessory_chr_id(graphic)?;
        let chr = self.npc_chr.npcs.get(&id)?;
        if chr.model_ids.is_empty()
            || !chr
                .model_ids
                .iter()
                .all(|&id| self.model_has_assets(&self.npc_zsc, id as usize))
        {
            return None;
        }
        let path = self
            .npc_chr
            .skeleton_files
            .get(chr.skeleton_index as usize)?;
        let skeleton = self.vfs.read_file::<ZmdFile, _>(path).ok()?;
        if !valid_linked_skeleton(&skeleton) {
            return None;
        }
        // These cosmetic CHR entries have no corresponding NPC database row.
        let motion = |slot| {
            let &(_, file) = chr.motion_ids.iter().find(|&&(key, _)| key == slot)?;
            let path = self.npc_chr.motion_files.get(file as usize)?;
            let path = VfsPathBuf::new(path);
            self.vfs
                .exists(&path)
                .then(|| server.load::<ZmoAsset, _>(path.path()))
        };
        let idle = motion(0)?;
        let motions = [
            idle.clone(),
            motion(1).unwrap_or_else(|| idle.clone()),
            motion(5).unwrap_or_else(|| idle.clone()),
        ];
        let root = commands.spawn(SpatialBundle::default()).id();
        commands.entity(attachment).add_child(root);
        let skin = spawn_skeleton(commands, root, &skeleton, bindposes);
        let mut parts = Vec::new();
        for &model in &chr.model_ids {
            parts.extend(spawn_model(
                commands,
                server,
                materials,
                root,
                &self.npc_zsc,
                model as usize,
                Some(&skin),
                None,
                skeleton.bones.len(),
                false,
                &self.specular_image,
                refinement,
            ));
        }
        for &part in &parts {
            // Wing tips and moving cloth can leave the bind-pose AABB.
            commands.entity(part).insert(NoFrustumCulling);
        }
        commands.entity(root).insert((
            AnimatedAccessory {
                avatar_root,
                motions,
            },
            skin,
            SkeletalAnimation::repeat(idle, None),
        ));
        // Stealth needs the meshes; equipment replacement also removes the
        // rig and its bones after removing the meshes.
        parts.push(root);
        Some(parts)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_character_equipment(
        &self,
        commands: &mut Commands,
        asset_server: &AssetServer,
        object_materials: &mut Assets<ObjectMaterial>,
        bindposes: &mut Assets<SkinnedMeshInverseBindposes>,
        particle_materials: &mut Assets<ParticleMaterial>,
        effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
        model_entity: Entity,
        character_info: &CharacterInfo,
        equipment: &Equipment,
        costume: Option<&Costume>,
        character_model: &mut CharacterModel,
        dummy_bone_offset: &DummyBoneOffset,
        skinned_mesh: &SkinnedMesh,
    ) {
        let equipment = &*self.visual_equipment(character_info.gender, equipment, costume);
        let weapon_model_index = get_model_part_index(
            &self.item_database,
            character_info,
            equipment,
            CharacterModelPart::Weapon,
        )
        .unwrap_or(CharacterModelPartIndex {
            id: 0,
            gem: 0,
            grade: 0,
        });
        if weapon_model_index.id != character_model.model_parts[CharacterModelPart::Weapon].0.id {
            character_model.action_motions =
                self.load_character_action_motions(asset_server, character_info, equipment);
        }

        for model_part in [
            CharacterModelPart::CharacterFace,
            CharacterModelPart::CharacterHair,
            CharacterModelPart::Head,
            CharacterModelPart::FaceItem,
            CharacterModelPart::Body,
            CharacterModelPart::Hands,
            CharacterModelPart::Feet,
            CharacterModelPart::Back,
            CharacterModelPart::Weapon,
            CharacterModelPart::SubWeapon,
        ] {
            let model_id =
                get_model_part_index(&self.item_database, character_info, equipment, model_part)
                    .unwrap_or(CharacterModelPartIndex {
                        id: 0,
                        gem: 0,
                        grade: 0,
                    });

            if model_id != character_model.model_parts[model_part].0 {
                // Despawn previous model
                for &entity in character_model.model_parts[model_part].1.iter() {
                    commands.entity(entity).despawn_recursive();
                }

                // Spawn new model
                if model_id.id != 0
                    || matches!(
                        model_part,
                        CharacterModelPart::CharacterHair | CharacterModelPart::CharacterFace
                    )
                {
                    character_model.model_parts[model_part] = (
                        model_id,
                        self.spawn_character_model_part(
                            character_info,
                            model_part,
                            commands,
                            asset_server,
                            object_materials,
                            bindposes,
                            model_entity,
                            model_id,
                            skinned_mesh,
                            dummy_bone_offset.index,
                            equipment,
                            particle_materials,
                            effect_mesh_materials,
                        ),
                    );
                } else {
                    character_model.model_parts[model_part].0 = model_id;
                    character_model.model_parts[model_part].1.clear();
                }
            }
        }
    }

    fn load_rig_motion(
        &self,
        asset_server: &AssetServer,
        path: &VfsPathBuf,
        skeleton: &ZmdFile,
    ) -> Option<Handle<ZmoAsset>> {
        let zmo = self.vfs.read_file::<ZmoFile, _>(path).ok()?;
        let joint_count = skeleton.bones.len() + skeleton.dummy_bones.len();
        motion_fits_rig(&zmo, joint_count).then(|| asset_server.load(path.path()))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_mount_model(
        &self,
        commands: &mut Commands,
        asset_server: &AssetServer,
        object_materials: &mut Assets<ObjectMaterial>,
        particle_materials: &mut Assets<ParticleMaterial>,
        effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
        inverse_bindposes: &mut Assets<SkinnedMeshInverseBindposes>,
        model_entity: Entity,
        catalog: &MountAppearanceCatalog,
        item_number: usize,
        gender: CharacterGender,
    ) -> anyhow::Result<SpawnedMount> {
        let mount = catalog
            .mounts
            .get(&item_number)
            .context("unknown mount item")?;
        let npc = self
            .npc_chr
            .npcs
            .get(&mount.npc_id.get())
            .context("missing mount CHR entry")?;
        ensure!(
            !npc.model_ids.is_empty()
                && npc
                    .model_ids
                    .iter()
                    .all(|id| self.model_has_assets(&self.npc_zsc, *id as usize)),
            "mount NPC {} has missing models or textures",
            mount.npc_id.get()
        );
        let path = self
            .npc_chr
            .skeleton_files
            .get(npc.skeleton_index as usize)
            .context("missing mount ZMD path")?;
        let file = self.vfs.open_file(path)?;
        let skeleton =
            ZmdFile::read((&file).into(), &()).with_context(|| format!("reading {path}"))?;
        ensure!(valid_linked_skeleton(&skeleton), "invalid mount rig {path}");
        let seat_index = named_bone((&file).into(), &mount.rider.bone)?
            .with_context(|| format!("missing seat bone '{}' in {path}", mount.rider.bone))?;

        let avatar_skeleton = self.get_skeleton(gender);
        let gender_index = usize::from(gender == CharacterGender::Female);
        let rider_motion = mount
            .rider
            .motion
            .and_then(|row| {
                [gender_index, 0].into_iter().find_map(|column| {
                    let path = catalog.motion_paths.get(column)?.get(row)?.as_deref()?;
                    self.load_rig_motion(asset_server, &VfsPathBuf::new(path), avatar_skeleton)
                })
            })
            .context("no compatible rider pose")?;
        let motions = [
            NpcMotionAction::Stop,
            NpcMotionAction::Move,
            NpcMotionAction::Run,
        ]
        .map(|action| {
            self.npc_database
                .get_npc_action_motion(mount.npc_id, action)
                .and_then(|motion| self.load_rig_motion(asset_server, &motion.path, &skeleton))
                .unwrap_or_default()
        });
        let npc_scale = self
            .npc_database
            .get_npc(mount.npc_id)
            .map_or(1.0, |npc| npc.scale);
        let scale = positive_scale(npc_scale) * positive_scale(mount.scale.unwrap_or(1.0));
        let seat_offset = mount.rider.transform();

        let (_, skin, _) = self
            .spawn_npc_model(
                commands,
                asset_server,
                effect_mesh_materials,
                particle_materials,
                object_materials,
                inverse_bindposes,
                model_entity,
                mount.npc_id,
            )
            .context("failed to spawn mount NPC")?;
        let seat_bone = *skin
            .joints
            .get(seat_index)
            .context("mount seat joint was not spawned")?;
        Ok(SpawnedMount {
            skin,
            seat_bone,
            seat_offset,
            scale,
            motions,
            rider_motion,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_vehicle_model(
        &self,
        commands: &mut Commands,
        asset_server: &AssetServer,
        object_materials: &mut Assets<ObjectMaterial>,
        particle_materials: &mut Assets<ParticleMaterial>,
        effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
        skinned_mesh_inverse_bindposes_assets: &mut Assets<SkinnedMeshInverseBindposes>,
        vehicle_model_entity: Entity,
        driver_model_entity: Entity,
        equipment: &Equipment,
        driver_gender: CharacterGender,
    ) -> Option<SpawnedVehicle> {
        let body_item_data = self.item_database.get_vehicle_item(
            equipment.equipped_vehicle[VehiclePartIndex::Body]
                .as_ref()?
                .item
                .item_number,
        )?;
        let is_cart = body_item_data.vehicle_type == VehicleType::Cart;
        let is_ride = body_item_data.vehicle_type == VehicleType::Ride;
        let ride_skeleton;
        let skeleton = match body_item_data.vehicle_type {
            VehicleType::Cart => &self.skeleton_cart,
            VehicleType::CastleGear => &self.skeleton_castle_gear,
            VehicleType::Ride => {
                let path = ride_skeleton_path(body_item_data.ride_type?)?;
                if path == CART_SKELETON_PATH {
                    &self.skeleton_cart
                } else {
                    ride_skeleton = self.vfs.read_file::<ZmdFile, _>(path).ok()?;
                    &ride_skeleton
                }
            }
        };
        if !valid_linked_skeleton(skeleton) {
            return None;
        }
        if body_item_data.vehicle_part != VehiclePartIndex::Body
            || !self.model_has_assets(&self.vehicle, body_item_data.item_data.id.item_number)
        {
            return None;
        }
        let dummy_bone_offset = skeleton.bones.len();
        let skinned_mesh = spawn_skeleton(
            commands,
            vehicle_model_entity,
            skeleton,
            skinned_mesh_inverse_bindposes_assets,
        );
        let mut model_parts = EnumMap::default();

        for vehicle_part_index in PAT_PARTS {
            if let Some(model_id) = equipment.equipped_vehicle[vehicle_part_index]
                .as_ref()
                .map(|equipment_item| equipment_item.item.item_number)
            {
                let item_data = self.item_database.get_vehicle_item(model_id);
                if !item_data.is_some_and(|part| {
                    part.vehicle_type == body_item_data.vehicle_type
                        && part.ride_type == body_item_data.ride_type
                        && part.vehicle_part == vehicle_part_index
                }) || !self.model_has_assets(&self.vehicle, model_id)
                {
                    continue;
                }
                model_parts[vehicle_part_index] = (
                    model_id,
                    spawn_model(
                        commands,
                        asset_server,
                        object_materials,
                        vehicle_model_entity,
                        &self.vehicle,
                        model_id,
                        Some(&skinned_mesh),
                        None,
                        dummy_bone_offset,
                        false,
                        &self.specular_image,
                        None,
                    ),
                );

                if is_ride {
                    // Like VehiclePawn, apply the ZSC offset only to rigid pieces.
                    for (&entity, part) in model_parts[vehicle_part_index]
                        .1
                        .iter()
                        .zip(&self.vehicle.objects[model_id].parts)
                    {
                        if !self.vehicle.materials[part.material_id as usize].is_skin {
                            let rotation = Quat::from_xyzw(
                                part.rotation.x,
                                part.rotation.z,
                                -part.rotation.y,
                                part.rotation.w,
                            );
                            commands.entity(entity).insert(Transform {
                                translation: rose_position([
                                    part.position.x,
                                    part.position.y,
                                    part.position.z,
                                ]),
                                rotation: if rotation.length_squared() > 0.0 {
                                    rotation.normalize()
                                } else {
                                    Quat::IDENTITY
                                },
                                scale: Vec3::new(part.scale.x, part.scale.z, part.scale.y),
                            });
                        }
                    }
                }

                if let Some(item_data) = item_data {
                    for (dummy_index, effect_file_id) in
                        item_data.dummy_effect_file_ids.iter().enumerate()
                    {
                        if let Some(effect_path) =
                            effect_file_id.and_then(|id| self.effect_database.get_effect_file(id))
                        {
                            if let Some(dummy_bone_entity) =
                                skinned_mesh.joints.get(dummy_bone_offset + dummy_index)
                            {
                                if let Some(effect_entity) = spawn_effect(
                                    &self.vfs,
                                    commands,
                                    asset_server,
                                    particle_materials,
                                    effect_mesh_materials,
                                    effect_path.into(),
                                    false,
                                    None,
                                ) {
                                    commands.entity(*dummy_bone_entity).add_child(effect_entity);
                                    model_parts[vehicle_part_index].1.push(effect_entity);
                                }
                            }
                        }
                    }
                }
            }
        }

        let weapon_motion_type = if is_ride {
            // A ride's Arms row contains a motion row, not a variant column.
            0
        } else {
            self.item_database
                .get_vehicle_item(model_parts[VehiclePartIndex::Arms].0)
                .map_or(0, |arms| arms.base_motion_index as usize)
        };
        let load_motions = |base: u32, column, skeleton: &ZmdFile| {
            let load_action = |action| {
                let motion = self.character_motion_database.get_vehicle_action_motion(
                    action,
                    base as usize,
                    column,
                )?;
                if is_ride {
                    // Never substitute a different vehicle's rows for this rig.
                    self.load_rig_motion(asset_server, &motion.path, skeleton)
                } else {
                    Some(asset_server.load(motion.path.path()))
                }
            };
            if is_ride {
                let mut motions: EnumMap<VehicleMotionAction, Handle<ZmoAsset>> =
                    EnumMap::default();
                if base != 0 {
                    motions[VehicleMotionAction::Stop] =
                        load_action(VehicleMotionAction::Stop).unwrap_or_default();
                    motions[VehicleMotionAction::Move] = load_action(VehicleMotionAction::Move)
                        .unwrap_or_else(|| motions[VehicleMotionAction::Stop].clone());
                }
                motions
            } else {
                enum_map! { action => load_action(
                    if is_cart && matches!(action, VehicleMotionAction::Attack2 | VehicleMotionAction::Attack3) {
                        VehicleMotionAction::Attack1
                    } else {
                        action
                    }
                ).unwrap_or_default() }
            }
        };

        Some(SpawnedVehicle {
            model: VehicleModel {
                driver_model_entity,
                // The carpet has no dummy: the rider stays at the vehicle origin.
                driver_dummy_entity: skinned_mesh
                    .joints
                    .get(dummy_bone_offset)
                    .copied()
                    .unwrap_or(vehicle_model_entity),
                model_parts,
                vehicle_action_motions: load_motions(
                    body_item_data.base_motion_index,
                    weapon_motion_type,
                    skeleton,
                ),
                character_action_motions: load_motions(
                    body_item_data.base_avatar_motion_index,
                    0,
                    self.get_skeleton(driver_gender),
                ),
            },
            skin: skinned_mesh,
            dummy_bone_offset: DummyBoneOffset::new(dummy_bone_offset),
            is_ride,
        })
    }
}

fn overlay_costume<'a>(
    equipment: &'a Equipment,
    costume: Option<&Costume>,
    mut model_available: impl FnMut(EquipmentIndex, &EquipmentItem) -> bool,
) -> Cow<'a, Equipment> {
    let mut visual = Cow::Borrowed(equipment);
    if let Some(costume) = costume {
        for (slot, item) in costume.iter_costume_items() {
            if Costume::is_valid_costume_slot(slot)
                && item.item.item_number != 0
                && item.item.item_type == ItemType::from(slot)
                && model_available(slot, item)
            {
                visual.to_mut().equipped_items[slot] = Some(item.clone());
            }
        }
    }
    visual
}

fn accessory_item(part: CharacterModelPart, id: usize) -> Option<ItemReference> {
    let kind = match part {
        CharacterModelPart::Back => ItemType::Back,
        CharacterModelPart::Head => ItemType::Head,
        _ => return None,
    };
    Some(ItemReference::new(kind, id))
}

fn accessory_chr_id(graphic: u32) -> Option<u16> {
    u16::try_from(graphic / 10_000).ok().filter(|&id| id != 0)
}

fn ride_skeleton_path(part_type: u32) -> Option<&'static str> {
    match part_type {
        53 => Some("3DDATA/PAT/BIKE/BIKE.ZMD"),
        71 => Some("3DDATA/PAT/SKYPAT/MAGIC_CARPET.ZMD"),
        88 => Some("3DDATA/PAT/CART/AVA_CART.ZMD"),
        part_type if is_ride_part_type(part_type) => Some(CART_SKELETON_PATH),
        _ => None,
    }
}

fn valid_linked_skeleton(skeleton: &ZmdFile) -> bool {
    !skeleton.bones.is_empty()
        && skeleton.bones.iter().enumerate().all(|(i, bone)| {
            if i == 0 {
                bone.parent == 0
            } else {
                (bone.parent as usize) < i
            }
        })
        && skeleton
            .dummy_bones
            .iter()
            .all(|bone| (bone.parent as usize) < skeleton.bones.len())
}

fn motion_fits_rig(zmo: &ZmoFile, joint_count: usize) -> bool {
    zmo.fps != 0 && zmo.num_frames != 0
        // The native loader treats multiple channels for joint 0 alone as morph data.
        && (zmo.channels.len() <= 2 || zmo.channels.iter().any(|(joint, _)| *joint != 0))
        && zmo.channels.iter().any(|(_, channel)| matches!(channel, ZmoChannel::Position(_) | ZmoChannel::Rotation(_)))
        && zmo.channels.iter().all(|(joint, _)| (*joint as usize) < joint_count)
}

// ZmdFile discards the names. Read just the bone headers from the same ZMD
// so mounts can refer to named bones like MountPawn, not fixed joint numbers.
fn named_bone(mut reader: RoseFileReader<'_>, target: &str) -> anyhow::Result<Option<usize>> {
    reader.skip(7);
    for i in 0..reader.read_u32()? as usize {
        reader.skip(4);
        if reader.read_null_terminated_string()? == target {
            return Ok(Some(i));
        }
        reader.skip(7 * 4);
    }
    Ok(None)
}

fn rose_position([x, y, z]: [f32; 3]) -> Vec3 {
    Vec3::new(x, z, -y) / 100.0
}

fn positive_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

impl MountRider {
    fn transform(&self) -> Transform {
        let [x, y, z] = self.rotation.map(f32::to_radians);
        let rose_rotation = Quat::from_euler(bevy::math::EulerRot::XYZ, x, y, z);
        Transform::from_translation(rose_position(self.position)).with_rotation(Quat::from_xyzw(
            rose_rotation.x,
            rose_rotation.z,
            -rose_rotation.y,
            rose_rotation.w,
        ))
    }
}

trait DefaultBoneId {
    fn default_bone_id(&self, dummy_bone_offset: usize) -> Option<usize>;
}

impl DefaultBoneId for CharacterModelPart {
    fn default_bone_id(&self, dummy_bone_offset: usize) -> Option<usize> {
        match *self {
            CharacterModelPart::CharacterFace => Some(4),
            CharacterModelPart::CharacterHair => Some(4),
            CharacterModelPart::Head => Some(dummy_bone_offset + 6),
            CharacterModelPart::FaceItem => Some(dummy_bone_offset + 4),
            CharacterModelPart::Back => Some(dummy_bone_offset + 3),
            _ => None,
        }
    }
}

impl From<ItemType> for CharacterModelPart {
    fn from(item_type: ItemType) -> Self {
        match item_type {
            ItemType::Face => CharacterModelPart::FaceItem,
            ItemType::Head => CharacterModelPart::Head,
            ItemType::Body => CharacterModelPart::Body,
            ItemType::Hands => CharacterModelPart::Hands,
            ItemType::Feet => CharacterModelPart::Feet,
            ItemType::Back => CharacterModelPart::Back,
            ItemType::Weapon => CharacterModelPart::Weapon,
            ItemType::SubWeapon => CharacterModelPart::SubWeapon,
            _ => panic!("Invalid ItemType for CharacterModelPart"),
        }
    }
}

fn transform_children(skeleton: &ZmdFile, bone_transforms: &mut Vec<Transform>, bone_index: usize) {
    for (child_id, child_bone) in skeleton.bones.iter().enumerate() {
        if child_id == bone_index || child_bone.parent as usize != bone_index {
            continue;
        }

        bone_transforms[child_id] = bone_transforms[bone_index] * bone_transforms[child_id];
        transform_children(skeleton, bone_transforms, child_id);
    }
}

fn spawn_skeleton(
    commands: &mut Commands,
    model_entity: Entity,
    skeleton: &ZmdFile,
    skinned_mesh_inverse_bindposes_assets: &mut Assets<SkinnedMeshInverseBindposes>,
) -> SkinnedMesh {
    let mut bind_pose = Vec::with_capacity(skeleton.bones.len());
    let mut bone_entities = Vec::with_capacity(skeleton.bones.len());
    let dummy_bone_offset = skeleton.bones.len();

    for bone in skeleton.bones.iter().chain(skeleton.dummy_bones.iter()) {
        let position = Vec3::new(bone.position.x, bone.position.z, -bone.position.y) / 100.0;

        let rotation = Quat::from_xyzw(
            bone.rotation.x,
            bone.rotation.z,
            -bone.rotation.y,
            bone.rotation.w,
        );

        let transform = Transform::default()
            .with_translation(position)
            .with_rotation(rotation);

        bind_pose.push(transform);

        bone_entities.push(
            commands
                .spawn((
                    Visibility::default(),
                    ComputedVisibility::default(),
                    transform,
                    GlobalTransform::default(),
                ))
                .id(),
        );
    }

    // Apply parent-child transform hierarchy to calculate bind pose for each bone
    transform_children(skeleton, &mut bind_pose, 0);
    for (dummy_id, dummy_bone) in skeleton.dummy_bones.iter().enumerate() {
        bind_pose[dummy_id + dummy_bone_offset] =
            bind_pose[dummy_id + dummy_bone_offset] * bind_pose[dummy_bone.parent as usize];
    }

    let inverse_bind_pose: Vec<Mat4> = bind_pose
        .iter()
        .map(|x| x.compute_matrix().inverse())
        .collect();

    for (i, bone) in skeleton
        .bones
        .iter()
        .chain(skeleton.dummy_bones.iter())
        .enumerate()
    {
        if let Some(&bone_entity) = bone_entities.get(i) {
            if bone.parent as usize == i {
                commands.entity(model_entity).add_child(bone_entity);
            } else if let Some(&parent_entity) = bone_entities.get(bone.parent as usize) {
                commands.entity(parent_entity).add_child(bone_entity);
            }
        }
    }

    SkinnedMesh {
        inverse_bindposes: skinned_mesh_inverse_bindposes_assets
            .add(SkinnedMeshInverseBindposes::from(inverse_bind_pose)),
        joints: bone_entities,
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_model(
    commands: &mut Commands,
    asset_server: &AssetServer,
    object_materials: &mut Assets<ObjectMaterial>,
    model_entity: Entity,
    model_list: &ZscFile,
    model_id: usize,
    skinned_mesh: Option<&SkinnedMesh>,
    default_bone_index: Option<usize>,
    dummy_bone_offset: usize,
    load_clip_faces: bool,
    specular_image: &Handle<Image>,
    refinement: Option<ObjectMaterialGlow>,
) -> Vec<Entity> {
    let mut parts = Vec::new();
    let object = if let Some(object) = model_list.objects.get(model_id) {
        object
    } else {
        return parts;
    };

    for object_part in object.parts.iter() {
        let (Some(mesh_path), Some(zsc_material)) = (
            model_list.meshes.get(object_part.mesh_id as usize),
            model_list.materials.get(object_part.material_id as usize),
        ) else {
            continue;
        };
        let mesh = asset_server.load::<Mesh, _>(mesh_path.path());
        let material = object_materials.add(ObjectMaterial {
            base_texture: Some(asset_server.load(zsc_material.path.path())),
            lightmap_texture: None,
            alpha_value: if zsc_material.alpha != 1.0 {
                Some(zsc_material.alpha)
            } else {
                None
            },
            alpha_enabled: zsc_material.alpha_enabled,
            alpha_test: zsc_material.alpha_test,
            two_sided: zsc_material.two_sided,
            z_write_enabled: zsc_material.z_write_enabled,
            z_test_enabled: zsc_material.z_test_enabled,
            specular_texture: if zsc_material.specular_enabled {
                Some(specular_image.clone())
            } else {
                None
            },
            skinned: zsc_material.is_skin,
            glow: refinement,
            ..Default::default()
        });

        let mut entity_commands = commands.spawn((
            mesh,
            material,
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
            ComputedVisibility::default(),
        ));

        if refinement.is_some() {
            entity_commands.insert(RefinedPart);
        }

        if load_clip_faces {
            let zms_material_num_faces = asset_server.load::<ZmsMaterialNumFaces, _>(format!(
                "{}#material_num_faces",
                mesh_path.path().to_string_lossy()
            ));
            entity_commands.insert(zms_material_num_faces);
        }

        if zsc_material.is_skin {
            if let Some(skinned_mesh) = skinned_mesh {
                entity_commands.insert(skinned_mesh.clone());
            }
        }

        let entity = entity_commands.id();

        let link_bone_entity = if let Some(skinned_mesh) = skinned_mesh {
            if let Some(bone_index) = object_part.bone_index {
                skinned_mesh.joints.get(bone_index as usize).cloned()
            } else if let Some(dummy_index) = object_part.dummy_index {
                skinned_mesh
                    .joints
                    .get(dummy_index as usize + dummy_bone_offset)
                    .cloned()
            } else if let Some(default_bone_index) = default_bone_index {
                skinned_mesh.joints.get(default_bone_index).cloned()
            } else {
                None
            }
        } else {
            None
        };

        commands
            .entity(link_bone_entity.unwrap_or(model_entity))
            .add_child(entity);

        parts.push(entity);
    }

    parts
}

// Increase glow by 10% every three grades. Normalize the 8-bit mask
// to the +9 peak, then restore the common gain in graphics_bloom.wgsl.
fn refinement_mask_weight(grade: u8) -> f32 {
    (30 + grade.min(9)) as f32 / 39.0
}

// CObjAVT::CreateGradeEffect uses LIST_GRADE column 5 for every visible
// submesh. An empty equipment slot or zero colour has no refinement pass.
pub(crate) fn refinement_glow(
    index: CharacterModelPartIndex,
    lookup: impl FnOnce(u8) -> Option<(f32, f32, f32)>,
) -> Option<ObjectMaterialGlow> {
    if index.id == 0 || !(1..=9).contains(&index.grade) {
        return None;
    }
    let grade = index.grade as u8;
    let colour = Vec3::from(lookup(grade)?);
    if !colour.is_finite() || colour.max_element() <= 0.0 {
        return None;
    }
    Some(ObjectMaterialGlow::Refinement(
        colour.clamp(Vec3::ZERO, Vec3::ONE) * refinement_mask_weight(grade),
        grade,
    ))
}

fn get_model_part_index(
    item_database: &ItemDatabase,
    character_info: &CharacterInfo,
    equipment: &Equipment,
    model_part: CharacterModelPart,
) -> Option<CharacterModelPartIndex> {
    let equipped = |slot| {
        equipment
            .get_equipment_item(slot)
            .map(|item| CharacterModelPartIndex {
                id: item.item.item_number,
                // Additional options aren't a socketed gem. Track the visual gem so
                // removing a costume with an otherwise identical item updates the effect.
                gem: if item.has_socket && item.gem > 300 {
                    item.gem as usize
                } else {
                    0
                },
                grade: item.grade as usize,
            })
    };
    let default_clothing = |slot| {
        Some(equipped(slot).unwrap_or(CharacterModelPartIndex {
            id: 1,
            ..Default::default()
        }))
    };

    match model_part {
        CharacterModelPart::CharacterFace => Some(CharacterModelPartIndex {
            id: character_info.face as usize,
            gem: 0,
            grade: 0,
        }),
        CharacterModelPart::CharacterHair => {
            let head_hair_type = equipment.equipped_items[EquipmentIndex::Head]
                .as_ref()
                .map(|equipment_item| equipment_item.item.item_number)
                .and_then(|item_number| item_database.get_head_item(item_number))
                .map_or(0, |head_item_data| head_item_data.hair_type as usize);

            Some(CharacterModelPartIndex {
                id: character_info.hair as usize + head_hair_type,
                gem: 0,
                grade: 0,
            })
        }
        CharacterModelPart::Head => equipped(EquipmentIndex::Head),
        CharacterModelPart::FaceItem => equipped(EquipmentIndex::Face),
        CharacterModelPart::Body => default_clothing(EquipmentIndex::Body),
        CharacterModelPart::Hands => default_clothing(EquipmentIndex::Hands),
        CharacterModelPart::Feet => default_clothing(EquipmentIndex::Feet),
        CharacterModelPart::Back => equipped(EquipmentIndex::Back),
        CharacterModelPart::Weapon => equipped(EquipmentIndex::Weapon),
        CharacterModelPart::SubWeapon => equipped(EquipmentIndex::SubWeapon),
    }
}

#[cfg(test)]
mod mobility_assets_tests {
    use super::*;
    use rose_data::ItemReference;

    #[test]
    fn animated_accessories_use_the_packed_chr_record_only_on_head_and_back() {
        assert_eq!(accessory_chr_id(30_200_248), Some(3020));
        assert_eq!(accessory_chr_id(30_290_248), Some(3029));
        assert_eq!(accessory_chr_id(30_300_248), Some(3030));
        assert_eq!(accessory_chr_id(248), None);
        assert_eq!(accessory_chr_id(u32::MAX), None);
        for (part, kind, dummy) in [
            (CharacterModelPart::Back, ItemType::Back, 3),
            (CharacterModelPart::Head, ItemType::Head, 6),
        ] {
            assert_eq!(
                accessory_item(part, 981),
                Some(ItemReference::new(kind, 981))
            );
            assert_eq!(part.default_bone_id(20), Some(20 + dummy));
        }
        assert!(accessory_item(CharacterModelPart::Weapon, 981).is_none());
    }

    #[test]
    fn refinement_intensity_scales_per_item_without_clipping_the_mask() {
        for (grade, expected) in [(1, 1.0333333), (3, 1.1), (6, 1.2), (9, 1.3), (10, 1.3)] {
            let weight = refinement_mask_weight(grade);
            assert!(weight <= 1.0);
            assert!((weight * 1.30 - expected).abs() < 0.00001);
        }
    }

    #[test]
    fn refinement_uses_the_visible_grade_without_an_invented_fallback() {
        let part = |id, grade| CharacterModelPartIndex {
            id,
            grade,
            gem: 310,
        };
        let lookup = |grade| match grade {
            1 => Some((30.0 / 255.0, 50.0 / 255.0, 30.0 / 255.0)),
            2 => Some((0.0, 0.0, 0.0)),
            9 => Some((1.0, 1.0, 140.0 / 255.0)),
            _ => None,
        };
        for grade in [1, 9] {
            let Some(ObjectMaterialGlow::Refinement(colour, level)) =
                refinement_glow(part(17, grade), lookup)
            else {
                panic!("expected a refinement mask for grade {grade}");
            };
            assert_eq!(usize::from(level), grade);
            assert_eq!(
                colour,
                Vec3::from(lookup(level).unwrap()) * refinement_mask_weight(level)
            );
        }
        for index in [
            part(17, 0),
            part(0, 9),
            part(17, 2),
            part(17, 3),
            part(17, 10),
            part(17, 257),
        ] {
            assert!(refinement_glow(index, lookup).is_none());
        }
    }

    #[test]
    fn costume_falls_back_to_latest_equipment_when_cleared_or_unavailable() {
        let head = |id| EquipmentItem::new(ItemReference::head(id), 20);
        let mut actual = Equipment::default();
        actual.equipped_items[EquipmentIndex::Head] = head(2);
        let mut costume = Costume::default();
        costume.costume_items[EquipmentIndex::Head] = head(12);
        let rendered_head = |equipment: &Equipment, costume, available| {
            overlay_costume(equipment, costume, |_, _| available)
                .get_equipment_item(EquipmentIndex::Head)
                .unwrap()
                .item
                .item_number
        };
        assert_eq!(rendered_head(&actual, Some(&costume), true), 12);
        assert_eq!(actual.equipped_items[EquipmentIndex::Head], head(2));
        actual.equipped_items[EquipmentIndex::Head] = head(3);
        assert_eq!(rendered_head(&actual, Some(&costume), true), 12);
        assert_eq!(rendered_head(&actual, Some(&costume), false), 3);
        assert_eq!(rendered_head(&actual, None, true), 3);
    }

    #[test]
    fn mount_catalog_preserves_named_seat_and_direct_file_row() -> anyhow::Result<()> {
        use crate::rosebrowser_features::test_pack;
        use std::path::Path;

        let shared =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../rose-offline/rose-data-json/content");
        let vfs = test_pack::vfs(&[
            (
                "ROSEPORTAL/CATALOGS/SHARED/mounts.json",
                include_bytes!("../../rose-offline/rose-data-json/content/mounts.json"),
            ),
            (
                "ROSEPORTAL/CATALOGS/SHARED/character_motions.json",
                include_bytes!("../../rose-offline/rose-data-json/content/character_motions.json"),
            ),
        ]);
        for assets in [
            AssetDirectory::Loose(&shared),
            AssetDirectory::Packed(&vfs, crate::asset_source::SHARED_CATALOGS_PREFIX),
        ] {
            let catalog = MountAppearanceCatalog::load(assets)?;
            let krawfy = &catalog.mounts[&6501];
            assert_eq!(krawfy.npc_id.get(), 121);
            assert!(!krawfy.rider.bone.is_empty());
            assert!(catalog.motion_paths[0][krawfy.rider.motion.unwrap()]
                .as_ref()
                .is_some_and(|path| path.to_uppercase().ends_with(".ZMO")));
        }
        assert_eq!(
            rose_position([0.0, 12.0, -30.0]),
            Vec3::new(0.0, -0.3, -0.12)
        );
        Ok(())
    }

    #[test]
    fn ride_rigs_are_selected_by_part_type_and_clip_channels_must_fit() {
        assert_eq!(ride_skeleton_path(42), Some(CART_SKELETON_PATH));
        assert_eq!(ride_skeleton_path(53), Some("3DDATA/PAT/BIKE/BIKE.ZMD"));
        assert_eq!(
            ride_skeleton_path(71),
            Some("3DDATA/PAT/SKYPAT/MAGIC_CARPET.ZMD")
        );
        assert_eq!(ride_skeleton_path(88), Some("3DDATA/PAT/CART/AVA_CART.ZMD"));
        assert_eq!(ride_skeleton_path(63), None);
        let zmo = ZmoFile {
            fps: 30,
            num_frames: 1,
            channels: vec![(34, ZmoChannel::Rotation(Vec::new()))],
            frame_events: Vec::new(),
            total_attack_frames: 0,
            interpolation_interval_ms: None,
        };
        assert!(motion_fits_rig(&zmo, 43));
        assert!(!motion_fits_rig(&zmo, 17));
    }
}
