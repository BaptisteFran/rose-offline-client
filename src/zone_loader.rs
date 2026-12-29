use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{ensure, Context, Result};
use arrayvec::ArrayVec;
use bevy::{
    asset::{AssetLoader, BoxedFuture, LoadContext, LoadState, LoadedAsset},
    ecs::system::SystemParam,
    hierarchy::{BuildChildren, DespawnRecursiveExt},
    math::{Quat, Vec2, Vec3},
    pbr::{NotShadowCaster, NotShadowReceiver, StandardMaterial},
    prelude::{
        AssetServer, Assets, Commands, ComputedVisibility, Entity, EventReader, EventWriter,
        GlobalTransform, Handle, HandleUntyped, Image, Local, Mesh, Name, Res, ResMut, Transform,
        Visibility,
    },
    reflect::{TypePath, TypeUuid},
    render::{
        mesh::{Indices, PrimitiveTopology},
        view::NoFrustumCulling,
    },
    tasks::IoTaskPool,
};
use bevy_rapier3d::prelude::{
    AsyncCollider, Collider, CollisionGroups, ComputedColliderShape, RigidBody,
};
use log::{error, warn};

use rose_data::{DungeonLayout, NpcId, SkyboxData, WarpGateId, ZoneId, ZoneList, ZoneListEntry};
use rose_file_readers::{
    HimFile, IfoEffectObject, IfoFile, IfoObject, IfoSoundObject, LitFile, LitObject, RoseFile,
    RoseFileReader, StbFile, TilFile, ZonFile, ZonTileRotation, ZscCollisionFlags, ZscEffectType,
    ZscFile,
};
use rose_game_common::messages::{dungeon::DungeonServerMessage, server::ServerMessage};

use crate::{
    animation::{MeshAnimation, TransformAnimation, ZmoTextureAssetLoader},
    audio::{SoundRadius, SpatialSound},
    client_catalogs::packaged_dungeon_maps,
    components::{
        ColliderParent, EventObject, NightTimeEffect, WarpObject, Zone, ZoneObject,
        ZoneObjectAnimatedObject, ZoneObjectId, ZoneObjectPart, ZoneObjectTerrain,
        COLLISION_FILTER_CLICKABLE, COLLISION_FILTER_COLLIDABLE, COLLISION_FILTER_INSPECTABLE,
        COLLISION_FILTER_MOVEABLE, COLLISION_GROUP_PHYSICS_TOY, COLLISION_GROUP_ZONE_EVENT_OBJECT,
        COLLISION_GROUP_ZONE_OBJECT, COLLISION_GROUP_ZONE_TERRAIN,
        COLLISION_GROUP_ZONE_WARP_OBJECT, COLLISION_GROUP_ZONE_WATER,
    },
    effect_loader::{decode_blend_factor, decode_blend_op, spawn_effect},
    events::{LoadZoneEvent, MessageBoxEvent, ZoneEvent},
    render::{
        EffectMeshAnimationRenderState, EffectMeshMaterial, ObjectMaterial, ParticleMaterial,
        SkyMaterial, TerrainMaterial, WaterMaterial, MESH_ATTRIBUTE_UV_1,
        TERRAIN_MATERIAL_MAX_TEXTURES, TERRAIN_MESH_ATTRIBUTE_TILE_INFO,
    },
    resources::{CurrentZone, DebugInspector, GameData, SpecularTexture},
    rosebrowser_features::RoseBrowserEvent,
    VfsResource,
};

#[path = "rosebrowser_features/dungeon_maps.rs"]
pub(crate) mod dungeon_maps;

pub use dungeon_maps::ActiveDungeonLayout;
use dungeon_maps::{
    read_surface_texture, same_layout, DungeonGeometry, PackagedDungeonMap, MAP_TRANSLATION,
};

pub struct ZoneLoaderBlock {
    pub block_x: usize,
    pub block_y: usize,
    pub him: HimFile,
    pub til: Option<TilFile>,
    pub ifo: Option<IfoFile>,
    pub lit_cnst: Option<LitFile>,
    pub lit_deco: Option<LitFile>,
}

pub struct ZoneNpc {
    pub position: Vec3,
    pub npc_id: NpcId,
}

#[derive(TypeUuid, TypePath)]
#[uuid = "596e2c17-f2dd-4276-8df4-1e94dc0d056b"]
pub struct ZoneLoaderAsset {
    pub zone_id: ZoneId,
    pub zone_path: PathBuf,
    pub zon: ZonFile,
    pub zsc_cnst: ZscFile,
    pub zsc_deco: ZscFile,
    pub blocks: Vec<Option<Box<ZoneLoaderBlock>>>,
    pub npcs: Vec<ZoneNpc>,
}

impl ZoneLoaderAsset {
    pub fn get_terrain_height(&self, x: f32, y: f32) -> f32 {
        let block_x = x / (16.0 * self.zon.grid_per_patch * self.zon.grid_size);
        let block_y = 65.0 - (y / (16.0 * self.zon.grid_per_patch * self.zon.grid_size));

        if let Some(heightmap) = self
            .blocks
            .get(block_x.clamp(0.0, 64.0) as usize + block_y.clamp(0.0, 64.0) as usize * 64)
            .and_then(|block| block.as_ref())
            .map(|block| &block.him)
        {
            let tile_x = (heightmap.width - 1) as f32 * block_x.fract();
            let tile_y = (heightmap.height - 1) as f32 * block_y.fract();

            let tile_index_x = tile_x as i32;
            let tile_index_y = tile_y as i32;

            let height_00 = heightmap.get_clamped(tile_index_x, tile_index_y);
            let height_01 = heightmap.get_clamped(tile_index_x, tile_index_y + 1);
            let height_10 = heightmap.get_clamped(tile_index_x + 1, tile_index_y);
            let height_11 = heightmap.get_clamped(tile_index_x + 1, tile_index_y + 1);

            let weight_x = tile_x.fract();
            let weight_y = tile_y.fract();

            let height_y0 = height_00 * (1.0 - weight_x) + height_10 * weight_x;
            let height_y1 = height_01 * (1.0 - weight_x) + height_11 * weight_x;

            height_y0 * (1.0 - weight_y) + height_y1 * weight_y
        } else {
            0.0
        }
    }

    pub fn get_tile_index(&self, x: f32, y: f32) -> usize {
        let block_x = x / (16.0 * self.zon.grid_per_patch * self.zon.grid_size);
        let block_y = 65.0 - (y / (16.0 * self.zon.grid_per_patch * self.zon.grid_size));

        if let Some(tilemap) = self
            .blocks
            .get(block_x.clamp(0.0, 64.0) as usize + block_y.clamp(0.0, 64.0) as usize * 64)
            .and_then(|block| block.as_ref())
            .and_then(|block| block.til.as_ref())
        {
            let tile_x = tilemap.width as f32 * block_x.fract();
            let tile_y = tilemap.height as f32 * block_y.fract();

            let tile_index_x = tile_x as usize;
            let tile_index_y = tile_y as usize;

            let tile_index = tilemap.get_clamped(tile_index_x, tile_index_y) as usize;

            if let Some(tile_info) = self.zon.tiles.get(tile_index) {
                (tile_info.layer2 + tile_info.offset2) as usize
            } else {
                0
            }
        } else {
            0
        }
    }
}

pub struct ZoneLoader {
    pub zone_list: Arc<ZoneList>,
}

impl AssetLoader for ZoneLoader {
    fn load<'a>(
        &'a self,
        bytes: &'a [u8],
        load_context: &'a mut LoadContext,
    ) -> BoxedFuture<'a, Result<()>> {
        Box::pin(async move {
            let path = load_context.path();
            let (entry, zon) = if path.extension().is_some_and(|ext| ext == "zone_loader") {
                let [id] = *bytes else {
                    anyhow::bail!("invalid synthetic zone asset {}", path.display());
                };
                let entry = ZoneId::new(u16::from(id))
                    .and_then(|id| self.zone_list.get_zone(id))
                    .filter(|entry| is_static_zone(entry))
                    .with_context(|| format!("no static export for zone {id}"))?;
                let bytes = load_context
                    .read_asset_bytes(entry.zon_file_path.path())
                    .await?;
                let zon = RoseFile::read(RoseFileReader::from(&bytes), &Default::default())?;
                (entry, zon)
            } else {
                let entry = unique_zon_entry(&self.zone_list, path)?;
                let zon = RoseFile::read(RoseFileReader::from(bytes), &Default::default())?;
                (entry, zon)
            };
            load_zone(entry, zon, load_context)
                .await
                .with_context(|| format!("loading static zone {}", entry.id.get()))
        })
    }

    fn extensions(&self) -> &[&str] {
        &["zone_loader", "zon"]
    }
}

fn is_static_zone(entry: &ZoneListEntry) -> bool {
    entry
        .zon_file_path
        .path()
        .extension()
        .is_some_and(|ext| ext == "ZON")
}

fn unique_zon_entry<'a>(zones: &'a ZoneList, path: &Path) -> Result<&'a ZoneListEntry> {
    let mut entries = zones
        .iter()
        .filter(|entry| entry.zon_file_path.path() == path);
    let entry = entries
        .next()
        .with_context(|| format!("no zone lists {}", path.display()))?;
    ensure!(
        entries.next().is_none(),
        "ambiguous static map {}: multiple zone IDs",
        path.display()
    );
    Ok(entry)
}

async fn load_zone<'a, 'b>(
    zone_list_entry: &'a ZoneListEntry,
    zon: ZonFile,
    load_context: &'a mut LoadContext<'b>,
) -> Result<()> {
    let zone_id = zone_list_entry.id;
    let zsc_cnst: ZscFile = RoseFile::read(
        RoseFileReader::from(
            &load_context
                .read_asset_bytes(zone_list_entry.zsc_cnst_path.path())
                .await?,
        ),
        &Default::default(),
    )?;
    let zsc_deco: ZscFile = RoseFile::read(
        RoseFileReader::from(
            &load_context
                .read_asset_bytes(zone_list_entry.zsc_deco_path.path())
                .await?,
        ),
        &Default::default(),
    )?;
    let zone_path = zone_list_entry
        .zon_file_path
        .path()
        .parent()
        .unwrap_or_else(|| Path::new(""));

    let zone_blocks_iterator = IoTaskPool::get()
        .scope(|scope| {
            for block_y in 0..64 {
                for block_x in 0..64 {
                    let load_context: &LoadContext = load_context;

                    scope.spawn(async move {
                        load_block_files(load_context, zone_path, block_x, block_y).await
                    });
                }
            }
        })
        .into_iter()
        .filter_map(|result| result.ok());

    let mut npcs = Vec::new();
    let mut blocks = Vec::new();
    blocks.resize_with(64 * 64, || None);
    for block in zone_blocks_iterator {
        let index = block.block_x + block.block_y * 64;

        if let Some(ifo) = &block.ifo {
            let objects_offset = Vec3::new(
                (64.0 / 2.0) * (zon.grid_size * zon.grid_per_patch * 16.0)
                    + (zon.grid_size * zon.grid_per_patch * 16.0) / 2.0,
                (64.0 / 2.0) * (zon.grid_size * zon.grid_per_patch * 16.0)
                    + (zon.grid_size * zon.grid_per_patch * 16.0) / 2.0,
                0.0,
            );

            for npc in ifo.npcs.iter() {
                let Some(npc_id) = NpcId::new(npc.object.object_id as u16) else {
                    continue;
                };

                npcs.push(ZoneNpc {
                    npc_id,
                    position: Vec3::new(
                        npc.object.position.x,
                        npc.object.position.y,
                        npc.object.position.z,
                    ) + objects_offset,
                });
            }
        }

        blocks[index] = Some(block);
    }

    ensure!(
        !zon.tiles.is_empty() && zon.grid_per_patch > 0.0 && zon.grid_size > 0.0,
        "invalid ZON terrain metadata in {}",
        zone_list_entry.zon_file_path.path().display()
    );
    ensure!(
        blocks.iter().any(Option::is_some),
        "no HIM terrain blocks in {}",
        zone_path.display()
    );
    load_context.set_default_asset(LoadedAsset::new(ZoneLoaderAsset {
        zone_path: zone_path.into(),
        zone_id,
        zon,
        zsc_cnst,
        zsc_deco,
        blocks,
        npcs,
    }));
    Ok(())
}

async fn load_block_files<'a>(
    load_context: &LoadContext<'a>,
    zone_path: &Path,
    block_x: usize,
    block_y: usize,
) -> Result<Box<ZoneLoaderBlock>, anyhow::Error> {
    let him = RoseFile::read(
        RoseFileReader::from(
            &load_context
                .read_asset_bytes(zone_path.join(format!("{}_{}.HIM", block_x, block_y)))
                .await?,
        ),
        &Default::default(),
    )?;

    let til = if let Ok(data) = load_context
        .read_asset_bytes(zone_path.join(format!("{}_{}.TIL", block_x, block_y)))
        .await
    {
        RoseFile::read(RoseFileReader::from(&data), &Default::default()).ok()
    } else {
        None
    };

    let ifo = if let Ok(data) = load_context
        .read_asset_bytes(zone_path.join(format!("{}_{}.IFO", block_x, block_y)))
        .await
    {
        RoseFile::read(RoseFileReader::from(&data), &Default::default()).ok()
    } else {
        None
    };

    let lit_cnst = if let Ok(data) = load_context
        .read_asset_bytes(zone_path.join(format!(
            "{}_{}/LIGHTMAP/BUILDINGLIGHTMAPDATA.LIT",
            block_x, block_y
        )))
        .await
    {
        RoseFile::read(RoseFileReader::from(&data), &Default::default()).ok()
    } else {
        None
    };

    let lit_deco = if let Ok(data) = load_context
        .read_asset_bytes(zone_path.join(format!(
            "{}_{}/LIGHTMAP/OBJECTLIGHTMAPDATA.LIT",
            block_x, block_y
        )))
        .await
    {
        RoseFile::read(RoseFileReader::from(&data), &Default::default()).ok()
    } else {
        None
    };

    Ok(Box::new(ZoneLoaderBlock {
        block_x,
        block_y,
        til,
        him,
        ifo,
        lit_cnst,
        lit_deco,
    }))
}

#[derive(SystemParam)]
pub struct SpawnZoneParams<'w, 's> {
    pub commands: Commands<'w, 's>,
    pub asset_server: Res<'w, AssetServer>,
    pub game_data: Res<'w, GameData>,
    pub vfs_resource: Res<'w, VfsResource>,
    pub meshes: ResMut<'w, Assets<Mesh>>,
    pub specular_texture: Res<'w, SpecularTexture>,
    pub sky_materials: ResMut<'w, Assets<SkyMaterial>>,
    pub terrain_materials: ResMut<'w, Assets<TerrainMaterial>>,
    pub effect_mesh_materials: ResMut<'w, Assets<EffectMeshMaterial>>,
    pub particle_materials: ResMut<'w, Assets<ParticleMaterial>>,
    pub object_materials: ResMut<'w, Assets<ObjectMaterial>>,
    pub water_materials: ResMut<'w, Assets<WaterMaterial>>,
    pub images: ResMut<'w, Assets<Image>>,
    pub standard_materials: ResMut<'w, Assets<StandardMaterial>>,
}

#[derive(Default)]
struct ZoneRenderAssets {
    // Materials and the skybox mesh do not gate collider initialization.
    render_only: Vec<HandleUntyped>,
    object_meshes: HashSet<Handle<Mesh>>,
}

impl ZoneRenderAssets {
    fn clear(&mut self) {
        self.render_only.clear();
        self.object_meshes.clear();
    }
}

struct SpawnedZone {
    entity: Entity,
    handle: Handle<ZoneLoaderAsset>,
    generated: bool,
    render_assets: ZoneRenderAssets,
}

impl SpawnedZone {
    fn retire(&mut self, commands: &mut Commands, retiring_assets: &mut ZoneRenderAssets) {
        retiring_assets
            .render_only
            .append(&mut self.render_assets.render_only);
        retiring_assets
            .object_meshes
            .extend(self.render_assets.object_meshes.drain());
        commands.entity(self.entity).despawn_recursive();
    }
}

enum ZoneLoadState {
    Reading(Handle<ZoneLoaderAsset>),
    Initializing {
        zone: SpawnedZone,
        physics_frames: u8,
    },
}

#[derive(Default)]
pub struct ZoneLoaderCache {
    static_assets: HashMap<ZoneId, Handle<ZoneLoaderAsset>>,
    spawned: HashMap<ZoneId, SpawnedZone>,
    // Bevy can queue an unload before the next scene acquires shared meshes or images.
    // Keep outgoing render handles, not the entities or colliders, until the handoff ends.
    retiring_assets: ZoneRenderAssets,
    pending: Option<(ZoneId, ZoneLoadState)>,
    active: Option<ZoneId>,
}

enum ZoneSource {
    Static(PathBuf),
    Packaged(&'static PackagedDungeonMap),
}

fn zone_source(zones: &ZoneList, id: ZoneId) -> Result<ZoneSource> {
    if let Some(entry) = zones.get_zone(id).filter(|entry| is_static_zone(entry)) {
        let path = if id.get() <= u16::from(u8::MAX) {
            format!("{}.zone_loader", id.get()).into()
        } else {
            // VfsAssetIo encodes .zone_loader as one byte. Load the real ZON
            // for extended IDs, never a truncated synthetic asset or an alias.
            let path = entry.zon_file_path.path();
            unique_zon_entry(zones, path)?;
            path.to_owned()
        };
        return Ok(ZoneSource::Static(path));
    }
    if let Some(map) = packaged_dungeon_maps()?.get(&id.get()) {
        return Ok(ZoneSource::Packaged(map));
    }
    anyhow::bail!("no static export or packaged layout; dynamic-only maps cannot be loaded before JoinZoneRequest");
}

fn report_zone_failure(
    messages: &mut EventWriter<MessageBoxEvent>,
    zone: ZoneId,
    error: anyhow::Error,
) {
    let message = format!("Map {}: {error:#}", zone.get());
    error!("{message}");
    messages.send(MessageBoxEvent::Show {
        message,
        modal: true,
        ok: None,
        cancel: None,
    });
}

fn activate_zone(
    cache: &mut ZoneLoaderCache,
    commands: &mut Commands,
    debug: &mut DebugInspector,
    events: &mut EventWriter<ZoneEvent>,
    id: ZoneId,
    zone: SpawnedZone,
) {
    commands.insert_resource(CurrentZone {
        id,
        handle: zone.handle.clone(),
    });
    if let Ok(Some(map)) = packaged_dungeon_maps().map(|maps| maps.get(&id.get())) {
        install_dungeon_layout(commands, map, &map.layout);
    }
    debug.entity = Some(zone.entity);
    cache.active = Some(id);
    cache.spawned.insert(id, zone);
    cache.retiring_assets.clear();
    events.send(ZoneEvent::Loaded(id));
}

fn install_dungeon_layout(
    commands: &mut Commands,
    map: &PackagedDungeonMap,
    layout: &DungeonLayout,
) {
    commands.insert_resource(ActiveDungeonLayout {
        zone_id: map.zone_id,
        dungeon_id: map.dungeon_id,
        layout: layout.clone(),
    });
}

#[allow(clippy::too_many_arguments)]
pub fn zone_loader_system(
    mut cache: Local<ZoneLoaderCache>,
    mut load_zone_events: EventReader<LoadZoneEvent>,
    mut rosebrowser_events: EventReader<RoseBrowserEvent>,
    mut zone_events: EventWriter<ZoneEvent>,
    mut messages: EventWriter<MessageBoxEvent>,
    mut params: SpawnZoneParams,
    mut zone_loader_assets: ResMut<Assets<ZoneLoaderAsset>>,
    mut debug: ResMut<DebugInspector>,
    active_layout: Option<Res<ActiveDungeonLayout>>,
) {
    let layout_message = rosebrowser_events
        .iter()
        .filter_map(|event| match &event.0 {
            ServerMessage::Dungeon(
                message @ (DungeonServerMessage::Layout { .. } | DungeonServerMessage::Left),
            ) => Some(message),
            _ => None,
        })
        .last();

    // Only the latest transition can complete a JoinZoneRequest. Older loads
    // can finish in AssetServer but must not publish CurrentZone or Loaded.
    if let Some(event) = load_zone_events.iter().last() {
        if let Some((_, ZoneLoadState::Initializing { mut zone, .. })) = cache.pending.take() {
            zone.retire(&mut params.commands, &mut cache.retiring_assets);
        }
        cache.active = None;
        params.commands.remove_resource::<ActiveDungeonLayout>();
        params.commands.remove_resource::<CurrentZone>();
        debug.entity = None;
        let exclusive = event.despawn_other_zones
            || packaged_dungeon_maps().is_ok_and(|maps| maps.contains_key(&event.id.get()));
        let ZoneLoaderCache {
            spawned,
            retiring_assets,
            ..
        } = &mut *cache;
        spawned.retain(|id, zone| {
            // Instance geometry is per visit, including when reviving into the same map.
            if zone.generated || (*id != event.id && exclusive) {
                zone.retire(&mut params.commands, retiring_assets);
                false
            } else {
                true
            }
        });

        let id = event.id;
        if let Some(zone) = cache.spawned.remove(&id) {
            activate_zone(
                &mut cache,
                &mut params.commands,
                &mut debug,
                &mut zone_events,
                id,
                zone,
            );
            return;
        }
        let load = zone_source(&params.game_data.zone_list, id).and_then(|source| match source {
            ZoneSource::Static(path) => {
                let handle = cache
                    .static_assets
                    .entry(id)
                    .or_insert_with(|| params.asset_server.load(path))
                    .clone();
                Ok(ZoneLoadState::Reading(handle))
            }
            ZoneSource::Packaged(map) => {
                let entity = spawn_dungeon_map(&mut params, map, &map.layout)?;
                let handle = zone_loader_assets.add(ZoneLoaderAsset {
                    zone_id: id,
                    zone_path: PathBuf::new(),
                    // Dedicated maps are flat, with no world blocks, placements or warps.
                    zon: ZonFile {
                        grid_per_patch: 4.0,
                        grid_size: 250.0,
                        ..Default::default()
                    },
                    zsc_cnst: empty_zsc(),
                    zsc_deco: empty_zsc(),
                    blocks: Vec::new(),
                    npcs: Vec::new(),
                });
                Ok(ZoneLoadState::Initializing {
                    zone: SpawnedZone {
                        entity,
                        handle,
                        generated: true,
                        render_assets: ZoneRenderAssets::default(),
                    },
                    physics_frames: 0,
                })
            }
        });
        match load {
            Ok(load) => cache.pending = Some((id, load)),
            Err(error) => {
                cache.retiring_assets.clear();
                report_zone_failure(&mut messages, id, error);
            }
        }
        // Network snapshots in a transition frame belong to the previous visit.
        return;
    }

    if let Some((id, load)) = cache.pending.take() {
        match load {
            ZoneLoadState::Reading(handle) => {
                let result = match params.asset_server.get_load_state(&handle) {
                    LoadState::NotLoaded | LoadState::Loading => Ok(ZoneLoadState::Reading(handle)),
                    LoadState::Unloaded | LoadState::Failed => Err(anyhow::anyhow!(
                        "failed to read the static map (see asset log)"
                    )),
                    LoadState::Loaded => match zone_loader_assets.get(&handle) {
                        Some(data) if data.zone_id == id => spawn_zone(&mut params, data, handle)
                            .map(|zone| ZoneLoadState::Initializing {
                                zone,
                                physics_frames: 0,
                            }),
                        Some(data) => Err(anyhow::anyhow!(
                            "static map returned zone {} instead",
                            data.zone_id.get()
                        )),
                        None => Ok(ZoneLoadState::Reading(handle)),
                    },
                };
                match result {
                    Ok(load) => cache.pending = Some((id, load)),
                    Err(error) => {
                        cache.static_assets.remove(&id);
                        cache.retiring_assets.clear();
                        report_zone_failure(&mut messages, id, error);
                    }
                }
            }
            ZoneLoadState::Initializing {
                zone,
                mut physics_frames,
            } => {
                if !zone.render_assets.object_meshes.iter().any(|handle| {
                    matches!(
                        params.asset_server.get_load_state(handle),
                        LoadState::NotLoaded | LoadState::Loading
                    )
                }) {
                    physics_frames += 1;
                }
                if physics_frames == 2 {
                    activate_zone(
                        &mut cache,
                        &mut params.commands,
                        &mut debug,
                        &mut zone_events,
                        id,
                        zone,
                    );
                } else {
                    cache.pending = Some((
                        id,
                        ZoneLoadState::Initializing {
                            zone,
                            physics_frames,
                        },
                    ));
                }
            }
        }
        return;
    }

    match (cache.active, layout_message) {
        (_, Some(DungeonServerMessage::Left)) => {
            params.commands.remove_resource::<ActiveDungeonLayout>()
        }
        (
            Some(id),
            Some(DungeonServerMessage::Layout {
                dungeon_id, layout, ..
            }),
        ) => {
            let result = (|| {
                let map = packaged_dungeon_maps()?.get(&id.get()).with_context(|| {
                    format!("Layout for dungeon {dungeon_id} is not ported for this map; no dedicated map binding")
                })?;
                let Some(active) = active_layout.as_ref() else {
                    // Left closes this binding, even if the exit teleport hasn't arrived yet.
                    return Ok(());
                };
                map.bind_layout(*dungeon_id, layout)?;
                let zone = cache
                    .spawned
                    .get_mut(&id)
                    .context("active map scene is missing")?;
                if zone.generated && !same_layout(&active.layout, layout) {
                    let entity = spawn_dungeon_map(&mut params, map, layout)?;
                    params.commands.entity(zone.entity).despawn_recursive();
                    zone.entity = entity;
                    debug.entity = Some(entity);
                }
                // The packet changes geometry/fencing, never the active zone or join state.
                install_dungeon_layout(&mut params.commands, map, layout);
                Ok(())
            })();
            if let Err(error) = result {
                if active_layout
                    .as_ref()
                    .is_some_and(|active| active.zone_id == id && active.dungeon_id == *dungeon_id)
                    && cache.spawned.get(&id).is_some_and(|zone| zone.generated)
                {
                    // Do not keep provisional floor/colliders for a layout that
                    // we now know does not represent the joined instance.
                    if let Some(zone) = cache.spawned.remove(&id) {
                        params.commands.entity(zone.entity).despawn_recursive();
                    }
                    cache.active = None;
                    debug.entity = None;
                    params.commands.remove_resource::<CurrentZone>();
                    params.commands.remove_resource::<ActiveDungeonLayout>();
                }
                report_zone_failure(&mut messages, id, error);
            }
        }
        _ => {}
    }
}

fn empty_zsc() -> ZscFile {
    ZscFile {
        meshes: Vec::new(),
        materials: Vec::new(),
        effects: Vec::new(),
        objects: Vec::new(),
    }
}

fn spawn_dungeon_map(
    params: &mut SpawnZoneParams,
    map: &PackagedDungeonMap,
    layout: &DungeonLayout,
) -> Result<Entity> {
    let theme = map.theme;
    let geometry = DungeonGeometry::build(layout, theme)?;
    let floor_texture = read_surface_texture(&params.vfs_resource.vfs, theme.floor)?;
    let rim_texture = read_surface_texture(&params.vfs_resource.vfs, theme.rim)?;
    let zone_entity = params
        .commands
        .spawn((
            Name::new(map.name.clone()),
            Zone { id: map.zone_id },
            Transform::from_translation(MAP_TRANSLATION),
            GlobalTransform::default(),
            Visibility::default(),
            ComputedVisibility::default(),
        ))
        .id();

    let (floor_mesh, floor_collider) = geometry.floor.into_mesh_and_collider();
    let floor = params
        .commands
        .spawn((
            Name::new("Dungeon floor"),
            ZoneObject::Terrain(ZoneObjectTerrain::default()),
            bevy::pbr::PbrBundle {
                mesh: params.meshes.add(floor_mesh),
                material: params.standard_materials.add(StandardMaterial {
                    base_color_texture: Some(params.images.add(floor_texture)),
                    unlit: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
            RigidBody::Fixed,
            floor_collider,
            CollisionGroups::new(
                COLLISION_GROUP_ZONE_TERRAIN,
                COLLISION_FILTER_MOVEABLE
                    | COLLISION_FILTER_CLICKABLE
                    | COLLISION_FILTER_INSPECTABLE,
            ),
        ))
        .id();

    let (rim_mesh, rim_collider) = geometry.rim.into_mesh_and_collider();
    let rim = params
        .commands
        .spawn((
            Name::new("Dungeon perimeter"),
            bevy::pbr::PbrBundle {
                mesh: params.meshes.add(rim_mesh),
                material: params.standard_materials.add(StandardMaterial {
                    base_color_texture: Some(params.images.add(rim_texture)),
                    cull_mode: None,
                    unlit: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
            RigidBody::Fixed,
            rim_collider,
            // Camera obstruction only: the player wall sweep excludes terrain.
            // Do not generate CANTMOVE from an approximation of the server fence.
            CollisionGroups::new(
                COLLISION_GROUP_ZONE_TERRAIN,
                COLLISION_FILTER_COLLIDABLE | COLLISION_FILTER_INSPECTABLE,
            ),
        ))
        .id();
    params
        .commands
        .entity(zone_entity)
        .push_children(&[floor, rim]);
    Ok(zone_entity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{load_game_data_irose, vfs_asset_io::VfsAssetIo, FilesystemConfig};
    use bevy::{
        asset::AssetPlugin,
        ecs::event::ManualEventReader,
        prelude::{
            AddAsset, App, Events, HierarchyPlugin, MinimalPlugins, TransformPlugin, Update,
        },
        scene::ScenePlugin,
    };
    use bevy_rapier3d::prelude::{NoUserData, QueryFilter, RapierContext, RapierPhysicsPlugin};
    use rose_data::DungeonRoom;
    use rose_file_readers::{HostFilesystemDevice, VirtualFilesystem};

    #[test]
    fn zone_handoff_keeps_shared_render_assets_alive_without_retaining_entities() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .add_asset::<Image>()
            .add_asset::<Mesh>()
            .add_asset::<TerrainMaterial>()
            .add_asset::<ObjectMaterial>();
        let mut images = app.world.resource_mut::<Assets<Image>>();
        let tile = images.add(Image::default());
        let base_texture = images.add(Image::default());
        let lightmap = images.add(Image::default());
        let tile_weak = tile.clone_weak();
        let base_texture_weak = base_texture.clone_weak();
        let lightmap_weak = lightmap.clone_weak();
        let terrain = app
            .world
            .resource_mut::<Assets<TerrainMaterial>>()
            .add(TerrainMaterial {
                textures: vec![tile],
            });
        let material = app
            .world
            .resource_mut::<Assets<ObjectMaterial>>()
            .add(ObjectMaterial {
                base_texture: Some(base_texture),
                lightmap_texture: Some(lightmap),
                ..Default::default()
            });
        let mesh = app
            .world
            .resource_mut::<Assets<Mesh>>()
            .add(Mesh::new(PrimitiveTopology::TriangleList));
        let mesh_weak = mesh.clone_weak();
        let entity = app.world.spawn(terrain.clone()).id();
        let prop = app.world.spawn((mesh.clone(), material.clone())).id();
        let mut zone = SpawnedZone {
            entity,
            handle: Handle::default(),
            generated: false,
            render_assets: ZoneRenderAssets {
                render_only: vec![terrain.clone_untyped(), material.clone_untyped()],
                object_meshes: HashSet::from([mesh]),
            },
        };
        let material_weak = material.clone_weak();
        drop((terrain, material));
        let mut queue = bevy::ecs::system::CommandQueue::default();
        let mut commands = Commands::new(&mut queue, &app.world);
        commands.entity(entity).add_child(prop);
        let mut cache = ZoneLoaderCache::default();
        zone.retire(&mut commands, &mut cache.retiring_assets);
        queue.apply(&mut app.world);
        assert!(app.world.get_entity(entity).is_none());
        assert!(app.world.get_entity(prop).is_none());

        for _ in 0..6 {
            app.update();
        }
        let images = app.world.resource::<Assets<Image>>();
        let meshes = app.world.resource::<Assets<Mesh>>();
        assert!(images.get(&tile_weak).is_some());
        assert!(images.get(&base_texture_weak).is_some());
        assert!(meshes.get(&mesh_weak).is_some());
        let next_tile = images.get_handle(tile_weak.id());
        let next_base = images.get_handle(base_texture_weak.id());
        let next_mesh = meshes.get_handle(mesh_weak.id());
        cache.retiring_assets.clear();

        for _ in 0..6 {
            app.update();
        }
        let images = app.world.resource::<Assets<Image>>();
        assert!(images.get(&next_tile).is_some());
        assert!(images.get(&next_base).is_some());
        assert!(app
            .world
            .resource::<Assets<Mesh>>()
            .get(&next_mesh)
            .is_some());
        assert!(images.get(&lightmap_weak).is_none());
        assert!(app
            .world
            .resource::<Assets<ObjectMaterial>>()
            .get(&material_weak)
            .is_none());
    }

    fn assets_fixture() -> Result<(GameData, Arc<VirtualFilesystem>)> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let vfs = Arc::new(VirtualFilesystem::new(vec![Box::new(
            HostFilesystemDevice::new(root.join("rosebrowser/client/data")),
        )]));
        let data = load_game_data_irose(
            &FilesystemConfig {
                shared_catalogs: root.join("rose-offline/rose-data-json/content"),
                client_catalogs: root.join("rosebrowser/content"),
                ..Default::default()
            },
            &vfs,
        )?;
        Ok((data, vfs))
    }

    #[test]
    #[ignore = "requires the extracted assets under rosebrowser/client/data"]
    fn dungeon_maps_load_exact_static_export_above_255_headless() -> Result<()> {
        let (data, vfs) = assets_fixture()?;
        let world = data
            .zone_list
            .get_zone(ZoneId::new(4).unwrap())
            .context("zone 4")?;
        // A real export under a test ID. This is not a dungeon-to-world mapping.
        let id = ZoneId::new(550).unwrap();
        let mut rows = Vec::new();
        rows.resize_with(usize::from(id.get()), || None);
        rows.push(Some(ZoneListEntry {
            id,
            name: world.name,
            description: world.description,
            minimap_path: None,
            minimap_start_x: 0,
            minimap_start_y: 0,
            zon_file_path: world.zon_file_path.clone(),
            zsc_cnst_path: world.zsc_cnst_path.clone(),
            zsc_deco_path: world.zsc_deco_path.clone(),
            day_cycle: world.day_cycle,
            morning_time: world.morning_time,
            day_time: world.day_time,
            evening_time: world.evening_time,
            night_time: world.night_time,
            skybox_id: world.skybox_id,
            background_music_day: None,
            background_music_night: None,
            footstep_type: world.footstep_type,
        }));
        let list = Arc::new(ZoneList::new(data.string_database.clone(), rows));
        let ZoneSource::Static(path) = zone_source(&list, id)? else {
            anyhow::bail!("expected a static ZON path for the full-width ID");
        };
        assert_eq!(path, world.zon_file_path.path());

        let mut app = App::new();
        app.insert_resource(AssetServer::new(VfsAssetIo::new(vfs)))
            .add_plugins((MinimalPlugins, AssetPlugin::default()))
            .add_asset::<ZoneLoaderAsset>();
        let server = app.world.resource::<AssetServer>();
        server.add_loader(ZoneLoader { zone_list: list });
        let handle = server.load(path);
        for _ in 0..500 {
            app.update();
            if let Some(asset) = app.world.resource::<Assets<ZoneLoaderAsset>>().get(&handle) {
                assert_eq!(asset.zone_id, id);
                assert!(asset
                    .blocks
                    .iter()
                    .flatten()
                    .any(|block| block.him.width > 1));
                return Ok(());
            }
            ensure!(
                app.world.resource::<AssetServer>().get_load_state(&handle) != LoadState::Failed,
                "failed to read the test ZON through VfsAssetIo"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        anyhow::bail!("timed out loading the real ZON export")
    }

    #[test]
    #[ignore = "requires the extracted assets under rosebrowser/client/data"]
    fn dungeon_maps_transition_headless() -> Result<()> {
        let (data, vfs) = assets_fixture()?;
        let id = |id| ZoneId::new(id).unwrap();
        assert!(matches!(
            zone_source(&data.zone_list, id(20))?,
            ZoneSource::Static(_)
        ));
        assert!(matches!(
            zone_source(&data.zone_list, id(401))?,
            ZoneSource::Packaged(_)
        ));
        assert!(zone_source(&data.zone_list, id(1000)).is_err());

        let mut app = App::new();
        app.insert_resource(AssetServer::new(VfsAssetIo::new(vfs.clone())))
            .insert_resource(VfsResource { vfs })
            .insert_resource(data)
            .insert_resource(SpecularTexture {
                image: Handle::default(),
            })
            .init_resource::<DebugInspector>()
            .add_plugins((
                MinimalPlugins,
                AssetPlugin::default(),
                ScenePlugin,
                HierarchyPlugin,
                TransformPlugin,
                RapierPhysicsPlugin::<NoUserData>::default(),
            ))
            .add_asset::<ZoneLoaderAsset>()
            .add_asset::<Mesh>()
            .add_asset::<Image>()
            .add_asset::<StandardMaterial>()
            .add_asset::<SkyMaterial>()
            .add_asset::<TerrainMaterial>()
            .add_asset::<EffectMeshMaterial>()
            .add_asset::<ParticleMaterial>()
            .add_asset::<ObjectMaterial>()
            .add_asset::<WaterMaterial>()
            .add_event::<LoadZoneEvent>()
            .add_event::<ZoneEvent>()
            .add_event::<RoseBrowserEvent>()
            .add_event::<MessageBoxEvent>()
            .add_systems(Update, zone_loader_system);

        let mut loaded = ManualEventReader::<ZoneEvent>::default();
        let mut read_loaded = |app: &App| {
            loaded
                .iter(app.world.resource::<Events<ZoneEvent>>())
                .map(|&ZoneEvent::Loaded(id)| id)
                .collect::<Vec<_>>()
        };
        app.world.send_event(LoadZoneEvent::new(id(301)));
        app.update();
        assert!(!app.world.contains_resource::<CurrentZone>());
        assert!(read_loaded(&app).is_empty());

        // Cancel a map with geometry already queued before it can acknowledge the join.
        app.world.send_event(LoadZoneEvent::new(id(401)));
        app.update();
        app.update();
        assert!(read_loaded(&app).is_empty());
        app.update();
        assert_eq!(read_loaded(&app), [id(401)]);
        assert_eq!(app.world.resource::<CurrentZone>().id, id(401));
        assert_eq!(app.world.resource::<ActiveDungeonLayout>().dungeon_id, 101);

        let layout = DungeonLayout {
            corridors: Vec::new(),
            rooms: vec![DungeonRoom {
                x: 530_000.0,
                y: 520_000.0,
                radius: 800.0,
            }],
        };
        app.world
            .send_event(RoseBrowserEvent(ServerMessage::Dungeon(
                DungeonServerMessage::Layout {
                    dungeon_id: 101,
                    layout: layout.clone(),
                    wall_style: None,
                },
            )));
        app.update();
        app.update();
        assert!(read_loaded(&app).is_empty());
        assert!(same_layout(
            &app.world.resource::<ActiveDungeonLayout>().layout,
            &layout
        ));
        assert_eq!(app.world.resource::<CurrentZone>().id, id(401));
        let rapier = app.world.resource::<RapierContext>();
        assert!(rapier
            .cast_ray(
                Vec3::new(5300.0, 5.0, -5200.0),
                -Vec3::Y,
                10.0,
                false,
                QueryFilter::new().groups(CollisionGroups::new(
                    COLLISION_FILTER_CLICKABLE,
                    COLLISION_GROUP_ZONE_TERRAIN
                ))
            )
            .is_some());

        app.world
            .send_event(RoseBrowserEvent(ServerMessage::Dungeon(
                DungeonServerMessage::Left,
            )));
        app.update();
        assert!(!app.world.contains_resource::<ActiveDungeonLayout>());
        let invalid_layout = || {
            RoseBrowserEvent(ServerMessage::Dungeon(DungeonServerMessage::Layout {
                dungeon_id: 101,
                layout: DungeonLayout::default(),
                wall_style: None,
            }))
        };
        app.world.send_event(invalid_layout());
        app.update();
        assert_eq!(app.world.resource::<CurrentZone>().id, id(401));
        assert!(!app.world.contains_resource::<ActiveDungeonLayout>());

        app.world.send_event(LoadZoneEvent::new(id(401)));
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(read_loaded(&app), [id(401)]);
        app.world.send_event(invalid_layout());
        app.update();
        assert!(read_loaded(&app).is_empty());
        assert!(!app.world.contains_resource::<CurrentZone>());
        assert!(!app.world.contains_resource::<ActiveDungeonLayout>());

        app.world.send_event(LoadZoneEvent::new(id(1000)));
        app.update();
        assert!(read_loaded(&app).is_empty());
        assert!(!app.world.contains_resource::<CurrentZone>());
        let mut messages = ManualEventReader::<MessageBoxEvent>::default();
        assert!(messages.iter(app.world.resource::<Events<MessageBoxEvent>>()).any(|event| matches!(
            event,
            MessageBoxEvent::Show { message, .. } if message.contains("1000") && message.contains("no static export or packaged layout")
        )));
        Ok(())
    }
}

fn spawn_zone(
    params: &mut SpawnZoneParams,
    zone_data: &ZoneLoaderAsset,
    handle: Handle<ZoneLoaderAsset>,
) -> Result<SpawnedZone> {
    let SpawnZoneParams {
        commands,
        asset_server,
        game_data,
        vfs_resource,
        meshes,
        specular_texture,
        sky_materials,
        terrain_materials,
        effect_mesh_materials,
        particle_materials,
        object_materials,
        water_materials,
        ..
    } = params;

    let zone_list_entry = game_data
        .zone_list
        .get_zone(zone_data.zone_id)
        .with_context(|| format!("no zone entry for {}", zone_data.zone_id.get()))?;

    let mut tile_textures: Vec<Handle<Image>> =
        Vec::with_capacity(zone_data.zon.tile_textures.len());
    for path in zone_data.zon.tile_textures.iter() {
        if path == "end" {
            break;
        }

        tile_textures.push(asset_server.load(path));
    }

    let mut water_material = None;

    let mut render_assets = ZoneRenderAssets::default();
    let zone_entity = commands
        .spawn((
            Zone {
                id: zone_data.zone_id,
            },
            Visibility::default(),
            ComputedVisibility::default(),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();

    if let Some(skybox_data) = zone_list_entry
        .skybox_id
        .and_then(|skybox_id| game_data.skybox.get_skybox_data(skybox_id))
    {
        let skybox_entity = spawn_skybox(
            commands,
            asset_server,
            sky_materials,
            skybox_data,
            &mut render_assets,
        );
        commands.entity(zone_entity).add_child(skybox_entity);
    }

    for block_y in 0..64 {
        for block_x in 0..64 {
            if let Some(block_data) = zone_data.blocks[block_x + block_y * 64].as_ref() {
                let (terrain_entity, material) = spawn_terrain(
                    commands,
                    asset_server,
                    meshes,
                    terrain_materials,
                    &tile_textures,
                    zone_data,
                    block_data,
                );
                render_assets.render_only.push(material.clone_untyped());
                commands.entity(zone_entity).add_child(terrain_entity);

                if let Some(ifo) = block_data.ifo.as_ref() {
                    let lightmap_path = zone_data
                        .zone_path
                        .join(format!("{}_{}/LIGHTMAP/", block_x, block_y));

                    for (plane_start, plane_end) in ifo.water_planes.iter() {
                        let material = water_material.get_or_insert_with(|| {
                            let textures = (1..=25)
                                .map(|i| {
                                    asset_server
                                        .load(format!("3DDATA/JUNON/WATER/OCEAN01_{i:02}.DDS"))
                                })
                                .collect();
                            let material = water_materials.add(WaterMaterial { textures });
                            render_assets.render_only.push(material.clone_untyped());
                            material
                        });
                        let water_entity = spawn_water(
                            commands,
                            meshes,
                            material,
                            ifo.water_size,
                            Vec3::new(plane_start.x, plane_start.y, plane_start.z),
                            Vec3::new(plane_end.x, plane_end.y, plane_end.z),
                        );
                        commands.entity(zone_entity).add_child(water_entity);
                    }

                    for (ifo_object_id, event_object) in ifo.event_objects.iter().enumerate() {
                        let event_entity = spawn_object(
                            commands,
                            asset_server,
                            &mut render_assets,
                            vfs_resource,
                            effect_mesh_materials.as_mut(),
                            particle_materials.as_mut(),
                            object_materials.as_mut(),
                            specular_texture,
                            &game_data.zsc_event_object,
                            &lightmap_path,
                            None,
                            &event_object.object,
                            ifo_object_id,
                            event_object.object.object_id as usize,
                            ZoneObject::EventObject,
                            ZoneObject::EventObjectPart,
                            COLLISION_GROUP_ZONE_EVENT_OBJECT,
                        );

                        commands.entity(event_entity).insert(EventObject::new(
                            event_object.quest_trigger_name.clone(),
                            event_object.script_function_name.clone(),
                        ));
                        commands.entity(zone_entity).add_child(event_entity);
                    }

                    for (ifo_object_id, warp_object) in ifo.warps.iter().enumerate() {
                        let warp_entity = spawn_object(
                            commands,
                            asset_server,
                            &mut render_assets,
                            vfs_resource,
                            effect_mesh_materials.as_mut(),
                            particle_materials.as_mut(),
                            object_materials.as_mut(),
                            specular_texture,
                            &game_data.zsc_special_object,
                            &lightmap_path,
                            None,
                            warp_object,
                            ifo_object_id,
                            1,
                            ZoneObject::WarpObject,
                            ZoneObject::WarpObjectPart,
                            COLLISION_GROUP_ZONE_WARP_OBJECT,
                        );

                        commands
                            .entity(warp_entity)
                            .insert(WarpObject::new(WarpGateId::new(warp_object.warp_id)));
                        commands.entity(zone_entity).add_child(warp_entity);
                    }

                    for (ifo_object_id, object_instance) in ifo.cnst_objects.iter().enumerate() {
                        let lit_object = block_data.lit_cnst.as_ref().and_then(|lit| {
                            lit.objects
                                .iter()
                                .find(|lit_object| lit_object.id as usize == ifo_object_id + 1)
                        });

                        let object_entity = spawn_object(
                            commands,
                            asset_server,
                            &mut render_assets,
                            vfs_resource,
                            effect_mesh_materials.as_mut(),
                            particle_materials.as_mut(),
                            object_materials.as_mut(),
                            specular_texture,
                            &zone_data.zsc_cnst,
                            &lightmap_path,
                            lit_object,
                            object_instance,
                            ifo_object_id,
                            object_instance.object_id as usize,
                            ZoneObject::CnstObject,
                            ZoneObject::CnstObjectPart,
                            COLLISION_GROUP_ZONE_OBJECT,
                        );
                        commands.entity(zone_entity).add_child(object_entity);
                    }

                    for (ifo_object_id, object_instance) in ifo.deco_objects.iter().enumerate() {
                        let lit_object = block_data.lit_deco.as_ref().and_then(|lit| {
                            lit.objects
                                .iter()
                                .find(|lit_object| lit_object.id as usize == ifo_object_id + 1)
                        });

                        let object_entity = spawn_object(
                            commands,
                            asset_server,
                            &mut render_assets,
                            vfs_resource,
                            effect_mesh_materials.as_mut(),
                            particle_materials.as_mut(),
                            object_materials.as_mut(),
                            specular_texture,
                            &zone_data.zsc_deco,
                            &lightmap_path,
                            lit_object,
                            object_instance,
                            ifo_object_id,
                            object_instance.object_id as usize,
                            ZoneObject::DecoObject,
                            ZoneObject::DecoObjectPart,
                            COLLISION_GROUP_ZONE_OBJECT,
                        );
                        commands.entity(zone_entity).add_child(object_entity);
                    }

                    for object_instance in ifo.animated_objects.iter() {
                        let object_entity = spawn_animated_object(
                            commands,
                            asset_server,
                            effect_mesh_materials.as_mut(),
                            &game_data.stb_morph_object,
                            object_instance,
                        );
                        commands.entity(zone_entity).add_child(object_entity);
                    }

                    for (ifo_object_id, effect_object) in ifo.effect_objects.iter().enumerate() {
                        let object_entity = spawn_effect_object(
                            commands,
                            asset_server,
                            vfs_resource,
                            effect_mesh_materials.as_mut(),
                            particle_materials.as_mut(),
                            effect_object,
                            ifo_object_id,
                        );
                        commands.entity(zone_entity).add_child(object_entity);
                    }

                    for (ifo_object_id, sound_object) in ifo.sound_objects.iter().enumerate() {
                        let object_entity =
                            spawn_sound_object(commands, asset_server, sound_object, ifo_object_id);
                        commands.entity(zone_entity).add_child(object_entity);
                    }
                }
            }
        }
    }

    Ok(SpawnedZone {
        entity: zone_entity,
        handle,
        generated: false,
        render_assets,
    })
}

const SKYBOX_MODEL_SCALE: f32 = 10.0;

fn spawn_skybox(
    commands: &mut Commands,
    asset_server: &AssetServer,
    sky_materials: &mut Assets<SkyMaterial>,
    skybox_data: &SkyboxData,
    render_assets: &mut ZoneRenderAssets,
) -> Entity {
    let mesh = asset_server.load::<Mesh, _>(skybox_data.mesh.path());
    let material = sky_materials.add(SkyMaterial {
        texture_day: Some(asset_server.load(skybox_data.texture_day.path())),
        texture_night: Some(asset_server.load(skybox_data.texture_night.path())),
    });
    render_assets
        .render_only
        .extend([mesh.clone_untyped(), material.clone_untyped()]);
    commands
        .spawn((
            mesh,
            material,
            Transform::from_scale(Vec3::splat(SKYBOX_MODEL_SCALE)),
            GlobalTransform::default(),
            Visibility::default(),
            ComputedVisibility::default(),
            NoFrustumCulling,
        ))
        .id()
}

#[allow(clippy::too_many_arguments)]
fn spawn_terrain(
    commands: &mut Commands,
    asset_server: &AssetServer,
    meshes: &mut Assets<Mesh>,
    terrain_materials: &mut Assets<TerrainMaterial>,
    tile_textures: &[Handle<Image>],
    zone_data: &ZoneLoaderAsset,
    block_data: &ZoneLoaderBlock,
) -> (Entity, Handle<TerrainMaterial>) {
    let offset_x = 160.0 * block_data.block_x as f32;
    let offset_y = 160.0 * (65.0 - block_data.block_y as f32);

    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs_lightmap = Vec::new();
    let mut uvs_tile = Vec::new();
    let mut indices = Vec::new();
    let mut tile_ids = Vec::new();

    let tilemap = block_data.til.as_ref();
    let heightmap = &block_data.him;

    let mut tile_texture_map = vec![0; tile_textures.len()];
    let mut terrain_material = TerrainMaterial {
        textures: Vec::with_capacity(tile_textures.len() + 1),
    };

    terrain_material.textures.push(asset_server.load(format!(
        "{}/{1:}_{2:}/{1:}_{2:}_PLANELIGHTINGMAP.DDS",
        zone_data.zone_path.to_str().unwrap(),
        block_data.block_x,
        block_data.block_y,
    )));

    // Build TerrainMaterial and tile_texture_map
    for tile_x in 0..16 {
        for tile_y in 0..16 {
            let tile = &zone_data.zon.tiles[tilemap
                .map(|tilemap| tilemap.get_clamped(tile_x, tile_y) as usize)
                .unwrap_or(0)];
            let tile_array_index1 = tile.layer1 + tile.offset1;
            let tile_array_index2 = tile.layer2 + tile.offset2;

            if tile_array_index1 as usize >= tile_texture_map.len() {
                warn!(
                    "Invalid tile layer1 id {}, tile.layer1: {} + tile.offset1: {}",
                    tile_array_index1, tile.layer1, tile.offset1
                );
            }

            if tile_array_index2 as usize >= tile_texture_map.len() {
                warn!(
                    "Invalid tile layer2 id {}, tile.layer2: {} + tile.offset2: {}",
                    tile_array_index2, tile.layer2, tile.offset2
                );
            }

            if tile_texture_map[tile_array_index1 as usize] == 0 {
                let index = terrain_material.textures.len();
                if index == TERRAIN_MATERIAL_MAX_TEXTURES {
                    warn!(
                        "Reached maximum TERRAIN_MATERIAL_MAX_TEXTURES for block ({}, {})",
                        block_data.block_x, block_data.block_y
                    );
                    tile_texture_map[tile_array_index1 as usize] = 0;
                } else {
                    terrain_material
                        .textures
                        .push(tile_textures[tile_array_index1 as usize].clone());
                    tile_texture_map[tile_array_index1 as usize] = index as u32;
                }
            }

            if tile_texture_map[tile_array_index2 as usize] == 0 {
                let index = terrain_material.textures.len();
                if index == TERRAIN_MATERIAL_MAX_TEXTURES {
                    warn!(
                        "Reached maximum TERRAIN_MATERIAL_MAX_TEXTURES for block ({}, {})",
                        block_data.block_x, block_data.block_y
                    );
                    tile_texture_map[tile_array_index2 as usize] = 0;
                } else {
                    terrain_material
                        .textures
                        .push(tile_textures[tile_array_index2 as usize].clone());
                    tile_texture_map[tile_array_index2 as usize] = index as u32;
                }
            }
        }
    }

    for tile_x in 0..16 {
        for tile_y in 0..16 {
            let tile = &zone_data.zon.tiles[tilemap
                .map(|tilemap| tilemap.get_clamped(tile_x, tile_y) as usize)
                .unwrap_or(0)];
            let tile_array_index1 = tile_texture_map[(tile.layer1 + tile.offset1) as usize];
            let tile_array_index2 = tile_texture_map[(tile.layer2 + tile.offset2) as usize];
            let tile_rotation = match tile.rotation {
                ZonTileRotation::FlipHorizontal => 2,
                ZonTileRotation::FlipVertical => 3,
                ZonTileRotation::Flip => 4,
                ZonTileRotation::Clockwise90 => 5,
                ZonTileRotation::CounterClockwise90 => 6,
                _ => 0,
            };
            let tile_indices_base = positions.len() as u16;
            let tile_offset_x = tile_x as f32 * 4.0 * 2.5;
            let tile_offset_y = tile_y as f32 * 4.0 * 2.5;

            for y in 0..5 {
                for x in 0..5 {
                    let heightmap_x = x + tile_x as i32 * 4;
                    let heightmap_y = y + tile_y as i32 * 4;
                    let height = heightmap.get_clamped(heightmap_x, heightmap_y) / 100.0;
                    let height_l = heightmap.get_clamped(heightmap_x - 1, heightmap_y) / 100.0;
                    let height_r = heightmap.get_clamped(heightmap_x + 1, heightmap_y) / 100.0;
                    let height_t = heightmap.get_clamped(heightmap_x, heightmap_y - 1) / 100.0;
                    let height_b = heightmap.get_clamped(heightmap_x, heightmap_y + 1) / 100.0;
                    let normal = Vec3::new(
                        (height_l - height_r) / 2.0,
                        1.0,
                        (height_t - height_b) / 2.0,
                    )
                    .normalize();

                    positions.push([
                        tile_offset_x + x as f32 * 2.5,
                        height,
                        tile_offset_y + y as f32 * 2.5,
                    ]);
                    normals.push([normal.x, normal.y, normal.z]);
                    uvs_tile.push([x as f32 / 4.0, y as f32 / 4.0]);
                    uvs_lightmap.push([
                        (tile_x as f32 * 4.0 + x as f32) / 64.0,
                        (tile_y as f32 * 4.0 + y as f32) / 64.0,
                    ]);

                    tile_ids.push(tile_array_index1 | tile_array_index2 << 8 | tile_rotation << 16);
                }
            }

            for y in 0..(5 - 1) {
                for x in 0..(5 - 1) {
                    let start = tile_indices_base + y * 5 + x;
                    indices.push(start);
                    indices.push(start + 5);
                    indices.push(start + 1);

                    indices.push(start + 1);
                    indices.push(start + 5);
                    indices.push(start + 1 + 5);
                }
            }
        }
    }

    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList);
    mesh.set_indices(Some(Indices::U16(indices)));
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs_lightmap);
    mesh.insert_attribute(MESH_ATTRIBUTE_UV_1, uvs_tile);
    mesh.insert_attribute(TERRAIN_MESH_ATTRIBUTE_TILE_INFO, tile_ids);

    let mut collider_verts = Vec::new();
    let mut collider_indices = Vec::new();

    for y in 0..heightmap.height as i32 {
        for x in 0..heightmap.width as i32 {
            collider_verts.push(
                [
                    x as f32 * 2.5,
                    heightmap.get_clamped(x, y) / 100.0,
                    y as f32 * 2.5,
                ]
                .into(),
            );
        }
    }

    for y in 0..(heightmap.height - 1) {
        for x in 0..(heightmap.width - 1) {
            let start = y * heightmap.width + x;
            collider_indices.push([start, start + heightmap.width, start + 1]);
            collider_indices.push([
                start + 1,
                start + heightmap.width,
                start + 1 + heightmap.width,
            ]);
        }
    }

    let material = terrain_materials.add(terrain_material);
    let entity = commands
        .spawn((
            ZoneObject::Terrain(ZoneObjectTerrain {
                block_x: block_data.block_x as u32,
                block_y: block_data.block_y as u32,
            }),
            meshes.add(mesh),
            material.clone(),
            Transform::from_xyz(offset_x, 0.0, -offset_y),
            GlobalTransform::default(),
            Visibility::default(),
            ComputedVisibility::default(),
            NotShadowCaster,
            RigidBody::Fixed,
            Collider::trimesh(collider_verts, collider_indices),
            CollisionGroups::new(
                COLLISION_GROUP_ZONE_TERRAIN,
                COLLISION_FILTER_INSPECTABLE
                    | COLLISION_FILTER_COLLIDABLE
                    | COLLISION_GROUP_PHYSICS_TOY
                    | COLLISION_FILTER_MOVEABLE
                    | COLLISION_FILTER_CLICKABLE,
            ),
        ))
        .id();
    (entity, material)
}

fn spawn_water(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    water_material: &Handle<WaterMaterial>,
    water_size: f32,
    plane_start: Vec3,
    plane_end: Vec3,
) -> Entity {
    let start = Vec3::new(
        5200.0 + plane_start.x / 100.0,
        plane_start.y / 100.0,
        -(5200.0 + plane_start.z / 100.0),
    );
    let end = Vec3::new(
        5200.0 + plane_end.x / 100.0,
        plane_end.y / 100.0,
        -(5200.0 + plane_end.z / 100.0),
    );
    let uv_x = (end.x - start.x) / (water_size / 100.0);
    let uv_y = (end.z - start.z) / (water_size / 100.0);

    let vertices = [
        ([start.x, start.y, end.z], [0.0, 1.0, 0.0], [uv_x, uv_y]),
        ([start.x, start.y, start.z], [0.0, 1.0, 0.0], [uv_x, 0.0]),
        ([end.x, start.y, start.z], [0.0, 1.0, 0.0], [0.0, 0.0]),
        ([end.x, start.y, end.z], [0.0, 1.0, 0.0], [0.0, uv_y]),
    ];
    let indices = Indices::U32(vec![0, 2, 1, 0, 3, 2]);
    let collider_indices = vec![[0, 2, 1], [0, 3, 2]];

    let mut collider_verts = Vec::new();
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    for (position, normal, uv) in &vertices {
        collider_verts.push((*position).into());
        positions.push(*position);
        normals.push(*normal);
        uvs.push(*uv);
    }

    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList);
    mesh.set_indices(Some(indices));
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);

    commands
        .spawn((
            ZoneObject::Water,
            meshes.add(mesh),
            water_material.clone(),
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
            ComputedVisibility::default(),
            NotShadowCaster,
            NotShadowReceiver,
            RigidBody::Fixed,
            Collider::trimesh(collider_verts, collider_indices),
            CollisionGroups::new(COLLISION_GROUP_ZONE_WATER, COLLISION_FILTER_INSPECTABLE),
        ))
        .id()
}

fn spawn_object(
    commands: &mut Commands,
    asset_server: &AssetServer,
    render_assets: &mut ZoneRenderAssets,
    vfs_resource: &VfsResource,
    effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
    particle_materials: &mut Assets<ParticleMaterial>,
    object_materials: &mut Assets<ObjectMaterial>,
    specular_texture: &SpecularTexture,
    zsc: &ZscFile,
    lightmap_path: &Path,
    lit_object: Option<&LitObject>,
    object_instance: &IfoObject,
    ifo_object_id: usize,
    zsc_object_id: usize,
    object_type: fn(ZoneObjectId) -> ZoneObject,
    part_object_type: fn(ZoneObjectPart) -> ZoneObject,
    collision_group: bevy_rapier3d::prelude::Group,
) -> Entity {
    let object = &zsc.objects[zsc_object_id];
    let object_transform = Transform::default()
        .with_translation(
            Vec3::new(
                object_instance.position.x,
                object_instance.position.z,
                -object_instance.position.y,
            ) / 100.0
                + Vec3::new(5200.0, 0.0, -5200.0),
        )
        .with_rotation(Quat::from_xyzw(
            object_instance.rotation.x,
            object_instance.rotation.z,
            -object_instance.rotation.y,
            object_instance.rotation.w,
        ))
        .with_scale(Vec3::new(
            object_instance.scale.x,
            object_instance.scale.z,
            object_instance.scale.y,
        ));

    let mut material_cache: Vec<Option<Handle<ObjectMaterial>>> = vec![None; zsc.materials.len()];
    let mut mesh_cache: Vec<Option<Handle<Mesh>>> = vec![None; zsc.meshes.len()];

    let mut part_entities: ArrayVec<Entity, 256> = ArrayVec::new();
    let mut object_entity_commands = commands.spawn((
        object_type(ZoneObjectId {
            ifo_object_id,
            zsc_object_id,
        }),
        object_transform,
        GlobalTransform::default(),
        Visibility::default(),
        ComputedVisibility::default(),
        RigidBody::Fixed,
    ));

    let object_entity = object_entity_commands.id();

    object_entity_commands.with_children(|object_commands| {
        for (part_index, object_part) in object.parts.iter().enumerate() {
            let part_transform = Transform::default()
                .with_translation(
                    Vec3::new(
                        object_part.position.x,
                        object_part.position.z,
                        -object_part.position.y,
                    ) / 100.0,
                )
                .with_rotation(Quat::from_xyzw(
                    object_part.rotation.x,
                    object_part.rotation.z,
                    -object_part.rotation.y,
                    object_part.rotation.w,
                ))
                .with_scale(Vec3::new(
                    object_part.scale.x,
                    object_part.scale.z,
                    object_part.scale.y,
                ));

            let mesh_id = object_part.mesh_id as usize;
            let mesh = mesh_cache[mesh_id].clone().unwrap_or_else(|| {
                let handle = asset_server.load(zsc.meshes[mesh_id].path());
                mesh_cache.insert(mesh_id, Some(handle.clone()));
                handle
            });
            render_assets.object_meshes.insert(mesh.clone());
            let lit_part = lit_object.and_then(|lit_object| {
                for part in lit_object.parts.iter() {
                    if part_index == part.object_part_index as usize {
                        return Some(part);
                    }
                }

                lit_object.parts.get(part_index)
            });
            let lightmap_texture =
                lit_part.map(|lit_part| asset_server.load(lightmap_path.join(&lit_part.filename)));
            let (lightmap_uv_offset, lightmap_uv_scale) = lit_part
                .map(|lit_part| {
                    let scale = 1.0 / lit_part.parts_per_row as f32;
                    (
                        Vec2::new(
                            (lit_part.part_index % lit_part.parts_per_row) as f32,
                            (lit_part.part_index / lit_part.parts_per_row) as f32,
                        ),
                        scale,
                    )
                })
                .unwrap_or((Vec2::new(0.0, 0.0), 1.0));

            let material_id = object_part.material_id as usize;
            let material = material_cache[material_id].clone().unwrap_or_else(|| {
                let zsc_material = &zsc.materials[material_id];
                let handle = object_materials.add(ObjectMaterial {
                    base_texture: Some(asset_server.load(zsc_material.path.path())),
                    lightmap_texture,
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
                        Some(specular_texture.image.clone())
                    } else {
                        None
                    },
                    blend: zsc_material.blend_mode.into(),
                    glow: zsc_material.glow.map(|x| x.into()),
                    skinned: zsc_material.is_skin,
                    lightmap_uv_offset,
                    lightmap_uv_scale,
                    opacity: 1.0,
                });

                render_assets.render_only.push(handle.clone_untyped());
                material_cache.insert(material_id, Some(handle.clone()));
                handle
            });

            let mut collision_filter = COLLISION_FILTER_INSPECTABLE;

            if object_part.collision_shape.is_some() {
                if collision_group != COLLISION_GROUP_ZONE_EVENT_OBJECT
                    && collision_group != COLLISION_GROUP_ZONE_WARP_OBJECT
                    && !object_part
                        .collision_flags
                        .contains(ZscCollisionFlags::HEIGHT_ONLY)
                {
                    collision_filter |= COLLISION_FILTER_COLLIDABLE | COLLISION_GROUP_PHYSICS_TOY;
                }

                if collision_group != COLLISION_GROUP_ZONE_WARP_OBJECT {
                    if !object_part
                        .collision_flags
                        .contains(ZscCollisionFlags::NOT_PICKABLE)
                    {
                        collision_filter |= COLLISION_FILTER_CLICKABLE;
                    }

                    if !object_part
                        .collision_flags
                        .contains(ZscCollisionFlags::NOT_MOVEABLE)
                    {
                        collision_filter |= COLLISION_FILTER_MOVEABLE;
                    }
                }
            }

            let mut part_commands = object_commands.spawn((
                part_object_type(ZoneObjectPart {
                    ifo_object_id,
                    zsc_object_id,
                    zsc_part_id: part_index,
                    mesh_path: zsc.meshes[mesh_id].path().to_string_lossy().into(),
                    // collision_shape.is_none(): cannot be hit with any raycast
                    // collision_shape.is_some(): can be hit with forward raycast
                    collision_shape: (&object_part.collision_shape).into(),
                    // collision_not_moveable: does not hit downwards ray cast, but can hit forwards ray cast
                    collision_not_moveable: object_part
                        .collision_flags
                        .contains(ZscCollisionFlags::NOT_MOVEABLE),
                    // collision_not_pickable: can not be clicked on with mouse
                    collision_not_pickable: object_part
                        .collision_flags
                        .contains(ZscCollisionFlags::NOT_PICKABLE),
                    // collision_height_only: ?
                    collision_height_only: object_part
                        .collision_flags
                        .contains(ZscCollisionFlags::HEIGHT_ONLY),
                    // collision_no_camera: does not collide with camera
                    collision_no_camera: object_part
                        .collision_flags
                        .contains(ZscCollisionFlags::NOT_CAMERA_COLLISION),
                }),
                mesh.clone(),
                material,
                part_transform,
                GlobalTransform::default(),
                Visibility::default(),
                ComputedVisibility::default(),
                NotShadowCaster,
                ColliderParent::new(object_entity),
                AsyncCollider(ComputedColliderShape::TriMesh),
                CollisionGroups::new(collision_group, collision_filter),
            ));

            let active_motion = object_part.animation_path.as_ref().map(|animation_path| {
                TransformAnimation::repeat(asset_server.load(animation_path.path()), None)
            });
            if let Some(active_motion) = active_motion {
                part_commands.insert(active_motion);
            }

            part_entities.push(part_commands.id());
        }
    });

    for object_effect in object.effects.iter() {
        let effect_transform = Transform::default()
            .with_translation(
                Vec3::new(
                    object_effect.position.x,
                    object_effect.position.z,
                    -object_effect.position.y,
                ) / 100.0,
            )
            .with_rotation(Quat::from_xyzw(
                object_effect.rotation.x,
                object_effect.rotation.z,
                -object_effect.rotation.y,
                object_effect.rotation.w,
            ))
            .with_scale(Vec3::new(
                object_effect.scale.x,
                object_effect.scale.z,
                object_effect.scale.y,
            ));

        if let Some(effect_path) = zsc.effects.get(object_effect.effect_id as usize) {
            if let Some(effect_entity) = spawn_effect(
                &vfs_resource.vfs,
                commands,
                asset_server,
                particle_materials,
                effect_mesh_materials,
                effect_path.into(),
                false,
                None,
            ) {
                if let Some(parent_part_entity) = object_effect
                    .parent
                    .and_then(|parent_part_index| part_entities.get(parent_part_index as usize))
                {
                    commands
                        .entity(*parent_part_entity)
                        .add_child(effect_entity);
                } else {
                    commands.entity(object_entity).add_child(effect_entity);
                }

                commands.entity(effect_entity).insert(effect_transform);

                if matches!(object_effect.effect_type, ZscEffectType::DayNight) {
                    commands.entity(effect_entity).insert(NightTimeEffect);
                }
            }
        }
    }

    object_entity
}

fn spawn_animated_object(
    commands: &mut Commands,
    asset_server: &AssetServer,
    effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
    stb_morph_object: &StbFile,
    object_instance: &IfoObject,
) -> Entity {
    let object_id = object_instance.object_id as usize;
    let mesh_path = stb_morph_object.get(object_id, 1);
    let motion_path = stb_morph_object.get(object_id, 2);
    let texture_path = stb_morph_object.get(object_id, 3);

    let alpha_enabled = stb_morph_object.get_int(object_id, 4) != 0;
    let two_sided = stb_morph_object.get_int(object_id, 5) != 0;
    let alpha_test_enabled = stb_morph_object.get_int(object_id, 6) != 0;
    let z_test_enabled = stb_morph_object.get_int(object_id, 7) != 0;
    let z_write_enabled = stb_morph_object.get_int(object_id, 8) != 0;

    let src_blend_factor = stb_morph_object.get_int(object_id, 9) as u32;
    let dst_blend_factor = stb_morph_object.get_int(object_id, 10) as u32;
    let blend_op = stb_morph_object.get_int(object_id, 11) as u32;

    let object_transform = Transform::default()
        .with_translation(
            Vec3::new(
                object_instance.position.x,
                object_instance.position.z,
                -object_instance.position.y,
            ) / 100.0
                + Vec3::new(5200.0, 0.0, -5200.0),
        )
        .with_rotation(Quat::from_xyzw(
            object_instance.rotation.x,
            object_instance.rotation.z,
            -object_instance.rotation.y,
            object_instance.rotation.w,
        ))
        .with_scale(Vec3::new(
            object_instance.scale.x,
            object_instance.scale.z,
            object_instance.scale.y,
        ));

    let mesh = asset_server.load::<Mesh, _>(mesh_path);
    let material = effect_mesh_materials.add(EffectMeshMaterial {
        base_texture: Some(asset_server.load(texture_path)),
        alpha_enabled,
        alpha_test: alpha_test_enabled,
        two_sided,
        z_test_enabled,
        z_write_enabled,
        src_blend_factor: decode_blend_factor(src_blend_factor),
        dst_blend_factor: decode_blend_factor(dst_blend_factor),
        blend_op: decode_blend_op(blend_op),
        animation_texture: Some(
            asset_server.load(ZmoTextureAssetLoader::convert_path_texture(motion_path)),
        ),
    });

    commands
        .spawn((
            ZoneObject::AnimatedObject(ZoneObjectAnimatedObject {
                mesh_path: mesh_path.to_string(),
                motion_path: motion_path.to_string(),
                texture_path: texture_path.to_string(),
            }),
            mesh,
            material,
            EffectMeshAnimationRenderState::default(),
            MeshAnimation::repeat(
                asset_server.load(ZmoTextureAssetLoader::convert_path(motion_path)),
                None,
            ),
            object_transform,
            NoFrustumCulling, // AABB culling is broken for mesh animations
            NotShadowCaster,
            GlobalTransform::default(),
            Visibility::default(),
            ComputedVisibility::default(),
            AsyncCollider(ComputedColliderShape::TriMesh),
            CollisionGroups::new(COLLISION_GROUP_ZONE_OBJECT, COLLISION_FILTER_INSPECTABLE),
        ))
        .id()
}

fn spawn_effect_object(
    commands: &mut Commands,
    asset_server: &AssetServer,
    vfs_resource: &VfsResource,
    effect_mesh_materials: &mut Assets<EffectMeshMaterial>,
    particle_materials: &mut Assets<ParticleMaterial>,
    effect_object: &IfoEffectObject,
    ifo_object_id: usize,
) -> Entity {
    let object = &effect_object.object;
    let object_transform = Transform::default()
        .with_translation(
            Vec3::new(object.position.x, object.position.z, -object.position.y) / 100.0
                + Vec3::new(5200.0, 0.0, -5200.0),
        )
        .with_rotation(Quat::from_xyzw(
            object.rotation.x,
            object.rotation.z,
            -object.rotation.y,
            object.rotation.w,
        ))
        .with_scale(Vec3::new(object.scale.x, object.scale.z, object.scale.y));

    let effect_object_entity = commands
        .spawn((
            ZoneObject::EffectObject {
                ifo_object_id,
                effect_path: effect_object
                    .effect_path
                    .path()
                    .to_string_lossy()
                    .to_string(),
            },
            object_transform,
            GlobalTransform::from(object_transform),
            Visibility::default(),
            ComputedVisibility::default(),
        ))
        .id();

    spawn_effect(
        &vfs_resource.vfs,
        commands,
        asset_server,
        particle_materials,
        effect_mesh_materials,
        (&effect_object.effect_path).into(),
        false,
        Some(effect_object_entity),
    );

    effect_object_entity
}

fn spawn_sound_object(
    commands: &mut Commands,
    asset_server: &AssetServer,
    sound_object: &IfoSoundObject,
    ifo_object_id: usize,
) -> Entity {
    let object = &sound_object.object;
    let object_transform = Transform::default()
        .with_translation(
            Vec3::new(object.position.x, object.position.z, -object.position.y) / 100.0
                + Vec3::new(5200.0, 0.0, -5200.0),
        )
        .with_rotation(Quat::from_xyzw(
            object.rotation.x,
            object.rotation.z,
            -object.rotation.y,
            object.rotation.w,
        ))
        .with_scale(Vec3::new(object.scale.x, object.scale.z, object.scale.y));

    let effect_object_entity = commands
        .spawn((
            ZoneObject::SoundObject {
                ifo_object_id,
                sound_path: sound_object.sound_path.path().to_string_lossy().to_string(),
            },
            SpatialSound::new_repeating(asset_server.load(sound_object.sound_path.path())),
            SoundRadius::new(sound_object.range as f32 / 10.0),
            object_transform,
            GlobalTransform::from(object_transform),
            Visibility::default(),
            ComputedVisibility::default(),
        ))
        .id();

    effect_object_entity
}
