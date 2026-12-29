//! Local dressing room, based on the web Character Preview and itempreview rules.

use bevy::{
    core_pipeline::{
        clear_color::ClearColorConfig,
        core_3d::{AlphaMask3d, Camera3d, Opaque3d, Transparent3d, CORE_3D},
        tonemapping::{DebandDither, Tonemapping},
    },
    ecs::system::SystemParam,
    pbr::{
        queue_material_meshes, AlphaMode, Cascades, ClusterConfig, DrawMaterial, DrawPrepass,
        Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin, NotShadowCaster,
        SimulationLightSystems,
    },
    prelude::{
        in_state, App, AssetServer, Assets, BuildChildren, Camera, Children, Color, Commands,
        Component, DespawnRecursiveExt, DirectionalLight, Entity, Event, EventReader, EventWriter,
        Events, GlobalTransform, Handle, HandleUntyped, Image, IntoSystemConfigs, Mesh, Name,
        OnExit, Parent, PostUpdate, Query, Res, ResMut, Resource, Shader, SpatialBundle, Time,
        Transform, Update, Vec3, Vec4, With, World,
    },
    reflect::{TypePath, TypeUuid},
    render::{
        camera::{CameraRenderGraph, PerspectiveProjection, Projection, RenderTarget},
        mesh::{
            skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
            Indices, MeshVertexBufferLayout,
        },
        primitives::{Aabb, Frustum},
        render_phase::RenderPhase,
        render_resource::{
            AsBindGroup, CompareFunction, Extent3d, RenderPipelineDescriptor, ShaderRef,
            SpecializedMeshPipelineError, TextureDimension, TextureFormat, TextureUsages,
        },
        texture::ImageSampler,
        view::{ColorGrading, NoFrustumCulling, RenderLayers, VisibleEntities},
        Extract, ExtractSchedule, Render, RenderApp, RenderSet,
    },
    transform::TransformSystem,
    window::{PrimaryWindow, Window},
};
use bevy_egui::{egui, EguiContext, EguiUserTextures};
use rose_data::{
    CharacterMotionAction, EquipmentIndex, EquipmentItem, Item, ItemDatabase, ItemReference,
    ItemType, RideDatabase, VehicleMotionAction, VehiclePartIndex, VehicleType,
};
use rose_file_readers::StbFile;
use rose_game_common::components::{CharacterInfo, Costume, Equipment};

use crate::{
    animation::{AnimatedAccessory, SkeletalAnimation, ZmoAsset},
    components::{Effect, PlayerCharacter},
    events::ChatboxEvent,
    model_loader::{ModelLoader, MountAppearanceCatalog, PAT_PARTS},
    render::{EffectMeshMaterial, ObjectMaterial, ParticleMaterial, RefinedPart, TrailEffect},
    resources::{
        AppState, GameConnection, GameData, UiResources, UiSprite, UiSpriteSheetType, VfsResource,
    },
    ui::{
        rose_style::{button, panel},
        ui_inventory_system,
    },
    zms_asset_loader::ZmsMaterialNumFaces,
    Config, UiSystemSets,
};

#[cfg(feature = "rmlui")]
mod rml;

const LAYER: RenderLayers = RenderLayers::layer(31);
const WIDTH: u32 = 384;
const HEIGHT: u32 = 512;
const FOV: f32 = std::f32::consts::FRAC_PI_6;
const WINDOW_ID: &str = "rosebrowser_character_preview";
const RIDE_UNAVAILABLE: &str =
    "This ride's native model or rig is unavailable. Showing your character on foot.";
const DRIVE_HIDDEN: [EquipmentIndex; 3] = [
    EquipmentIndex::Back,
    EquipmentIndex::Weapon,
    EquipmentIndex::SubWeapon,
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PreviewSource {
    Inventory,
    Mall,
}

#[derive(Event)]
pub enum CharacterPreviewEvent {
    Open,
    TryOn(Item, PreviewSource),
    MallClosed,
}

#[derive(SystemParam)]
pub struct PreviewRequests<'w> {
    events: EventWriter<'w, CharacterPreviewEvent>,
    mounts: Option<Res<'w, MountAppearanceCatalog>>,
}

impl PreviewRequests<'_> {
    pub(crate) fn send(&mut self, event: CharacterPreviewEvent) {
        self.events.send(event);
    }

    pub(crate) fn can_preview(&self, item: &Item, items: &ItemDatabase) -> bool {
        target(item, items, self.mounts.as_deref()).is_some()
    }
}

pub(crate) fn preview_gesture(response: &egui::Response) -> bool {
    // Use the modifiers at pointer-down, not those at release or menu time.
    response.enabled()
        && response.hovered()
        && response.ctx.input(|input| {
            input.events.iter().any(|event| {
                matches!(event, egui::Event::PointerButton {
            button: egui::PointerButton::Secondary, pressed: true, modifiers, ..
        } if modifiers.shift)
            })
        })
}

#[derive(Clone, Copy)]
enum Target {
    Equipment(EquipmentIndex),
    Pat(VehiclePartIndex),
    Mount,
}

fn target(
    item: &Item,
    items: &ItemDatabase,
    mounts: Option<&MountAppearanceCatalog>,
) -> Option<Target> {
    let reference = item.get_item_reference();
    if reference.item_number == 0 {
        return None;
    }
    match (reference.item_type, item) {
        (ItemType::Vehicle, Item::Equipment(_)) => Some(Target::Pat(
            items.get_vehicle_item(reference.item_number)?.vehicle_part,
        )),
        (ItemType::Consumable, _)
            if mounts.is_some_and(|mounts| mounts.contains(reference.item_number)) =>
        {
            Some(Target::Mount)
        }
        (_, Item::Equipment(_)) => {
            items.get_base_item(reference)?;
            EquipmentIndex::try_from(reference.item_type)
                .ok()
                .map(Target::Equipment)
        }
        _ => None,
    }
}

#[derive(Default, Resource)]
struct RideCatalog {
    rides: RideDatabase,
    // Native item data normalizes cart/gear variants. Preserve LIST_PAT col 16
    // for the web's same-family matching when the local table is available.
    families: Vec<Option<u32>>,
}

impl RideCatalog {
    fn load(app: &App) -> Self {
        let rides = app
            .world
            .get_resource::<Config>()
            .and_then(|config| {
                let assets = config.filesystem.shared_assets();
                match assets.read_json("rides.json") {
                    Ok(rides) => Some(rides),
                    Err(error) => {
                        log::warn!("Character Preview: could not load rides: {error:#}");
                        None
                    }
                }
            })
            .unwrap_or_default();
        let families = app
            .world
            .get_resource::<VfsResource>()
            .and_then(|vfs| {
                vfs.vfs
                    .read_file::<StbFile, _>("3DDATA/STB/LIST_PAT.STB")
                    .ok()
            })
            .map(|table| {
                (0..table.rows())
                    .map(|row| {
                        table
                            .try_get_int(row, 16)
                            .and_then(|value| u32::try_from(value).ok())
                            .filter(|&value| value != 0)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self { rides, families }
    }

    fn parts(
        &self,
        items: &ItemDatabase,
        item: usize,
        slot: VehiclePartIndex,
        current: [usize; 4],
        worn: [usize; 4],
    ) -> [usize; 4] {
        select_pat_parts(
            item,
            slot,
            current,
            worn,
            self.rides.rides.iter().map(|ride| ride.parts.as_slice()),
            items
                .iter_items(ItemType::Vehicle)
                .map(|reference| reference.item_number),
            |number| {
                let part = items.get_vehicle_item(number)?;
                let family = self
                    .families
                    .get(number)
                    .copied()
                    .flatten()
                    .or(part.ride_type);
                Some((part.vehicle_part, (part.vehicle_type, family)))
            },
        )
    }
}

fn select_pat_parts<'a>(
    item: usize,
    slot: VehiclePartIndex,
    current: [usize; 4],
    worn: [usize; 4],
    rides: impl Iterator<Item = &'a [usize]>,
    available: impl Iterator<Item = usize>,
    part_info: impl Fn(usize) -> Option<(VehiclePartIndex, (VehicleType, Option<u32>))>,
) -> [usize; 4] {
    let mut parts = [0; 4];
    let mut rides = rides.filter(|ride| ride.contains(&item));
    if let Some(first) = rides.next() {
        let ride = if first.contains(&current[0]) {
            first
        } else {
            rides
                .find(|ride| current[0] != 0 && ride.contains(&current[0]))
                .unwrap_or(first)
        };
        for &number in ride {
            if let Some((slot, _)) = part_info(number) {
                parts[slot as usize] = number;
            }
        }
    } else if let Some((_, family)) = part_info(item) {
        let matches =
            |number| number != 0 && part_info(number).is_some_and(|(_, kind)| kind == family);
        if let Some(base) = [current, worn]
            .into_iter()
            .find(|set| set.iter().any(|&number| matches(number)))
        {
            parts = base.map(|number| if matches(number) { number } else { 0 });
        } else {
            for number in available.filter(|&number| number != 0) {
                if let Some((slot, kind)) = part_info(number) {
                    let part = &mut parts[slot as usize];
                    if kind == family && (*part == 0 || number < *part) {
                        *part = number;
                    }
                }
            }
        }
    }
    parts[slot as usize] = item;
    parts
}

#[derive(Clone, Copy)]
enum Ride {
    Pat {
        item: ItemReference,
        parts: [usize; 4],
    },
    Mount(ItemReference),
}

impl Ride {
    fn item(self) -> ItemReference {
        match self {
            Self::Pat { item, .. } | Self::Mount(item) => item,
        }
    }
}

struct Look {
    info: CharacterInfo,
    original: Equipment,
    equipment: Equipment,
    ride: Option<Ride>,
}

impl Look {
    fn snapshot(
        loader: &ModelLoader,
        info: &CharacterInfo,
        equipment: &Equipment,
        costume: Option<&Costume>,
    ) -> Self {
        Self::from_visual(
            info.clone(),
            loader
                .visual_equipment(info.gender, equipment, costume)
                .into_owned(),
        )
    }

    fn from_visual(info: CharacterInfo, original: Equipment) -> Self {
        Self {
            info,
            equipment: original.clone(),
            original,
            ride: None,
        }
    }

    fn try_equipment(
        &mut self,
        slot: EquipmentIndex,
        item: EquipmentItem,
        two_handed: impl Fn(ItemReference) -> bool,
    ) {
        match slot {
            EquipmentIndex::Weapon if two_handed(item.item) => {
                self.equipment.equipped_items[EquipmentIndex::SubWeapon] = None
            }
            EquipmentIndex::SubWeapon
                if self
                    .equipment
                    .get_equipment_item(EquipmentIndex::Weapon)
                    .is_some_and(|weapon| two_handed(weapon.item)) =>
            {
                self.equipment.equipped_items[EquipmentIndex::Weapon] = None;
            }
            _ => {}
        }
        self.equipment.equipped_items[slot] = Some(item);
        if matches!(self.ride, Some(Ride::Pat { .. })) && DRIVE_HIDDEN.contains(&slot) {
            self.ride = None;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Gear(EquipmentIndex),
    Ride,
}

const SLOTS: [(Slot, &str, &str); 9] = [
    (Slot::Gear(EquipmentIndex::Head), "Head", "head"),
    (Slot::Gear(EquipmentIndex::Face), "Face", "face"),
    (Slot::Gear(EquipmentIndex::Body), "Body", "body"),
    (Slot::Gear(EquipmentIndex::Hands), "Hands", "hands"),
    (Slot::Gear(EquipmentIndex::Feet), "Feet", "feet"),
    (Slot::Gear(EquipmentIndex::Back), "Back", "back"),
    (Slot::Gear(EquipmentIndex::Weapon), "Weapon", "weapon"),
    (Slot::Gear(EquipmentIndex::SubWeapon), "Offhand", "offhand"),
    (Slot::Ride, "Ride", "ride"),
];

struct SlotLook {
    item: Option<ItemReference>,
    edited: bool,
    muted: bool,
}

impl SlotLook {
    fn content(&self, items: &ItemDatabase, resources: &UiResources) -> (String, Option<UiSprite>) {
        let data = self.item.and_then(|item| items.get_base_item(item));
        let name = data
            .map(|data| data.name.as_str())
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .or_else(|| self.item.map(|item| format!("#{}", item.item_number)))
            .unwrap_or_else(|| "—".to_owned());
        let sprite = data.and_then(|data| {
            resources.get_sprite_by_index(UiSpriteSheetType::Item, data.icon_index as usize)
        });
        (name, sprite)
    }
}

#[derive(Resource, Default)]
pub(super) struct PreviewState(Option<Session>);

impl PreviewState {
    pub(super) fn open_for(&self, player: Entity) -> bool {
        self.0
            .as_ref()
            .is_some_and(|session| session.owner == player)
    }
}

struct Session {
    owner: Entity,
    source: PreviewSource,
    look: Look,
    viewport: Viewport,
    mannequin: Option<Entity>,
    ride_unavailable: bool,
    orbit: Orbit,
    framing: Bounds,
    reframe_seconds: f32,
    #[cfg(feature = "rmlui")]
    rml_input: rml::Input,
}

// Camera3d is added only in the render world. Gameplay uses With<Camera3d>
// (including several singleton queries) to find its one world camera.
#[derive(Component)]
struct PreviewCamera;

struct Viewport {
    camera: Entity,
    image: Handle<Image>,
    texture_id: egui::TextureId,
}

impl Viewport {
    fn spawn(
        commands: &mut Commands,
        images: &mut Assets<Image>,
        textures: &mut EguiUserTextures,
    ) -> Self {
        let mut target = Image::new_fill(
            Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[0, 0, 0, 255],
            TextureFormat::Bgra8UnormSrgb,
        );
        target.texture_descriptor.label = Some("Character Preview target");
        target.texture_descriptor.usage = TextureUsages::RENDER_ATTACHMENT
            | TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_DST;
        target.sampler_descriptor = ImageSampler::linear();
        let image = images.add(target);
        let texture_id = textures.add_image(image.clone());
        let camera = commands
            .spawn((
                Name::new("Character Preview camera"),
                PreviewCamera,
                Camera {
                    target: RenderTarget::Image(image.clone()),
                    order: -1,
                    ..Default::default()
                },
                CameraRenderGraph::new(CORE_3D),
                Projection::Perspective(PerspectiveProjection {
                    fov: FOV,
                    near: 0.05,
                    far: 100.0,
                    ..Default::default()
                }),
                Tonemapping::None,
                DebandDither::Disabled,
                ColorGrading::default(),
                VisibleEntities::default(),
                Frustum::default(),
                Orbit::default().transform(Bounds::default()),
                GlobalTransform::default(),
                ClusterConfig::None,
                LAYER,
            ))
            .id();
        Self {
            camera,
            image,
            texture_id,
        }
    }

    fn despawn(
        self,
        commands: &mut Commands,
        images: &mut Assets<Image>,
        textures: &mut EguiUserTextures,
    ) {
        commands.entity(self.camera).despawn();
        textures.remove_image(&self.image);
        images.remove(self.image.id());
    }
}

fn close_preview(
    state: &mut PreviewState,
    commands: &mut Commands,
    images: &mut Assets<Image>,
    textures: &mut EguiUserTextures,
) {
    if let Some(session) = state.0.take() {
        if let Some(root) = session.mannequin {
            commands.entity(root).despawn_recursive();
        }
        session.viewport.despawn(commands, images, textures);
    }
}

fn on_exit(
    mut state: ResMut<PreviewState>,
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut textures: ResMut<EguiUserTextures>,
    mut requests: ResMut<Events<CharacterPreviewEvent>>,
    #[cfg(feature = "rmlui")] mut rml_port: Option<ResMut<crate::rmlui::RmlUiPort>>,
) {
    #[cfg(feature = "rmlui")]
    if let Some(port) = rml_port.as_deref_mut() {
        rml::hide(&mut port.character_preview);
    }
    close_preview(&mut state, &mut commands, &mut images, &mut textures);
    requests.clear();
}

#[derive(SystemParam)]
struct ModelAssets<'w> {
    loader: Res<'w, ModelLoader>,
    server: Res<'w, AssetServer>,
    objects: ResMut<'w, Assets<ObjectMaterial>>,
    particles: ResMut<'w, Assets<ParticleMaterial>>,
    effects: ResMut<'w, Assets<EffectMeshMaterial>>,
    bindposes: ResMut<'w, Assets<SkinnedMeshInverseBindposes>>,
    mounts: Option<Res<'w, MountAppearanceCatalog>>,
}

fn ui_system(
    mut commands: Commands,
    mut window: Query<(&mut EguiContext, &Window), With<PrimaryWindow>>,
    mut state: ResMut<PreviewState>,
    mut requests: EventReader<CharacterPreviewEvent>,
    mut feedback: EventWriter<ChatboxEvent>,
    mut images: ResMut<Assets<Image>>,
    mut textures: ResMut<EguiUserTextures>,
    mut models: ModelAssets,
    game_data: Res<GameData>,
    ui_resources: Res<UiResources>,
    ride_catalog: Res<RideCatalog>,
    player: Query<(Entity, &CharacterInfo, &Equipment, Option<&Costume>), With<PlayerCharacter>>,
    connection: Option<Res<GameConnection>>,
    #[cfg(feature = "rmlui")] mut rml_ui: rml::Ui,
) {
    let connected = connection.is_some_and(|connection| !connection.client_message_tx.is_closed());
    let (Ok((owner, info, equipment, costume)), Ok((mut egui_context, _window)), true) =
        (player.get_single(), window.get_single_mut(), connected)
    else {
        #[cfg(feature = "rmlui")]
        rml_ui.hide();
        close_preview(&mut state, &mut commands, &mut images, &mut textures);
        requests.clear();
        return;
    };
    if state
        .0
        .as_ref()
        .is_some_and(|session| session.owner != owner)
    {
        close_preview(&mut state, &mut commands, &mut images, &mut textures);
    }
    let ctx = egui_context.get_mut();
    let items = &game_data.items;
    let snapshot = || Look::snapshot(&models.loader, info, equipment, costume);
    let mut changed = false;
    let mut raise = false;
    for request in requests.iter() {
        let (source, requested) = match request {
            CharacterPreviewEvent::Open => (PreviewSource::Inventory, None),
            CharacterPreviewEvent::MallClosed => {
                if state
                    .0
                    .as_ref()
                    .is_some_and(|session| session.source == PreviewSource::Mall)
                {
                    close_preview(&mut state, &mut commands, &mut images, &mut textures);
                    changed = false;
                }
                continue;
            }
            CharacterPreviewEvent::TryOn(item, source) => {
                let Some(target) = target(item, items, models.mounts.as_deref()) else {
                    feedback.send(ChatboxEvent::System(
                        "This item cannot be previewed on your character.".into(),
                    ));
                    continue;
                };
                let gender = state
                    .0
                    .as_ref()
                    .map_or(info.gender, |session| session.look.info.gender);
                if matches!(target, Target::Equipment(_))
                    && !models
                        .loader
                        .has_equipment_model(gender, item.get_item_reference())
                {
                    feedback.send(ChatboxEvent::System(
                        "The local model for this item is unavailable for your character.".into(),
                    ));
                    continue;
                }
                (*source, Some((item, target)))
            }
        };
        let session = state.0.get_or_insert_with(|| {
            changed = true;
            Session {
                owner,
                source,
                look: snapshot(),
                viewport: Viewport::spawn(&mut commands, &mut images, &mut textures),
                mannequin: None,
                ride_unavailable: false,
                orbit: Orbit::default(),
                framing: Bounds::default(),
                reframe_seconds: 4.0,
                #[cfg(feature = "rmlui")]
                rml_input: rml::Input::default(),
            }
        });
        if let Some((item, target)) = requested {
            match (target, item) {
                (Target::Equipment(slot), Item::Equipment(item)) => {
                    session.look.try_equipment(slot, item.clone(), |reference| {
                        items
                            .get_base_item(reference)
                            .is_some_and(|data| data.class.is_two_handed_weapon())
                    });
                }
                (Target::Pat(slot), Item::Equipment(item)) => {
                    let current = match session.look.ride {
                        Some(Ride::Pat { parts, .. }) => parts,
                        _ => [0; 4],
                    };
                    let worn = PAT_PARTS.map(|slot| {
                        equipment
                            .get_vehicle_item(slot)
                            .map_or(0, |item| item.item.item_number)
                    });
                    session.look.ride = Some(Ride::Pat {
                        item: item.item,
                        parts: ride_catalog.parts(
                            items,
                            item.item.item_number,
                            slot,
                            current,
                            worn,
                        ),
                    });
                }
                (Target::Mount, _) => {
                    session.look.ride = Some(Ride::Mount(item.get_item_reference()))
                }
                _ => continue,
            }
            changed = true;
        }
        raise = true;
    }

    let Some(session) = &mut state.0 else {
        #[cfg(feature = "rmlui")]
        rml_ui.hide();
        return;
    };
    #[cfg(feature = "rmlui")]
    if let Some((panel, enabled)) = rml_ui.panel(ctx, _window) {
        let action = session.rml_input.update(
            ctx,
            panel,
            &mut session.orbit,
            session.viewport.camera,
            enabled && !changed,
        );
        match action {
            Some(rml::Action::Close) => {
                rml::hide(panel);
                close_preview(&mut state, &mut commands, &mut images, &mut textures);
                return;
            }
            Some(rml::Action::Reset) => {
                session.reset(snapshot());
                changed = true;
            }
            Some(rml::Action::TakeOff(slot)) => changed |= session.take_off(slot),
            None => {}
        }
        if changed {
            session.rebuild(&mut commands, &mut models);
        }
        rml::present(panel, session, items, &ui_resources, raise);
        return;
    }
    #[cfg(feature = "rmlui")]
    {
        session.rml_input = rml::Input::default();
    }

    let id = egui::Id::new(WINDOW_ID);
    if raise {
        ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, id));
    }
    let mut open = true;
    egui::Window::new("Character Preview")
        .id(id)
        .frame(panel())
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            session.show(ui, items, &ui_resources, &mut changed);
            if ui.add(button("Reset")).clicked() {
                session.reset(snapshot());
                changed = true;
            }
        });
    if !open {
        close_preview(&mut state, &mut commands, &mut images, &mut textures);
    } else if changed {
        session.rebuild(&mut commands, &mut models);
    }
}

impl Session {
    fn slot(&self, slot: Slot) -> SlotLook {
        match slot {
            Slot::Gear(index) => {
                let piece = self.look.equipment.get_equipment_item(index);
                SlotLook {
                    item: piece.map(|piece| piece.item),
                    edited: piece != self.look.original.get_equipment_item(index),
                    muted: !self.ride_unavailable
                        && matches!(self.look.ride, Some(Ride::Pat { .. }))
                        && DRIVE_HIDDEN.contains(&index),
                }
            }
            Slot::Ride => SlotLook {
                item: self.look.ride.map(Ride::item),
                edited: self.look.ride.is_some(),
                muted: self.ride_unavailable,
            },
        }
    }

    fn take_off(&mut self, slot: Slot) -> bool {
        match slot {
            Slot::Gear(index) => self.look.equipment.equipped_items[index].take().is_some(),
            Slot::Ride => self.look.ride.take().is_some(),
        }
    }

    fn reset(&mut self, look: Look) {
        self.look = look;
        self.orbit = Orbit::default();
    }

    fn show(
        &mut self,
        ui: &mut egui::Ui,
        items: &ItemDatabase,
        resources: &UiResources,
        changed: &mut bool,
    ) {
        ui.horizontal_top(|ui| {
            let size = egui::vec2(210.0, 210.0 * HEIGHT as f32 / WIDTH as f32);
            let view = ui.add(
                egui::Image::new(self.viewport.texture_id, size)
                    .sense(egui::Sense::click_and_drag()),
            );
            if view.double_clicked() {
                self.orbit = Orbit::default();
            }
            if view.dragged_by(egui::PointerButton::Primary) {
                self.orbit.turn(view.drag_delta());
            }
            if view.hovered() {
                ui.input(|input| self.orbit.zoom_from_input(input));
            }
            egui::Grid::new("preview_slots").show(ui, |ui| {
                for (slot, label, _) in SLOTS {
                    if slot_row(ui, items, resources, label, self.slot(slot)) {
                        *changed |= self.take_off(slot);
                    }
                }
            });
        });
        ui.weak("Drag to turn · Wheel to zoom · Double-click to reset the view");
        if self.ride_unavailable {
            ui.label(RIDE_UNAVAILABLE);
        }
    }

    fn rebuild(&mut self, commands: &mut Commands, assets: &mut ModelAssets) {
        if let Some(root) = self.mannequin.take() {
            commands.entity(root).despawn_recursive();
        }
        let root = commands
            .spawn((
                Name::new("Character Preview mannequin"),
                SpatialBundle::default(),
            ))
            .id();
        let avatar = commands.spawn(SpatialBundle::default()).id();
        let mut shown = self.look.equipment.clone();
        let gender = self.look.info.gender;
        let mut rider_motion = None;
        self.ride_unavailable = false;
        commands.entity(root).add_child(avatar);
        if let Some(ride) = self.look.ride {
            let transport = commands.spawn(SpatialBundle::default()).id();
            commands.entity(root).add_child(transport);
            match ride {
                Ride::Pat { parts, .. } => {
                    for (slot, number) in PAT_PARTS.into_iter().zip(parts) {
                        shown.equipped_vehicle[slot] =
                            EquipmentItem::new(ItemReference::vehicle(number), 0);
                    }
                    if let Some(pat) = assets.loader.spawn_vehicle_model(
                        commands,
                        &assets.server,
                        &mut assets.objects,
                        &mut assets.particles,
                        &mut assets.effects,
                        &mut assets.bindposes,
                        transport,
                        avatar,
                        &shown,
                        gender,
                    ) {
                        let stop = VehicleMotionAction::Stop;
                        commands
                            .entity(pat.model.driver_dummy_entity)
                            .add_child(avatar);
                        commands.entity(transport).insert(PreviewRig::new(
                            pat.skin,
                            pat.model.vehicle_action_motions[stop].clone(),
                        ));
                        rider_motion = Some(pat.model.character_action_motions[stop].clone());
                        for slot in DRIVE_HIDDEN {
                            shown.equipped_items[slot] = None;
                        }
                    }
                }
                Ride::Mount(item) => {
                    if let Some(catalog) = assets.mounts.as_deref() {
                        match assets.loader.spawn_mount_model(
                            commands,
                            &assets.server,
                            &mut assets.objects,
                            &mut assets.particles,
                            &mut assets.effects,
                            &mut assets.bindposes,
                            transport,
                            catalog,
                            item.item_number,
                            gender,
                        ) {
                            Ok(mount) => {
                                commands.entity(transport).insert((
                                    Transform::from_scale(Vec3::splat(mount.scale)),
                                    PreviewRig::new(mount.skin, mount.motions[0].clone()),
                                ));
                                commands.entity(root).insert(MountSeat {
                                    avatar,
                                    bone: mount.seat_bone,
                                    offset: mount.seat_offset,
                                });
                                rider_motion = Some(mount.rider_motion);
                            }
                            Err(error) => log::debug!(
                                "Character Preview mount {}: {error:#}",
                                item.item_number
                            ),
                        }
                    }
                }
            }
            if rider_motion.is_none() {
                commands.entity(transport).despawn_recursive();
                self.ride_unavailable = true;
            }
        }
        let (model, skin, _) = assets.loader.spawn_character_model(
            commands,
            &assets.server,
            &mut assets.objects,
            &mut assets.particles,
            &mut assets.effects,
            &mut assets.bindposes,
            avatar,
            &self.look.info,
            &shown,
            None,
        );
        let motion = rider_motion
            .unwrap_or_else(|| model.action_motions[CharacterMotionAction::Stop1].clone());
        commands
            .entity(avatar)
            .insert(PreviewRig::new(skin, motion));
        // Finish the hierarchy in the same deferred flush, before animation,
        // visibility or any of the game's effect systems can see it.
        commands.add(move |world: &mut World| isolate_mannequin(world, root));
        self.mannequin = Some(root);
        self.reframe_seconds = 4.0;
    }
}

fn slot_row(
    ui: &mut egui::Ui,
    items: &ItemDatabase,
    resources: &UiResources,
    label: &str,
    slot: SlotLook,
) -> bool {
    ui.label(label);
    ui.horizontal(|ui| {
        let (name, sprite) = slot.content(items, resources);
        if let Some(sprite) = sprite {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
            sprite.draw_stretched(ui, rect);
        }
        let text = egui::RichText::new(name);
        let text = if slot.muted || slot.item.is_none() {
            text.weak()
        } else if slot.edited {
            text.strong()
        } else {
            text
        };
        ui.label(text);
    });
    let remove = ui
        .add_enabled(slot.item.is_some(), egui::Button::new("×"))
        .on_hover_text("Take off in preview")
        .clicked();
    ui.end_row();
    remove
}

#[derive(Component)]
struct PreviewRig {
    joints: Vec<Entity>,
    motion: SkeletalAnimation,
}

impl PreviewRig {
    fn new(skin: SkinnedMesh, motion: Handle<ZmoAsset>) -> Self {
        Self {
            joints: skin.joints,
            motion: SkeletalAnimation::repeat(motion, None),
        }
    }
}

#[derive(Component)]
struct MountSeat {
    avatar: Entity,
    bone: Entity,
    offset: Transform,
}

fn pose_mannequin(
    mut rigs: Query<&mut PreviewRig>,
    seats: Query<(Entity, &MountSeat)>,
    mut transforms: Query<(&mut Transform, Option<&Parent>)>,
    motions: Res<Assets<ZmoAsset>>,
    time: Res<Time>,
) {
    // Sample only the preview rigs. Don't install SkeletalAnimation as a component:
    // the game animation system would emit gameplay frame events.
    for mut rig in &mut rigs {
        let PreviewRig { joints, motion } = &mut *rig;
        let Some(asset) = motions
            .get(motion.motion())
            .filter(|asset| asset.num_frames != 0)
        else {
            continue;
        };
        motion.advance(asset, &time);
        let (fraction, frame, next) = (
            motion.current_frame_fract(),
            motion.current_frame_index(),
            motion.next_frame_index(),
        );
        for (index, &joint) in joints.iter().enumerate() {
            let Ok((mut transform, _)) = transforms.get_mut(joint) else {
                continue;
            };
            if let Some(translation) = asset.sample_translation(index, fraction, frame, next) {
                transform.translation = translation;
            }
            if let Some(rotation) = asset.sample_rotation(index, fraction, frame, next) {
                transform.rotation = rotation;
            }
        }
    }
    for (root, seat) in &seats {
        let seat_origin = || {
            let (mut joint, mut point) = (seat.bone, Vec3::ZERO);
            while joint != root {
                let (local, parent) = transforms.get(joint).ok()?;
                point = local.transform_point(point);
                joint = parent?.get();
            }
            Some(point)
        };
        // A mount's bone positions the rider but doesn't rotate or scale it.
        if let Some(point) = seat_origin() {
            if let Ok((mut transform, _)) = transforms.get_mut(seat.avatar) {
                *transform = seat
                    .offset
                    .with_translation(point + seat.offset.translation);
            }
        }
    }
}

#[derive(Component)]
struct PreviewMesh(Option<Entity>);

fn isolate_mannequin(world: &mut World, root: Entity) {
    let mut stack = vec![(root, None)];
    while let Some((id, rig)) = stack.pop() {
        let Some(entity) = world.get_entity(id) else {
            continue;
        };
        // Native FX batching isn't per view. Do not let preview trails,
        // socket effects or PAT emitters enter the world effect systems.
        if entity.contains::<Effect>() || entity.contains::<TrailEffect>() {
            world.entity_mut(id).despawn_recursive();
            continue;
        }
        let rig = if entity.contains::<PreviewRig>() || entity.contains::<AnimatedAccessory>() {
            Some(id)
        } else {
            rig
        };
        if let Some(children) = entity.get::<Children>() {
            stack.extend(children.iter().map(|&child| (child, rig)));
        }
        let skinned = entity.contains::<SkinnedMesh>();
        let material = entity
            .get::<Handle<ObjectMaterial>>()
            .and_then(|handle| world.resource::<Assets<ObjectMaterial>>().get(handle))
            .map(PreviewMaterial::from);
        world.entity_mut(id).insert(LAYER);
        if let Some(material) = material {
            let material = world
                .resource_mut::<Assets<PreviewMaterial>>()
                .add(material);
            let mut mesh = world.entity_mut(id);
            // Only PreviewMaterial enters the normal preview queue. Refined
            // pieces retain the source binding for the separate glow pass.
            if !mesh.contains::<RefinedPart>() {
                mesh.remove::<Handle<ObjectMaterial>>();
            }
            mesh.insert((
                material,
                PreviewMesh(if skinned { rig } else { None }),
                NotShadowCaster,
                NoFrustumCulling,
            ));
        }
    }
}

fn show_open_eyes(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    face_groups: Res<Assets<ZmsMaterialNumFaces>>,
    mut faces: Query<(Entity, &mut Handle<Mesh>, &Handle<ZmsMaterialNumFaces>), With<PreviewMesh>>,
) {
    for (entity, mut handle, groups) in &mut faces {
        let (Some(mesh), Some(groups)) = (meshes.get(&handle), face_groups.get(groups)) else {
            continue;
        };
        // Match DrawObjectMesh's open-eye index range without altering the shared mesh.
        if let Some(&closed_faces) = groups
            .material_num_faces
            .last()
            .filter(|_| groups.material_num_faces.len() > 1)
        {
            let skip = closed_faces as usize * 3;
            let open_indices = match mesh.indices() {
                Some(Indices::U16(indices)) => indices
                    .get(skip..)
                    .map(|indices| Indices::U16(indices.to_vec())),
                Some(Indices::U32(indices)) => indices
                    .get(skip..)
                    .map(|indices| Indices::U32(indices.to_vec())),
                None => None,
            };
            if let Some(indices) = open_indices.filter(|indices| !indices.is_empty()) {
                let mut open = mesh.clone();
                open.set_indices(Some(indices));
                *handle = meshes.add(open);
            }
        }
        commands
            .entity(entity)
            .remove::<Handle<ZmsMaterialNumFaces>>();
    }
}

#[derive(Clone, Copy)]
struct Bounds {
    min: Vec3,
    max: Vec3,
}

impl Default for Bounds {
    fn default() -> Self {
        Self {
            min: Vec3::new(-0.35, 0.0, -0.35),
            max: Vec3::new(0.35, 1.8, 0.35),
        }
    }
}

impl Bounds {
    fn include(&mut self, aabb: &Aabb, transform: &GlobalTransform) {
        let affine = transform.affine();
        let center = affine.transform_point3a(aabb.center);
        let extent = affine.matrix3.x_axis.abs() * aabb.half_extents.x
            + affine.matrix3.y_axis.abs() * aabb.half_extents.y
            + affine.matrix3.z_axis.abs() * aabb.half_extents.z;
        if center.is_finite() && extent.is_finite() {
            self.min = self.min.min((center - extent).into());
            self.max = self.max.max((center + extent).into());
        }
    }
}

struct Orbit {
    yaw: f32,
    pitch: f32,
    zoom: f32,
}

impl Default for Orbit {
    fn default() -> Self {
        Self {
            yaw: -0.42,
            pitch: 0.12,
            zoom: 1.0,
        }
    }
}

impl Orbit {
    fn turn(&mut self, delta: egui::Vec2) {
        if delta.is_finite() && delta != egui::Vec2::ZERO {
            self.yaw = (self.yaw - delta.x * 0.012).rem_euclid(std::f32::consts::TAU);
            self.pitch = (self.pitch + delta.y * 0.01).clamp(-0.15, 0.75);
        }
    }

    fn zoom_from_input(&mut self, input: &egui::InputState) {
        let scale = (input.scroll_delta.y * -0.003).exp() / input.zoom_delta();
        if !scale.is_nan() {
            self.zoom = (self.zoom * scale).clamp(0.45, 1.6);
        }
    }

    fn transform(&self, bounds: Bounds) -> Transform {
        let size = (bounds.max - bounds.min) * 0.5;
        let center = (bounds.min + bounds.max) * 0.5;
        let tan = (FOV * 0.5).tan();
        let height_fit = size.y / tan;
        let width_fit = size.x.max(size.z) / (tan * WIDTH as f32 / HEIGHT as f32);
        let distance = width_fit.clamp(height_fit, height_fit * 1.3) * 1.1 * self.zoom;
        // ROSE's -Y forward becomes +Z in the native Y-up coordinate system.
        let offset = Vec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            self.yaw.cos() * self.pitch.cos(),
        );
        Transform::from_translation(center + offset * distance).looking_at(center, Vec3::Y)
    }
}

fn frame_preview(
    mut state: ResMut<PreviewState>,
    mut camera: Query<&mut Transform, With<PreviewCamera>>,
    meshes: Query<(&Aabb, &GlobalTransform, &PreviewMesh)>,
    rig_transforms: Query<&GlobalTransform>,
    time: Res<Time>,
) {
    let Some(session) = &mut state.0 else {
        return;
    };
    let Ok(mut camera) = camera.get_mut(session.viewport.camera) else {
        return;
    };
    if session.reframe_seconds > 0.0 {
        session.reframe_seconds -= time.delta_seconds();
        let mut bounds = Bounds::default();
        for (aabb, global, mesh) in &meshes {
            // Skinned mesh bounds are in bind-pose rig space, not attachment-bone space.
            let space = mesh
                .0
                .and_then(|rig| rig_transforms.get(rig).ok())
                .unwrap_or(global);
            bounds.include(aabb, space);
        }
        let smoothing = (time.delta_seconds() * 8.0).min(1.0);
        session.framing.min = session.framing.min.lerp(bounds.min, smoothing);
        session.framing.max = session.framing.max.lerp(bounds.max, smoothing);
    }
    *camera = session.orbit.transform(session.framing);
}

fn preview_has_no_shadows(
    cameras: Query<Entity, With<PreviewCamera>>,
    mut lights: Query<&mut Cascades, With<DirectionalLight>>,
) {
    for camera in &cameras {
        for mut light in &mut lights {
            // The pinned Bevy PBR code unwraps a cascade entry for every 3D view,
            // even for a material that doesn't use shadows. Only alter our entry.
            light.cascades.insert(camera, Vec::new());
        }
    }
}

fn extract_preview_view(
    mut commands: Commands,
    cameras: Extract<Query<(Entity, &Camera), With<PreviewCamera>>>,
) {
    for (entity, camera) in &cameras {
        if camera.is_active
            && camera
                .physical_viewport_size()
                .is_some_and(|size| size.x > 0 && size.y > 0)
        {
            commands.get_or_spawn(entity).insert((
                PreviewCamera,
                Camera3d {
                    clear_color: ClearColorConfig::Custom(Color::rgb_u8(14, 19, 22)),
                    ..Default::default()
                },
                RenderPhase::<Opaque3d>::default(),
                RenderPhase::<AlphaMask3d>::default(),
                RenderPhase::<Transparent3d>::default(),
            ));
        }
    }
}

fn remove_preview_queue(world: &mut World) {
    let mut cameras = world.query_filtered::<Entity, With<PreviewCamera>>();
    if let Ok(camera) = cameras.get_single(world) {
        world
            .entity_mut(camera)
            .remove::<RenderPhase<Transparent3d>>();
    }
}

fn restore_preview_queue(world: &mut World) {
    let mut cameras = world.query_filtered::<Entity, With<PreviewCamera>>();
    if let Ok(camera) = cameras.get_single(world) {
        world
            .entity_mut(camera)
            .insert(RenderPhase::<Transparent3d>::default());
    }
}

// Rose's ObjectMaterial uses a global weather/zone light uniform. Keep the
// loader's textures, alpha and mesh flags, but light this copy from the view.
#[derive(AsBindGroup, Clone, TypePath, TypeUuid)]
#[uuid = "cbe81d87-e0e6-40d6-a69d-ab58a0bccf68"]
#[bind_group_data(PreviewMaterialKey)]
struct PreviewMaterial {
    #[uniform(0)]
    surface: Vec4,
    #[texture(1)]
    #[sampler(2)]
    diffuse: Option<Handle<Image>>,
    #[texture(3)]
    #[sampler(4)]
    specular: Option<Handle<Image>>,
    mode: AlphaMode,
    key: PreviewMaterialKey,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct PreviewMaterialKey {
    two_sided: bool,
    z_test: bool,
    z_write: bool,
}

impl From<&PreviewMaterial> for PreviewMaterialKey {
    fn from(material: &PreviewMaterial) -> Self {
        material.key.clone()
    }
}

impl From<&ObjectMaterial> for PreviewMaterial {
    fn from(material: &ObjectMaterial) -> Self {
        let mode = material.alpha_mode();
        let (alpha, cutoff) = match mode {
            AlphaMode::Blend => (material.alpha_value.unwrap_or(-1.0), -1.0),
            AlphaMode::Mask(cutoff) => (1.0, cutoff),
            _ => (1.0, -1.0),
        };
        Self {
            surface: Vec4::new(
                alpha,
                cutoff,
                if material.specular_texture.is_some() {
                    1.0
                } else {
                    0.0
                },
                0.0,
            ),
            mode,
            diffuse: material.base_texture.clone(),
            specular: material.specular_texture.clone(),
            key: PreviewMaterialKey {
                two_sided: material.two_sided,
                z_test: material.z_test_enabled,
                z_write: material.z_write_enabled,
            },
        }
    }
}

const PREVIEW_SHADER: HandleUntyped =
    HandleUntyped::weak_from_u64(Shader::TYPE_UUID, 0x31c94dd185ad239f);
const PREVIEW_WGSL: &str = r#"
#import bevy_pbr::mesh_vertex_output MeshVertexOutput
#import bevy_pbr::mesh_view_bindings view

@group(1) @binding(0) var<uniform> surface: vec4<f32>;
@group(1) @binding(1) var diffuse: texture_2d<f32>;
@group(1) @binding(2) var diffuse_sampler: sampler;
@group(1) @binding(3) var specular: texture_2d<f32>;
@group(1) @binding(4) var specular_sampler: sampler;

@fragment
fn fragment(mesh: MeshVertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    var base = textureSample(diffuse, diffuse_sampler, mesh.uv);
    let normal = normalize(select(-mesh.world_normal, mesh.world_normal, front));
    if (surface.z > 0.0) {
        let reflection = reflect(normalize(mesh.world_position.xyz - view.world_position.xyz), normal);
        let shine = textureSample(specular, specular_sampler, reflection.xy * 0.5 + 0.5).rgb;
        base = vec4<f32>(base.rgb + base.a * shine, base.a);
    }
    if (surface.y >= 0.0 && base.a < surface.y) { discard; }
    if (surface.x >= 0.0) { base.a = surface.x; }
    let key = normalize(-0.45 * view.inverse_view[0].xyz + 0.55 * view.inverse_view[1].xyz + view.inverse_view[2].xyz);
    return vec4<f32>(base.rgb * (0.58 + 0.42 * max(0.0, dot(normal, key))), base.a);
}
"#;

impl Material for PreviewMaterial {
    type PipelineData = ();

    fn fragment_shader() -> ShaderRef {
        PREVIEW_SHADER.typed().into()
    }
    fn alpha_mode(&self) -> AlphaMode {
        self.mode
    }

    fn specialize(
        _: &MaterialPipeline<Self>,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayout,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        if key.bind_group_data.two_sided {
            descriptor.primitive.cull_mode = None;
        }
        if let Some(depth) = &mut descriptor.depth_stencil {
            depth.depth_write_enabled = key.bind_group_data.z_write;
            if !key.bind_group_data.z_test {
                depth.depth_compare = CompareFunction::Always;
            }
        }
        Ok(())
    }
}

pub(super) fn install(app: &mut App) {
    let rides = RideCatalog::load(app);
    if let Some(mut shaders) = app.world.get_resource_mut::<Assets<Shader>>() {
        shaders.set_untracked(
            PREVIEW_SHADER,
            Shader::from_wgsl(PREVIEW_WGSL, "character_preview.wgsl"),
        );
    }
    app.insert_resource(rides)
        .init_resource::<PreviewState>()
        .add_event::<CharacterPreviewEvent>()
        .add_plugins(MaterialPlugin::<
            PreviewMaterial,
            DrawMaterial<PreviewMaterial>,
            DrawPrepass<PreviewMaterial>,
        > {
            prepass_enabled: false,
            ..Default::default()
        })
        .add_systems(
            Update,
            ui_system
                .after(ui_inventory_system)
                .after(super::mall::ui_system)
                .in_set(UiSystemSets::Ui)
                .run_if(in_state(AppState::Game)),
        )
        .add_systems(
            PostUpdate,
            (
                (pose_mannequin, show_open_eyes, frame_preview)
                    .before(TransformSystem::TransformPropagate),
                preview_has_no_shadows
                    .after(SimulationLightSystems::UpdateDirectionalLightCascades)
                    .before(SimulationLightSystems::UpdateLightFrusta),
            )
                .run_if(in_state(AppState::Game)),
        )
        .add_systems(OnExit(AppState::Game), on_exit);

    if let Ok(render_app) = app.get_sub_app_mut(RenderApp) {
        // World UI, trails, particles and damage digits queue against every
        // transparent phase, ignoring layers. World UI also shares its vertex
        // buffer between views. Exclude this view from their queue entirely.
        render_app
            .add_systems(ExtractSchedule, extract_preview_view)
            .add_systems(
                Render,
                (
                    remove_preview_queue
                        .after(RenderSet::PrepareFlush)
                        .before(RenderSet::Queue),
                    (
                        restore_preview_queue,
                        queue_material_meshes::<PreviewMaterial, DrawMaterial<PreviewMaterial>>,
                    )
                        .chain()
                        .after(RenderSet::QueueFlush)
                        .before(RenderSet::PhaseSort),
                ),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        asset::AssetPlugin,
        ecs::system::SystemState,
        hierarchy::BuildWorldChildren,
        prelude::{AddAsset, Camera3dBundle, MinimalPlugins},
    };
    use rose_data::ZoneId;
    use rose_game_common::components::CharacterGender;

    fn avatar() -> CharacterInfo {
        CharacterInfo {
            name: "Dressing room test".into(),
            gender: CharacterGender::Female,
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
        }
    }

    #[test]
    fn pieces_accumulate_replace_and_displace_only_in_the_preview() {
        use EquipmentIndex as Slot;
        let piece = |slot: Slot, number| {
            EquipmentItem::new(ItemReference::new(slot.into(), number), 20).unwrap()
        };
        let mut visual = Equipment::default();
        visual.equipped_items[Slot::Head] = Some(piece(Slot::Head, 10));
        visual.equipped_items[Slot::SubWeapon] = Some(piece(Slot::SubWeapon, 20));
        let mut look = Look::from_visual(avatar(), visual.clone());
        let two_handed = |item: ItemReference| item == ItemReference::weapon(30);
        look.ride = Some(Ride::Pat {
            item: ItemReference::vehicle(1),
            parts: [1, 0, 0, 0],
        });
        look.try_equipment(Slot::Head, piece(Slot::Head, 11), two_handed);
        assert!(look.ride.is_some());
        look.try_equipment(Slot::Weapon, piece(Slot::Weapon, 30), two_handed);
        assert!(look.ride.is_none());
        assert!(look.equipment.get_equipment_item(Slot::SubWeapon).is_none());
        look.try_equipment(Slot::SubWeapon, piece(Slot::SubWeapon, 21), two_handed);
        assert!(look.equipment.get_equipment_item(Slot::Weapon).is_none());
        look.try_equipment(Slot::Head, piece(Slot::Head, 12), two_handed);
        assert_eq!(
            look.equipment.equipped_items[Slot::Head],
            Some(piece(Slot::Head, 12))
        );
        assert_eq!(
            look.equipment.equipped_items[Slot::SubWeapon],
            Some(piece(Slot::SubWeapon, 21))
        );
        assert_eq!(look.original.equipped_items, visual.equipped_items);
    }

    #[test]
    fn pat_defaults_worn_parts_and_shared_ride_engine_match_web_selection() {
        use VehiclePartIndex as Part;
        use VehicleType::{Cart, Ride};
        let info = |id| {
            Some(match id {
                444 | 445 => (Part::Body, (Ride, Some(64))),
                449 => (Part::Engine, (Ride, Some(64))),
                450 => (Part::Leg, (Ride, Some(64))),
                1 | 2 => (Part::Body, (Cart, Some(21))),
                11 => (Part::Engine, (Cart, Some(21))),
                21 => (Part::Leg, (Cart, Some(21))),
                4 => (Part::Body, (Cart, Some(22))),
                _ => return None,
            })
        };
        let rides = [[444, 449, 450], [445, 449, 450]];
        let select = |item, part, current, worn| {
            select_pat_parts(
                item,
                part,
                current,
                worn,
                rides.iter().map(|ride| ride.as_slice()),
                [2, 1, 4, 21, 11].into_iter(),
                info,
            )
        };
        assert_eq!(
            select(449, Part::Engine, [0; 4], [0; 4]),
            [444, 449, 450, 0]
        );
        assert_eq!(
            select(449, Part::Engine, [445, 449, 450, 0], [0; 4]),
            [445, 449, 450, 0]
        );
        assert_eq!(select(2, Part::Body, [0; 4], [1, 11, 0, 0]), [2, 11, 0, 0]);
        assert_eq!(
            select(11, Part::Engine, [0; 4], [4, 0, 0, 0]),
            [1, 11, 21, 0]
        );
    }

    #[test]
    fn leaving_game_releases_the_target_and_only_the_preview_entities() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .add_asset::<Image>()
            .init_resource::<EguiUserTextures>()
            .add_event::<CharacterPreviewEvent>()
            .add_systems(OnExit(AppState::Game), on_exit);
        let world_camera = app.world.spawn(Camera3dBundle::default()).id();
        let mut params =
            SystemState::<(Commands, ResMut<Assets<Image>>, ResMut<EguiUserTextures>)>::new(
                &mut app.world,
            );
        let (mut commands, mut images, mut textures) = params.get_mut(&mut app.world);
        let viewport = Viewport::spawn(&mut commands, &mut images, &mut textures);
        params.apply(&mut app.world);

        let camera = viewport.camera;
        let image = viewport.image.clone_weak();
        assert_eq!(
            app.world
                .query_filtered::<Entity, With<Camera3d>>()
                .single(&app.world),
            world_camera
        );
        assert!(
            matches!(&app.world.get::<Camera>(camera).unwrap().target, RenderTarget::Image(target) if target == &image)
        );
        assert_eq!(app.world.get::<RenderLayers>(camera), Some(&LAYER));
        assert!(!LAYER.intersects(&RenderLayers::default()));
        assert_eq!(
            app.world.resource::<EguiUserTextures>().image_id(&image),
            Some(viewport.texture_id)
        );
        let images = app.world.resource::<Assets<Image>>();
        let target = &images.get(&image).unwrap().texture_descriptor;
        assert_eq!((target.size.width, target.size.height), (WIDTH, HEIGHT));
        assert!(target.usage.contains(
            TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_DST
        ));

        let mannequin = app.world.spawn_empty().id();
        let child = app.world.spawn_empty().id();
        app.world.entity_mut(mannequin).add_child(child);
        app.world.insert_resource(PreviewState(Some(Session {
            owner: world_camera,
            source: PreviewSource::Inventory,
            look: Look::from_visual(avatar(), Equipment::default()),
            viewport,
            mannequin: Some(mannequin),
            ride_unavailable: false,
            orbit: Orbit::default(),
            framing: Bounds::default(),
            reframe_seconds: 0.0,
            #[cfg(feature = "rmlui")]
            rml_input: rml::Input::default(),
        })));
        app.world.send_event(CharacterPreviewEvent::Open);
        app.world.run_schedule(OnExit(AppState::Game));
        assert!(app.world.get_entity(world_camera).is_some());
        for id in [camera, mannequin, child] {
            assert!(app.world.get_entity(id).is_none());
        }
        assert!(app.world.resource::<Assets<Image>>().get(&image).is_none());
        assert!(app
            .world
            .resource::<EguiUserTextures>()
            .image_id(&image)
            .is_none());
        assert!(app
            .world
            .resource::<Events<CharacterPreviewEvent>>()
            .is_empty());
        assert!(app.world.resource::<PreviewState>().0.is_none());
    }

    #[test]
    fn only_preview_hierarchy_and_queue_are_isolated() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .add_asset::<ObjectMaterial>()
            .add_asset::<PreviewMaterial>();
        let world = &mut app.world;
        let material = world
            .resource_mut::<Assets<ObjectMaterial>>()
            .add(ObjectMaterial::default());
        let world_mesh = world.spawn(material.clone()).id();
        let mannequin = world.spawn_empty().id();
        let preview_mesh = world.spawn(material.clone()).id();
        let refined_mesh = world.spawn((material, RefinedPart)).id();
        let effect = world.spawn(Effect::new(false)).id();
        world
            .entity_mut(mannequin)
            .push_children(&[preview_mesh, refined_mesh, effect]);
        isolate_mannequin(world, mannequin);
        assert!(world.get_entity(effect).is_none());
        assert_eq!(world.get::<RenderLayers>(preview_mesh), Some(&LAYER));
        assert!(world.get::<Handle<PreviewMaterial>>(preview_mesh).is_some());
        assert!(world.get::<Handle<ObjectMaterial>>(preview_mesh).is_none());
        assert_eq!(world.get::<RenderLayers>(refined_mesh), Some(&LAYER));
        assert!(world.get::<Handle<PreviewMaterial>>(refined_mesh).is_some());
        assert!(world.get::<Handle<ObjectMaterial>>(refined_mesh).is_some());
        assert!(world.get::<Handle<ObjectMaterial>>(world_mesh).is_some());
        assert!(world.get::<RenderLayers>(world_mesh).is_none());

        let world_view = world.spawn(RenderPhase::<Transparent3d>::default()).id();
        let preview_view = world
            .spawn((PreviewCamera, RenderPhase::<Transparent3d>::default()))
            .id();
        let mut render = Render::base_schedule();
        render.add_systems((
            remove_preview_queue
                .after(RenderSet::PrepareFlush)
                .before(RenderSet::Queue),
            (|views: Query<Entity, With<RenderPhase<Transparent3d>>>| {
                assert_eq!(views.iter().count(), 1)
            })
            .in_set(RenderSet::Queue),
            restore_preview_queue
                .after(RenderSet::QueueFlush)
                .before(RenderSet::PhaseSort),
        ));
        render.run(world);
        assert!(world
            .get::<RenderPhase<Transparent3d>>(world_view)
            .is_some());
        assert!(world
            .get::<RenderPhase<Transparent3d>>(preview_view)
            .is_some());
    }
}
