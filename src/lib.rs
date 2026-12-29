#![allow(clippy::type_complexity)]
#![allow(clippy::too_many_arguments)]
#![allow(dead_code)] // Bug in encase, fixed in 0.11.1 but we are stuck on old version

use animation::RoseAnimationPlugin;
use anyhow::{bail, Context, Result};
use bevy::{
    core_pipeline::{bloom::BloomSettings, clear_color::ClearColor},
    ecs::event::Events,
    log::Level,
    prelude::{
        apply_deferred, in_state, AddAsset, App, AssetServer, Assets, Camera, Camera3dBundle,
        Color, Commands, IntoSystemConfigs, IntoSystemSetConfigs, Msaa, OnEnter, OnExit,
        OnTransition, PluginGroup, PostStartup, PostUpdate, PreUpdate, Quat, Res, ResMut, Resource,
        Startup, State, SystemSet, Transform, Update, Vec3,
    },
    render::{render_resource::WgpuFeatures, settings::WgpuSettings},
    transform::TransformSystem,
    window::{Window, WindowMode},
};
use bevy_egui::{egui, EguiContexts, EguiSet};
use bevy_rapier3d::plugin::PhysicsSet;
use enum_map::{enum_map, EnumMap};
use exe_resource_loader::{CursorFileLoader, ExeResourceCursor, ExeResourceLoader};
use rose_data::ZoneId;
use rose_file_readers::{
    AruaVfsIndex, HostFilesystemDevice, IrosePhVfsIndex, LtbFile, StbFile, TitanVfsIndex, VfsIndex,
    VirtualFilesystem, VirtualFilesystemDevice, ZscFile,
};
use rose_game_common::components::{InventoryPageType, INVENTORY_PAGE_SIZE};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

pub mod animation;
mod asset_source;
pub mod audio;
pub mod bundles;
mod client_catalogs;
pub mod components;
pub mod effect_loader;
pub mod events;
pub mod exe_resource_loader;
pub mod model_loader;
mod player_audit;
pub mod protocol;
pub mod render;
pub mod resources;
mod rmlui;
pub mod rosebrowser_features;
pub mod scripting;
mod shared_catalogs;
pub mod systems;
pub mod ui;
pub mod vfs_asset_io;
pub mod zms_asset_loader;
pub mod zone_loader;

use asset_pack::{AssetPackKey, AssetPackSet, EncryptedAssetPack};
use asset_source::{AssetDirectory, CLIENT_CATALOGS_PREFIX, SHARED_CATALOGS_PREFIX};
use audio::OddioPlugin;
use events::{
    BankEvent, CharacterSelectEvent, ChatboxEvent, ClanDialogEvent, ClientEntityEvent,
    ConversationDialogEvent, GameConnectionEvent, HitEvent, LoadZoneEvent, LoginEvent,
    MessageBoxEvent, MoveDestinationEffectEvent, NetworkEvent, NpcStoreEvent,
    NumberInputDialogEvent, PartyEvent, PersonalStoreEvent, PlayerCommandEvent, QuestTriggerEvent,
    SpawnEffectEvent, SpawnProjectileEvent, SystemFuncEvent, UseItemEvent, WorldConnectionEvent,
    ZoneEvent,
};
use model_loader::ModelLoader;
use render::{graphics_options, DamageDigitMaterial, GraphicsOptions, RoseRenderPlugin};
use resources::{
    load_ui_resources, run_network_thread, ui_requested_cursor_apply_system, update_ui_resources,
    AppState, AutoLogin, ClientEntityList, DamageDigitsSpawner, DebugRenderConfig, GameData,
    HotkeysConfig, InterfaceConfig, NameTagCache, NetworkThread, NetworkThreadMessage,
    RenderConfiguration, SelectedTarget, ServerConfiguration, SoundCache, SoundConfig,
    SpecularTexture, VfsResource, WorldTime, ZoneTime,
};
pub use rose_asset_pack as asset_pack;
use rosebrowser_features::RoseBrowserFeaturesPlugin;
use scripting::RoseScriptingPlugin;
use systems::rosebrowser_controls::{
    rosebrowser_controls_system, rosebrowser_prepare_input_system, rosebrowser_wasd_system,
    sync_native_keyboard_focus, RoseBrowserInput,
};
use systems::{
    ability_values_system, animation_effect_system, animation_sound_system, auto_login_system,
    background_music_system, character_model_add_collider_system, character_model_blink_system,
    character_model_update_system, character_select_enter_system, character_select_event_system,
    character_select_exit_system, character_select_input_system, character_select_models_system,
    character_select_system, clan_system, client_entity_event_system, collision_height_only_system,
    collision_player_system, collision_player_system_join_zoin, command_system,
    conversation_dialog_system, cooldown_system, damage_digit_render_system,
    debug_render_collider_system, debug_render_directional_light_system,
    debug_render_skeleton_system, directional_light_system, effect_system, facing_direction_system,
    free_camera_system, game_connection_system, game_mouse_input_system, game_state_enter_system,
    game_state_exit_system, game_zone_change_system, hit_event_system,
    item_drop_model_add_collider_system, item_drop_model_system, login_connection_system,
    login_event_system, login_state_enter_system, login_state_exit_system, login_system,
    model_viewer_enter_system, model_viewer_exit_system, model_viewer_system,
    move_destination_effect_system, name_tag_system, name_tag_update_color_system,
    name_tag_update_healthbar_system, name_tag_visibility_system, network_thread_system,
    npc_idle_sound_system, npc_model_add_collider_system, npc_model_update_system,
    orbit_camera_system, particle_sequence_system, passive_recovery_system, pending_damage_system,
    pending_skill_effect_system, personal_store_model_add_collider_system,
    personal_store_model_system, player_command_system, projectile_system, quest_trigger_system,
    sound_trigger_system, spawn_effect_system, spawn_projectile_system, status_effect_system,
    system_func_event_system, update_position_system, use_item_event_system, vehicle_model_system,
    vehicle_sound_system, visible_status_effects_system, world_connection_system,
    world_time_system, zone_time_system, zone_viewer_enter_system, DebugInspectorPlugin,
};
use ui::{
    init_window_system, load_dialog_sprites_system, ui_bank_system, ui_character_create_system,
    ui_character_info_system, ui_character_select_name_tag_system, ui_character_select_system,
    ui_chatbox_system, ui_clan_system, ui_create_clan_system, ui_debug_camera_info_system,
    ui_debug_client_entity_list_system, ui_debug_command_viewer_system,
    ui_debug_diagnostics_system, ui_debug_dialog_list_system, ui_debug_effect_list_system,
    ui_debug_entity_inspector_system, ui_debug_item_list_system, ui_debug_menu_system,
    ui_debug_npc_list_system, ui_debug_physics_system, ui_debug_render_system,
    ui_debug_skill_list_system, ui_debug_zone_lighting_system, ui_debug_zone_list_system,
    ui_debug_zone_time_system, ui_drag_and_drop_system, ui_exit_system, ui_game_menu_system,
    ui_hotbar_system, ui_inventory_system, ui_item_drop_name_system, ui_login_system,
    ui_message_box_system, ui_minimap_system, ui_npc_store_system, ui_number_input_dialog_system,
    ui_party_option_system, ui_party_system, ui_personal_store_system, ui_player_info_system,
    ui_quest_list_system, ui_respawn_system, ui_selected_target_system, ui_server_select_system,
    ui_settings_system, ui_skill_list_system, ui_skill_tree_system, ui_sound_event_system,
    ui_status_effects_system, ui_window_sound_system, ui_window_system, widgets::Dialog,
    DialogLoader, UiSoundEvent, UiStateDebugWindows, UiStateDragAndDrop, UiStateWindows,
};
use vfs_asset_io::VfsAssetIo;
use zms_asset_loader::{ZmsAssetLoader, ZmsMaterialNumFaces, ZmsNoSkinAssetLoader};
use zone_loader::{zone_loader_system, ZoneLoader, ZoneLoaderAsset};

#[derive(Default, Deserialize, Serialize, Clone)]
#[serde(default)]
pub struct AccountConfig {
    pub username: String,
    #[serde(skip_serializing)]
    pub password: String,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(default)]
pub struct CharacterConfig {
    slots: EnumMap<InventoryPageType, Vec<(InventoryPageType, usize)>>,
}

impl Default for CharacterConfig {
    fn default() -> Self {
        Self {
            slots: enum_map! {
                page_type => (0..INVENTORY_PAGE_SIZE)
                .map(|index| (page_type, index))
                .collect(),
            },
        }
    }
}

#[derive(Default, Deserialize, Serialize, Clone)]
#[serde(default)]
pub struct AutoLoginConfig {
    pub enabled: bool,
    pub channel_id: Option<usize>,
    pub server_id: Option<usize>,
    pub character_name: Option<String>,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(tag = "type", content = "path")]
pub enum FilesystemDeviceConfig {
    #[serde(rename = "vfs")]
    Vfs(String),
    #[serde(rename = "directory")]
    Directory(String),
    #[serde(rename = "aruavfs")]
    AruaVfs(String),
    #[serde(rename = "titanvfs")]
    TitanVfs(String),
    #[serde(rename = "iroseph")]
    IrosePh(String),
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(default)]
pub struct FilesystemConfig {
    #[serde(skip)]
    pub config_path: String,
    pub devices: Vec<FilesystemDeviceConfig>,
    pub shared_catalogs: PathBuf,
    pub client_catalogs: PathBuf,
    pub item_icon_sheets: Option<PathBuf>,
    #[serde(skip)]
    pack_vfs: Option<Arc<VirtualFilesystem>>,
}

impl Default for FilesystemConfig {
    fn default() -> Self {
        Self {
            config_path: String::new(),
            devices: Vec::new(),
            shared_catalogs: "../rose-offline/rose-data-json/content".into(),
            client_catalogs: "../rosebrowser/content".into(),
            item_icon_sheets: None,
            pack_vfs: None,
        }
    }
}

impl FilesystemConfig {
    pub fn mount_asset_pack(&mut self, pack: EncryptedAssetPack) {
        self.pack_vfs = Some(Arc::new(VirtualFilesystem::new(vec![Box::new(pack)])));
    }

    /// Mounts full packs followed by their patches as a single authenticated snapshot.
    /// A failed mount leaves the current VFS unchanged.
    pub fn mount_asset_packs<'a>(
        &mut self,
        pack_paths: impl IntoIterator<Item = &'a Path>,
        key: &AssetPackKey,
    ) -> Result<()> {
        let snapshot = AssetPackSet::open(pack_paths, key)?;
        self.pack_vfs = Some(Arc::new(VirtualFilesystem::new(vec![Box::new(snapshot)])));
        Ok(())
    }

    pub(crate) fn pack_vfs(&self) -> Option<&VirtualFilesystem> {
        self.pack_vfs.as_deref()
    }

    pub(crate) fn shared_assets(&self) -> AssetDirectory<'_> {
        match self.pack_vfs() {
            Some(vfs) => AssetDirectory::Packed(vfs, SHARED_CATALOGS_PREFIX),
            None => AssetDirectory::Loose(&self.shared_catalogs),
        }
    }

    pub(crate) fn client_assets(&self) -> AssetDirectory<'_> {
        match self.pack_vfs() {
            Some(vfs) => AssetDirectory::Packed(vfs, CLIENT_CATALOGS_PREFIX),
            None => AssetDirectory::Loose(&self.client_catalogs),
        }
    }

    fn game_vfs(&self) -> Result<Arc<VirtualFilesystem>> {
        #[cfg(feature = "packed-assets")]
        anyhow::ensure!(
            self.pack_vfs.is_some(),
            "This build requires --asset-pack and --asset-key-file"
        );
        self.create_virtual_filesystem()
            .context("No game data; specify --asset-pack, --data-path or --data-idx")
    }

    fn item_icon_sheets_dir(&self) -> PathBuf {
        self.item_icon_sheets.clone().unwrap_or_else(|| {
            self.client_catalogs
                .parent()
                .unwrap_or_else(|| Path::new(""))
                .join("client/img/icons")
        })
    }

    pub fn create_virtual_filesystem(&self) -> Option<Arc<VirtualFilesystem>> {
        // Mounted packs never fall back to loose data, including devices from config.toml.
        if let Some(vfs) = &self.pack_vfs {
            return Some(vfs.clone());
        }
        let mut vfs_devices: Vec<Box<dyn VirtualFilesystemDevice + Send + Sync>> = Vec::new();
        for device_config in self.devices.iter() {
            match device_config {
                FilesystemDeviceConfig::Directory(path) => {
                    log::info!("Loading game data from host directory {}", path);
                    vfs_devices.push(Box::new(HostFilesystemDevice::new(path.into())));
                }
                FilesystemDeviceConfig::AruaVfs(path) => {
                    let index_root_path = Path::new(path)
                        .parent()
                        .map(|path| path.into())
                        .unwrap_or_else(PathBuf::new);

                    log::info!("Loading game data from AruaVfs {}", path);
                    vfs_devices.push(Box::new(
                        AruaVfsIndex::load(Path::new(path), &index_root_path.join("data.rose"))
                            .unwrap_or_else(|_| panic!("Failed to load AruaVfs at {}", path)),
                    ));

                    log::info!(
                        "Loading game data from AruaVfs root path {}",
                        index_root_path.to_string_lossy()
                    );
                    vfs_devices.push(Box::new(HostFilesystemDevice::new(index_root_path)));
                }
                FilesystemDeviceConfig::TitanVfs(path) => {
                    let index_root_path = Path::new(path)
                        .parent()
                        .map(|path| path.into())
                        .unwrap_or_else(PathBuf::new);

                    log::info!("Loading game data from TitanVfs {}", path);
                    vfs_devices.push(Box::new(
                        TitanVfsIndex::load(Path::new(path), &index_root_path.join("data.trf"))
                            .unwrap_or_else(|_| panic!("Failed to load TitanVfs at {}", path)),
                    ));

                    log::info!("Loading game data from TitanVfs root path {}", path);
                    vfs_devices.push(Box::new(HostFilesystemDevice::new(index_root_path)));
                }
                FilesystemDeviceConfig::Vfs(path) => {
                    log::info!("Loading game data from Vfs {}", path);
                    vfs_devices.push(Box::new(
                        VfsIndex::load(Path::new(path))
                            .unwrap_or_else(|_| panic!("Failed to load Vfs at {}", path)),
                    ));

                    let index_root_path = Path::new(path)
                        .parent()
                        .map(|path| path.into())
                        .unwrap_or_else(PathBuf::new);
                    log::info!("Loading game data from Vfs root path {}", path);
                    vfs_devices.push(Box::new(HostFilesystemDevice::new(index_root_path)));
                }
                FilesystemDeviceConfig::IrosePh(path) => {
                    let index_root_path = Path::new(path)
                        .parent()
                        .map(|path| path.into())
                        .unwrap_or_else(PathBuf::new);

                    log::info!("Loading game data from iRosePH {}", path);
                    vfs_devices.push(Box::new(
                        IrosePhVfsIndex::load(Path::new(path))
                            .unwrap_or_else(|_| panic!("Failed to load iRosePH VFS at {}", path)),
                    ));

                    log::info!(
                        "Loading game data from iRosePH root path {}",
                        index_root_path.to_string_lossy()
                    );
                    vfs_devices.push(Box::new(HostFilesystemDevice::new(index_root_path)));
                }
            }
        }

        if vfs_devices.is_empty() {
            None
        } else {
            Some(Arc::new(VirtualFilesystem::new(vfs_devices)))
        }
    }
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(default)]
pub struct ServerConfig {
    pub ip: String,
    pub port: u16,
    pub ws_url: Option<String>,
    pub ws_origin: Option<String>,
    pub ws_port_offset: u16,

    pub web_login_url: Option<String>,
    pub mall_donation_url: Option<String>,
    pub clan_mark_origin: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            ip: "127.0.0.1".into(),
            port: 29000,
            ws_url: None,
            ws_origin: None,
            ws_port_offset: 1,

            web_login_url: None,
            mall_donation_url: None,
            clan_mark_origin: None,
        }
    }
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(default)]
pub struct GameConfig {
    pub data_version: String,
    pub network_version: String,
    pub ui_version: String,
}

impl Default for GameConfig {
    fn default() -> Self {
        Self {
            data_version: "irose".into(),
            network_version: "irose".into(),
            ui_version: "irose".into(),
        }
    }
}

#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(tag = "type")]
pub enum GraphicsModeConfig {
    #[serde(rename = "window")]
    Window { width: f32, height: f32 },
    #[serde(rename = "fullscreen")]
    Fullscreen,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(default)]
pub struct GraphicsConfig {
    #[serde(skip)]
    pub resolutions: Vec<(u32, u32)>,
    pub mode: GraphicsModeConfig,
    pub options: GraphicsOptions,
    pub immersive_weather_enabled: bool,
    pub weather_lightning_enabled: bool,
    pub passthrough_terrain_textures: bool,
    pub trail_effect_duration_multiplier: f32,
    pub disable_vsync: bool,
}

impl Default for GraphicsConfig {
    fn default() -> Self {
        Self {
            resolutions: Vec::default(),
            mode: GraphicsModeConfig::Window {
                width: 1920.0,
                height: 1080.0,
            },
            options: GraphicsOptions::default(),
            immersive_weather_enabled: false,
            weather_lightning_enabled: false,
            passthrough_terrain_textures: false,
            trail_effect_duration_multiplier: 1.0,
            disable_vsync: false,
        }
    }
}

#[derive(Default, Deserialize, Serialize, Resource, Clone)]
#[serde(default)]
pub struct Config {
    pub account: AccountConfig,
    pub character: HashMap<String, CharacterConfig>,
    pub auto_login: AutoLoginConfig,
    pub filesystem: FilesystemConfig,
    pub game: GameConfig,
    pub graphics: GraphicsConfig,
    pub server: ServerConfig,
    pub sound: SoundConfig,
    pub interface: InterfaceConfig,
    pub hotkeys: HotkeysConfig,
}

impl Config {
    pub fn get_inventory_slots(
        &mut self,
        username: String,
        page: InventoryPageType,
    ) -> &mut Vec<(InventoryPageType, usize)> {
        &mut self
            .character
            .entry(username)
            .or_insert_with(|| CharacterConfig::default())
            .slots[page]
    }
}

pub fn load_config(path: &PathBuf) -> Config {
    let toml_str = match std::fs::read_to_string(path) {
        Ok(toml_str) => toml_str,
        Err(error) => {
            println!(
                "Failed to load configuration from {} with error: {}",
                path.to_string_lossy(),
                error
            );
            return Config::default();
        }
    };

    match toml::from_str(&toml_str) {
        Ok(config) => {
            println!("Read configuration from {}", path.to_string_lossy());
            config
        }
        Err(error) => {
            println!(
                "Failed to load configuration from {} with error: {}",
                path.to_string_lossy(),
                error
            );
            Config::default()
        }
    }
}

pub fn save_config(config: &Config, path: &Path) {
    let toml_string = match toml::to_string(config) {
        Ok(toml_string) => toml_string,
        Err(error) => {
            println!("Failed to serialize configuration with error: {}", error);
            return;
        }
    };

    if let Err(error) = std::fs::write(path, &toml_string) {
        println!(
            "Failed to write configuration to {} with error: {}",
            path.display(),
            error,
        );
    }
}

#[derive(Default)]
pub struct SystemsConfig {
    pub disable_player_command_system: bool,
    pub add_custom_systems: Option<Box<dyn FnOnce(&mut App)>>,
}

pub fn run_game(config: &Config, systems_config: SystemsConfig) -> Result<()> {
    run_client(config, AppState::GameLogin, systems_config)
}

pub fn run_model_viewer(config: &Config) -> Result<()> {
    run_client(config, AppState::ModelViewer, SystemsConfig::default())
}

pub fn run_zone_viewer(config: &Config, zone_id: Option<ZoneId>) -> Result<()> {
    run_client(
        config,
        AppState::ZoneViewer,
        SystemsConfig {
            add_custom_systems: Some(Box::new(move |app| {
                app.world
                    .resource_mut::<Events<LoadZoneEvent>>()
                    .send(LoadZoneEvent::new(
                        zone_id.unwrap_or_else(|| ZoneId::new(1).unwrap()),
                    ));
            })),
            ..Default::default()
        },
    )
}

#[cfg(feature = "packed-assets")]
const UI_FONT_PATH: &str = "fonts/Ubuntu-M.ttf";

#[cfg(feature = "packed-assets")]
#[derive(Resource)]
struct PackedUiFont(Vec<u8>);

#[cfg(feature = "packed-assets")]
fn init_packed_native_data(vfs: &VirtualFilesystem) -> Result<()> {
    client_catalogs::init_packed_dungeon_maps(vfs)?;
    rosebrowser_features::init_packed_assets(vfs)?;
    Ok(())
}

pub fn check_assets(config: &Config) -> Result<()> {
    let vfs = config.filesystem.game_vfs()?;
    #[cfg(feature = "packed-assets")]
    {
        init_packed_native_data(&vfs)?;
        asset_source::read_native_asset(&vfs, UI_FONT_PATH)?;
        render::load_packed_shaders(&vfs)?;
        #[cfg(feature = "rmlui")]
        rmlui::check_pack_assets(&vfs)?;
    }
    rosebrowser_features::achievement_titles::TitleCatalog::load(
        config.filesystem.shared_assets(),
    )?;
    let data = load_game_data_irose(&config.filesystem, &vfs)?;
    load_model_indexes(vfs, &data, None)?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, SystemSet)]
enum GameStages {
    ZoneChange,
    ZoneChangeFlush,
    AfterUpdate,
    DebugRenderPreFlush,
    DebugRender,
}

#[derive(Debug, Hash, PartialEq, Eq, Clone, SystemSet)]
enum GameSystemSets {
    UpdateCamera,
    Ui,
}

#[derive(Debug, Hash, PartialEq, Eq, Clone, SystemSet)]
enum UiSystemSets {
    UiDebugMenu,
    UiFirst,
    Ui,
    UiLast,
    UiDebug,
    #[cfg(feature = "rmlui")]
    UiPresentation,
}

fn run_client(
    config: &Config,
    app_state: AppState,
    mut systems_config: SystemsConfig,
) -> Result<()> {
    let virtual_filesystem = config.filesystem.game_vfs()?;
    #[cfg(feature = "packed-assets")]
    init_packed_native_data(&virtual_filesystem)?;
    let game_data = match config.game.data_version.as_str() {
        "irose" => Some(load_game_data_irose(
            &config.filesystem,
            &virtual_filesystem,
        )?),
        "custom" => None,
        unknown => bail!("Unknown game data version {unknown}"),
    };

    let (window_width, window_height) =
        if let GraphicsModeConfig::Window { width, height } = config.graphics.mode {
            (width, height)
        } else {
            (1920.0, 1080.0)
        };

    let mut app = App::new();
    #[cfg(feature = "packed-assets")]
    {
        let font = asset_source::read_native_asset(&virtual_filesystem, UI_FONT_PATH)?;
        app.insert_resource(PackedUiFont(font))
            .insert_resource(render::load_packed_shaders(&virtual_filesystem)?);
    }

    // Must Initialise asset server before asset plugin
    app.insert_resource(VfsResource {
        vfs: virtual_filesystem.clone(),
    })
    .insert_resource(AssetServer::new(VfsAssetIo::new(virtual_filesystem)));

    // Initialise bevy engine
    app.insert_resource(Msaa::Off)
        .insert_resource(ClearColor(Color::rgb(0.70, 0.90, 1.0)))
        .insert_resource(bevy::gizmos::GizmoConfig {
            depth_bias: -0.1,
            ..Default::default()
        })
        .add_plugins((
            bevy::prelude::DefaultPlugins
                .set(bevy::render::RenderPlugin {
                    wgpu_settings: WgpuSettings {
                        features: WgpuFeatures::TEXTURE_COMPRESSION_BC,
                        // backends: Some(Backends::DX12),
                        ..Default::default()
                    },
                })
                .set(bevy::window::WindowPlugin {
                    primary_window: Some(Window {
                        title: "Rose Portal".to_string(),
                        present_mode: if config.graphics.disable_vsync {
                            bevy::window::PresentMode::Immediate
                        } else {
                            bevy::window::PresentMode::Fifo
                        },
                        resolution: bevy::window::WindowResolution::new(
                            window_width,
                            window_height,
                        ),
                        mode: if matches!(config.graphics.mode, GraphicsModeConfig::Fullscreen) {
                            WindowMode::BorderlessFullscreen
                        } else {
                            WindowMode::Windowed
                        },
                        ..Default::default()
                    }),
                    ..Default::default()
                })
                .set(bevy::log::LogPlugin {
                    level: Level::INFO,
                    filter:
                        "wgpu=error,packets=debug,quest=trace,lua=debug,con=trace,animation=info"
                            .to_string(),
                })
                .set(bevy::pbr::PbrPlugin {
                    prepass_enabled: false,
                }),
            bevy::diagnostic::EntityCountDiagnosticsPlugin,
            bevy::diagnostic::FrameTimeDiagnosticsPlugin,
        ));

    // Initialise 3rd party bevy plugins
    app.insert_resource(bevy_rapier3d::prelude::RapierConfiguration {
        physics_pipeline_active: false,
        query_pipeline_active: true,
        ..Default::default()
    });
    app.add_plugins((
        bevy_egui::EguiPlugin,
        bevy_rapier3d::prelude::RapierPhysicsPlugin::<bevy_rapier3d::prelude::NoUserData>::default(
        ),
        bevy_rapier3d::prelude::RapierDebugRenderPlugin {
            enabled: false,
            ..Default::default()
        },
        OddioPlugin,
    ));

    // Initialise rose stuff
    app.init_asset_loader::<ZmsAssetLoader>()
        .init_asset_loader::<ZmsNoSkinAssetLoader>()
        .add_asset::<ZmsMaterialNumFaces>()
        .add_asset::<ZoneLoaderAsset>()
        .init_asset_loader::<ExeResourceLoader>()
        .init_asset_loader::<CursorFileLoader>()
        .add_asset::<ExeResourceCursor>()
        .init_asset_loader::<DialogLoader>()
        .add_asset::<Dialog>()
        .insert_resource(RenderConfiguration {
            passthrough_terrain_textures: config.graphics.passthrough_terrain_textures,
            trail_effect_duration_multiplier: config.graphics.trail_effect_duration_multiplier,
        })
        .insert_resource(ServerConfiguration {
            ip: config.server.ip.clone(),
            port: format!("{}", config.server.port),
            preset_username: Some(config.account.username.clone()),
            preset_password: Some(config.account.password.clone()),
        })
        .insert_resource(config.clone())
        .add_systems(Startup, init_window_system)
        .add_systems(Update, ui_window_system)
        .add_plugins((
            RoseAnimationPlugin,
            RoseRenderPlugin,
            RoseScriptingPlugin,
            RoseBrowserFeaturesPlugin,
            DebugInspectorPlugin,
        ));

    graphics_options::install(&mut app);
    let shared_assets = config.filesystem.shared_assets();
    rosebrowser_features::install_mobility(&mut app, shared_assets);
    app.insert_resource(
        rosebrowser_features::achievement_titles::TitleCatalog::load(shared_assets)?,
    );

    if config.auto_login.enabled {
        app.insert_resource(AutoLogin {
            preset_username: Some(config.account.username.clone()),
            preset_password: Some(config.account.password.clone()),
            preset_server_id: config.auto_login.server_id,
            preset_channel_id: config.auto_login.channel_id,
            preset_character_name: config.auto_login.character_name.clone(),
        });
    }

    // Setup state
    app.add_state::<AppState>()
        .insert_resource(State::new(app_state));

    app.add_event::<BankEvent>()
        .add_event::<ChatboxEvent>()
        .add_event::<CharacterSelectEvent>()
        .add_event::<ClanDialogEvent>()
        .add_event::<ClientEntityEvent>()
        .add_event::<ConversationDialogEvent>()
        .add_event::<GameConnectionEvent>()
        .add_event::<HitEvent>()
        .add_event::<LoginEvent>()
        .add_event::<LoadZoneEvent>()
        .add_event::<MessageBoxEvent>()
        .add_event::<MoveDestinationEffectEvent>()
        .add_event::<NetworkEvent>()
        .add_event::<NumberInputDialogEvent>()
        .add_event::<NpcStoreEvent>()
        .add_event::<PartyEvent>()
        .add_event::<PersonalStoreEvent>()
        .add_event::<PlayerCommandEvent>()
        .add_event::<QuestTriggerEvent>()
        .add_event::<SystemFuncEvent>()
        .add_event::<SpawnEffectEvent>()
        .add_event::<SpawnProjectileEvent>()
        .add_event::<UseItemEvent>()
        .add_event::<WorldConnectionEvent>()
        .add_event::<ZoneEvent>()
        .add_event::<UiSoundEvent>();

    player_audit::install(&mut app);

    app.add_systems(
        PostUpdate,
        (apply_deferred,).in_set(GameStages::ZoneChangeFlush),
    );
    app.add_systems(
        PostUpdate,
        (apply_deferred,).in_set(GameStages::DebugRenderPreFlush),
    );

    app.add_systems(
        Update,
        free_camera_system.in_set(GameSystemSets::UpdateCamera),
    );

    app.insert_resource(NameTagCache::default()).add_systems(
        Update,
        (
            (
                auto_login_system,
                background_music_system,
                character_model_update_system,
                character_model_add_collider_system.after(character_model_update_system),
                personal_store_model_system,
                personal_store_model_add_collider_system.after(personal_store_model_system),
                npc_model_update_system,
                npc_model_add_collider_system.after(npc_model_update_system),
                item_drop_model_system,
                item_drop_model_add_collider_system.after(item_drop_model_system),
                particle_sequence_system,
                effect_system,
                animation_effect_system.before(spawn_effect_system),
                animation_sound_system,
            ),
            (
                projectile_system
                    .after(animation_effect_system)
                    .before(spawn_effect_system),
                visible_status_effects_system.before(spawn_effect_system),
                spawn_projectile_system
                    .after(animation_effect_system)
                    .before(spawn_effect_system),
                pending_damage_system
                    .after(hit_event_system)
                    .before(command_system),
                pending_skill_effect_system
                    .after(animation_effect_system)
                    .after(projectile_system),
                hit_event_system
                    .after(animation_effect_system)
                    .after(pending_skill_effect_system)
                    .after(projectile_system)
                    .before(spawn_effect_system),
                damage_digit_render_system
                    .after(pending_damage_system)
                    .after(hit_event_system),
                name_tag_update_healthbar_system
                    .after(pending_damage_system)
                    .after(hit_event_system),
            ),
            (
                update_ui_resources,
                spawn_effect_system,
                move_destination_effect_system.after(rosebrowser_wasd_system),
                npc_idle_sound_system,
                name_tag_system,
                systems::update_custom_clan_marks_system,
                name_tag_visibility_system.after(game_mouse_input_system),
                name_tag_update_color_system,
                world_time_system,
                system_func_event_system,
                load_dialog_sprites_system,
                zone_time_system.after(world_time_system),
                directional_light_system,
            ),
        ),
    );

    app.add_systems(
        PostUpdate,
        ui_requested_cursor_apply_system.after(EguiSet::ProcessOutput),
    );

    app.add_systems(
        Update,
        (ui_message_box_system, ui_number_input_dialog_system).in_set(UiSystemSets::UiLast),
    );
    app.add_systems(
        Update,
        (
            ui_window_sound_system.before(ui_sound_event_system),
            ui_sound_event_system,
            ui_exit_system,
        )
            .after(UiSystemSets::UiLast),
    );
    app.add_systems(
        Update,
        (ui_debug_menu_system,).in_set(UiSystemSets::UiDebugMenu),
    );

    app.add_systems(
        Update,
        (
            ui_debug_camera_info_system,
            ui_debug_client_entity_list_system,
            ui_debug_command_viewer_system,
            ui_debug_dialog_list_system,
            ui_debug_effect_list_system,
            ui_debug_entity_inspector_system,
            ui_debug_item_list_system,
            ui_debug_npc_list_system,
            ui_debug_physics_system,
            ui_debug_render_system,
            ui_debug_skill_list_system,
            ui_debug_zone_lighting_system,
            ui_debug_zone_list_system,
            ui_debug_zone_time_system,
            ui_debug_diagnostics_system,
        )
            .in_set(UiSystemSets::UiDebug),
    );

    // character_model_blink_system in PostUpdate to avoid any conflicts with model destruction
    // e.g. through the character select exit system.
    app.add_systems(PostUpdate, character_model_blink_system);

    // vehicle_model_system in after ::Update but before ::PostUpdate to avoid any conflicts,
    // with model destruction but to also be before global transform is calculated.
    app.add_systems(
        PostUpdate,
        (vehicle_model_system, vehicle_sound_system)
            .chain()
            .in_set(GameStages::AfterUpdate),
    );

    // Run zone change system just before physics sync which is after Update
    app.add_systems(
        Update,
        (
            zone_loader_system,
            game_zone_change_system.after(zone_loader_system),
        )
            .in_set(GameStages::ZoneChange),
    );

    // Run debug render stage last after physics update so it has accurate data
    app.add_systems(
        Update,
        (
            debug_render_collider_system,
            debug_render_skeleton_system,
            debug_render_directional_light_system,
        )
            .in_set(GameStages::DebugRender),
    );

    // Zone Viewer
    app.add_systems(OnEnter(AppState::ZoneViewer), zone_viewer_enter_system);

    // Model Viewer, we avoid deleting any entities during CoreStage::Update by using a custom
    // stage which runs after Update. We cannot run before Update because the on_enter system
    // below will have not run yet.
    app.add_systems(OnEnter(AppState::ModelViewer), model_viewer_enter_system);
    app.add_systems(OnExit(AppState::ModelViewer), model_viewer_exit_system);
    app.add_systems(
        PostUpdate,
        model_viewer_system
            .run_if(in_state(AppState::ModelViewer))
            .in_set(GameStages::ZoneChange)
            .before(EguiSet::ProcessOutput), // model_viewer_system renders UI so must be before egui
    );

    app.add_systems(
        Update,
        ui_settings_system.run_if(in_state(AppState::ModelViewer)),
    );

    // Game Login
    app.add_systems(OnEnter(AppState::GameLogin), login_state_enter_system)
        .add_systems(OnExit(AppState::GameLogin), login_state_exit_system);

    app.add_systems(
        Update,
        (login_system, login_event_system).run_if(in_state(AppState::GameLogin)),
    );

    app.add_systems(
        Update,
        (ui_login_system, ui_server_select_system)
            .run_if(in_state(AppState::GameLogin))
            .in_set(UiSystemSets::Ui)
            .after(login_system)
            .before(login_event_system),
    );

    // Game Character Select
    app.add_systems(
        OnEnter(AppState::GameCharacterSelect),
        character_select_enter_system,
    )
    .add_systems(
        OnExit(AppState::GameCharacterSelect),
        character_select_exit_system,
    );

    app.add_systems(
        Update,
        (
            character_select_system,
            character_select_input_system.after(UiSystemSets::UiFirst),
            character_select_models_system,
            character_select_event_system,
        )
            .run_if(in_state(AppState::GameCharacterSelect)),
    );

    app.add_systems(
        Update,
        (
            ui_character_create_system,
            ui_character_select_system,
            ui_character_select_name_tag_system,
        )
            .run_if(in_state(AppState::GameCharacterSelect))
            .in_set(UiSystemSets::Ui)
            .after(character_select_system)
            .after(character_select_input_system)
            .before(character_select_event_system),
    );

    // Game
    app.add_systems(
        Update,
        ui::ui_chat_bubble_system
            .in_set(UiSystemSets::UiFirst)
            .run_if(in_state(AppState::Game)),
    );
    app.init_resource::<UiStateDragAndDrop>()
        .init_resource::<RoseBrowserInput>()
        .init_resource::<UiStateWindows>()
        .init_resource::<UiStateDebugWindows>()
        .init_resource::<ClientEntityList>()
        .init_resource::<DebugRenderConfig>()
        .init_resource::<WorldTime>()
        .init_resource::<ZoneTime>()
        .init_resource::<SelectedTarget>();

    app.add_systems(OnEnter(AppState::Game), game_state_enter_system)
        // Don't run exit when transitioning from model or zone viewer
        .add_systems(
            OnTransition {
                from: AppState::Game,
                to: AppState::GameLogin,
            },
            game_state_exit_system,
        )
        .add_systems(
            OnTransition {
                from: AppState::Game,
                to: AppState::GameCharacterSelect,
            },
            game_state_exit_system,
        );

    app.add_systems(
        Update,
        (
            ability_values_system
                .before(UiSystemSets::Ui)
                .before(passive_recovery_system),
            clan_system,
            command_system
                .after(npc_model_update_system)
                .after(npc_model_add_collider_system)
                .after(spawn_effect_system),
            facing_direction_system.after(command_system),
            update_position_system.before(directional_light_system),
            collision_player_system_join_zoin
                .after(update_position_system)
                .before(collision_player_system),
            collision_height_only_system.after(update_position_system),
            collision_player_system.after(update_position_system),
            cooldown_system.before(GameSystemSets::Ui),
            client_entity_event_system.before(spawn_effect_system),
            use_item_event_system.before(spawn_effect_system),
            status_effect_system,
            systems::stealth_system::stealth_visibility_system.before(GameSystemSets::Ui),
            passive_recovery_system,
            quest_trigger_system,
            sound_trigger_system,
        )
            .run_if(in_state(AppState::Game)),
    );

    app.add_systems(
        PostUpdate,
        systems::stealth_system::stealth_model_opacity_system.run_if(in_state(AppState::Game)),
    );

    app.add_systems(
        Update,
        (
            (
                ui_bank_system
                    .after(conversation_dialog_system)
                    .before(ui_inventory_system),
                ui_chatbox_system.after(ui_game_menu_system),
                ui_character_info_system.after(ui_game_menu_system),
                ui_clan_system.after(ui_game_menu_system),
                ui_create_clan_system.after(ui_clan_system),
                ui_inventory_system.after(ui_game_menu_system),
                ui_game_menu_system,
                ui_hotbar_system
                    .after(ui_inventory_system)
                    .after(ui_skill_list_system)
                    .after(conversation_dialog_system),
                ui_minimap_system.after(ui_game_menu_system),
                ui_npc_store_system.after(ui_inventory_system),
                ui_party_system,
                ui_party_option_system,
                ui_personal_store_system.after(ui_inventory_system),
                ui_player_info_system,
            ),
            (
                ui_quest_list_system.after(ui_player_info_system),
                ui_respawn_system,
                ui_selected_target_system.after(ui_player_info_system),
                ui_skill_list_system.after(ui_game_menu_system),
                ui_skill_tree_system.after(ui_skill_list_system),
                ui_settings_system.after(ui_game_menu_system),
                ui_status_effects_system,
                conversation_dialog_system
                    .after(ui_chatbox_system)
                    .after(command_system)
                    .after(system_func_event_system),
            ),
        )
            .run_if(in_state(AppState::Game))
            .in_set(UiSystemSets::Ui),
    );

    app.add_systems(
        PreUpdate,
        (
            sync_native_keyboard_focus,
            rosebrowser_prepare_input_system.run_if(in_state(AppState::Game)),
        )
            .chain()
            .after(EguiSet::ProcessInput)
            .before(EguiSet::BeginFrame),
    );
    app.add_systems(
        Update,
        (
            rosebrowser_controls_system
                .after(GameSystemSets::Ui)
                .after(ui_exit_system),
            (
                game_mouse_input_system,
                rosebrowser_wasd_system,
                ui_item_drop_name_system,
            )
                .chain()
                .after(orbit_camera_system),
        )
            .run_if(in_state(AppState::Game)),
    );
    app.add_systems(
        Update,
        orbit_camera_system
            .after(GameSystemSets::Ui)
            .after(rosebrowser_controls_system),
    );

    if !systems_config.disable_player_command_system {
        app.add_systems(
            Update,
            (player_command_system
                .after(cooldown_system)
                .after(rosebrowser_wasd_system),)
                .run_if(in_state(AppState::Game)),
        );
    }

    app.add_systems(
        PostUpdate,
        ui_drag_and_drop_system.before(EguiSet::ProcessOutput),
    );

    // Setup network
    let (network_thread_tx, network_thread_rx) =
        tokio::sync::mpsc::unbounded_channel::<NetworkThreadMessage>();
    let network_thread = std::thread::spawn(move || run_network_thread(network_thread_rx));
    app.insert_resource(NetworkThread::new(network_thread_tx.clone()));

    // Run network systems before Update, so we can add/remove entities
    app.add_systems(
        PreUpdate,
        (
            login_connection_system,
            world_connection_system,
            game_connection_system,
        ),
    );

    app.add_systems(PostStartup, load_common_game_data);

    if let Some(app_builder) = systems_config.add_custom_systems.take() {
        app_builder(&mut app);
    }

    match config.game.network_version.as_str() {
        "irose" => {
            app.add_systems(PostUpdate, network_thread_system);
        }
        "custom" => {}
        unknown => panic!("Unknown game network version {}", unknown),
    };

    match config.game.ui_version.as_str() {
        "irose" => {
            app.add_systems(Startup, load_ui_resources);
        }
        "custom" => {}
        unknown => panic!("Unknown game ui version {}", unknown),
    };

    if let Some(game_data) = game_data {
        app.world.resource::<AssetServer>().add_loader(ZoneLoader {
            zone_list: game_data.zone_list.clone(),
        });
        app.insert_resource(SoundCache::new(game_data.sounds.len()))
            .insert_resource(game_data);
    }

    app.configure_sets(
        PostUpdate,
        (GameStages::AfterUpdate,).before(PhysicsSet::SyncBackend),
    );

    app.configure_sets(
        PostUpdate,
        (
            GameStages::ZoneChange,
            GameStages::ZoneChangeFlush,
            GameStages::AfterUpdate,
        )
            .chain()
            .before(PhysicsSet::SyncBackend),
    );

    app.configure_sets(
        PostUpdate,
        (GameStages::DebugRenderPreFlush, GameStages::DebugRender)
            .chain()
            .after(TransformSystem::TransformPropagate),
    );

    app.configure_sets(
        Update,
        (
            UiSystemSets::UiDebugMenu,
            UiSystemSets::UiFirst,
            UiSystemSets::Ui,
            UiSystemSets::UiLast,
            UiSystemSets::UiDebug,
            #[cfg(feature = "rmlui")]
            UiSystemSets::UiPresentation,
        )
            .chain()
            .in_set(GameSystemSets::Ui),
    );

    app.configure_sets(
        Update,
        (GameSystemSets::UpdateCamera, GameSystemSets::Ui).chain(),
    );

    #[cfg(feature = "rmlui")]
    rmlui::install(&mut app);

    app.run();

    network_thread_tx.send(NetworkThreadMessage::Exit).ok();
    network_thread.join().ok();
    Ok(())
}

fn load_game_data_irose(
    filesystem: &FilesystemConfig,
    vfs: &VirtualFilesystem,
) -> Result<GameData> {
    let shared = shared_catalogs::SharedCatalogs::load(filesystem.shared_assets(), vfs)?;
    let content = filesystem.client_assets();
    let (zone_list, pvp_zones) =
        client_catalogs::get_zone_list(content, shared.string_database.clone())?;

    Ok(GameData {
        ability_value_calculator: rose_game_irose::data::get_ability_value_calculator(
            shared.items.clone(),
            shared.skills.clone(),
            shared.npcs.clone(),
        ),
        animation_event_flags: rose_data_irose::get_animation_event_flags(),
        character_motion_database: shared.character_motion_database,
        client_strings: client_catalogs::get_client_strings(shared.string_database.clone())?,
        data_decoder: rose_data_irose::get_data_decoder(),
        effect_database: client_catalogs::get_effect_database(content, vfs)?,
        items: shared.items,
        job_class: shared.job_class,
        npcs: shared.npcs,
        quests: shared.quests,
        skills: shared.skills,
        skybox: client_catalogs::get_skybox_database(content, vfs)?,
        sounds: shared.sounds,
        status_effects: shared.status_effects,
        string_database: shared.string_database,
        zone_list: Arc::new(zone_list),
        pvp_zones,
        ltb_event: vfs.read_file::<LtbFile, _>("3DDATA/EVENT/ULNGTB_CON.LTB")?,
        zsc_event_object: vfs.read_file::<ZscFile, _>("3DDATA/SPECIAL/EVENT_OBJECT.ZSC")?,
        zsc_special_object: vfs.read_file::<ZscFile, _>("3DDATA/SPECIAL/LIST_DECO_SPECIAL.ZSC")?,
        stb_morph_object: vfs.read_file::<StbFile, _>("3DDATA/STB/LIST_MORPH_OBJECT.STB")?,
        character_select_positions: vec![
            Transform::from_translation(Vec3::new(5205.0, 1.0, -5205.0))
                .with_rotation(Quat::from_xyzw(0.0, 1.0, 0.0, 0.0))
                .with_scale(Vec3::new(1.5, 1.5, 1.5)),
            Transform::from_translation(Vec3::new(5202.70, 1.0, -5206.53))
                .with_rotation(Quat::from_xyzw(0.0, 1.0, 0.0, 0.0))
                .with_scale(Vec3::new(1.5, 1.5, 1.5)),
            Transform::from_translation(Vec3::new(5200.00, 1.0, -5207.07))
                .with_rotation(Quat::from_xyzw(0.0, 1.0, 0.0, 0.0))
                .with_scale(Vec3::new(1.5, 1.5, 1.5)),
            Transform::from_translation(Vec3::new(5197.30, 1.0, -5206.53))
                .with_rotation(Quat::from_xyzw(0.0, 1.0, 0.0, 0.0))
                .with_scale(Vec3::new(1.5, 1.5, 1.5)),
            Transform::from_translation(Vec3::new(5195.00, 1.0, -5205.00))
                .with_rotation(Quat::from_xyzw(0.0, 1.0, 0.0, 0.0))
                .with_scale(Vec3::new(1.5, 1.5, 1.5)),
        ],
    })
}

fn load_model_indexes(
    vfs: Arc<VirtualFilesystem>,
    data: &GameData,
    asset_server: Option<&AssetServer>,
) -> Result<ModelLoader> {
    ModelLoader::new(
        vfs,
        data.character_motion_database.clone(),
        data.effect_database.clone(),
        data.items.clone(),
        data.npcs.clone(),
        asset_server
            .map(|server| server.load("3DDATA/EFFECT/TRAIL.DDS"))
            .unwrap_or_default(),
        asset_server
            .map(|server| server.load("ETC/SPECULAR_SPHEREMAP.DDS"))
            .unwrap_or_default(),
    )
    .context("failed to load model indexes from the game data")
}

fn load_common_game_data(
    mut commands: Commands,
    vfs_resource: Res<VfsResource>,
    game_data: Res<GameData>,
    asset_server: Res<AssetServer>,
    mut damage_digit_materials: ResMut<Assets<DamageDigitMaterial>>,
    mut egui_context: EguiContexts,
    #[cfg(feature = "packed-assets")] mut packed_ui_font: ResMut<PackedUiFont>,
) {
    commands.insert_resource(SpecularTexture {
        image: asset_server.load("ETC/SPECULAR_SPHEREMAP.DDS"),
    });

    commands.insert_resource(
        load_model_indexes(vfs_resource.vfs.clone(), &game_data, Some(&asset_server))
            .unwrap_or_else(|error| panic!("{error:#}")),
    );

    commands.spawn((
        Camera3dBundle {
            camera: Camera {
                hdr: false,
                ..Default::default()
            },
            ..Default::default()
        },
        BloomSettings::NATURAL,
    ));

    commands.insert_resource(DamageDigitsSpawner::load(
        &asset_server,
        &mut damage_digit_materials,
    ));
    commands.insert_resource(ui::ChatBubbleTextures::load(
        &vfs_resource.vfs,
        &asset_server,
        &mut egui_context,
    ));

    #[cfg(feature = "packed-assets")]
    let font = egui::FontData::from_owned(std::mem::take(&mut packed_ui_font.0));
    #[cfg(not(feature = "packed-assets"))]
    let font = egui::FontData::from_static(include_bytes!("fonts/Ubuntu-M.ttf"));

    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("Ubuntu-M".to_owned(), font);

    fonts
        .families
        .entry(egui::FontFamily::Name("Ubuntu-M".into()))
        .or_default()
        .insert(0, "Ubuntu-M".to_owned());

    egui_context.ctx_mut().set_fonts(fonts);
}

#[cfg(test)]
mod asset_pack_tests {
    use super::*;
    use asset_pack::create_pack;
    use rose_file_readers::VfsFile;
    use std::fs;

    const KEY: AssetPackKey = [7; 32];

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let id = rand::random::<u64>();
            let path = std::env::temp_dir().join(format!("rose-client-packs-{id:016x}"));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn pack(&self, name: &str, virtual_path: &str, key: &AssetPackKey) -> PathBuf {
            let output = self.0.join(format!("{name}.pack"));
            let source = self.0.join(name);
            fs::write(&source, name.as_bytes()).unwrap();
            create_pack(&output, key, vec![(virtual_path.into(), source)]).unwrap();
            output
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn mounts_disjoint_packs_without_loose_fallback() {
        let dir = TempDir::new();
        let base = dir.pack("base", "3DDATA/STB/ITEMS.STB", &KEY);
        let catalogs = dir.pack("catalogs", "ROSEPORTAL/CATALOGS/SHARED/items.json", &KEY);
        fs::write(dir.0.join("LOOSE.JSON"), b"loose").unwrap();
        let mut config = FilesystemConfig {
            devices: vec![FilesystemDeviceConfig::Directory(
                dir.0.to_string_lossy().into_owned(),
            )],
            shared_catalogs: dir.0.clone(),
            client_catalogs: dir.0.clone(),
            ..Default::default()
        };
        assert!(config
            .create_virtual_filesystem()
            .unwrap()
            .exists("loose.json"));

        config
            .mount_asset_packs([base.as_path(), catalogs.as_path()], &KEY)
            .unwrap();
        let vfs = config.create_virtual_filesystem().unwrap();
        assert!(matches!(
            vfs.open_file("3ddata/stb/items.stb").unwrap(),
            VfsFile::Buffer(data) if data.as_slice() == b"base"
        ));
        assert_eq!(
            config
                .shared_assets()
                .read("items.json")
                .unwrap()
                .as_slice(),
            b"catalogs"
        );
        assert!(!vfs.exists("loose.json"));
        assert!(config.shared_assets().read("LOOSE.JSON").is_err());
        assert!(config.client_assets().read("LOOSE.JSON").is_err());
    }

    #[test]
    fn rejects_duplicate_normalized_paths_without_replacing_mount() {
        let dir = TempDir::new();
        let first = dir.pack("first", "3ddata/textures/Straße.dds", &KEY);
        let second = dir.pack("second", "3DDATA/TEXTURES/STRASSE.DDS", &KEY);
        let mut config = FilesystemConfig::default();
        config.mount_asset_pack(EncryptedAssetPack::open(&first, &KEY).unwrap());
        let original = config.create_virtual_filesystem().unwrap();

        let error = config
            .mount_asset_packs([first.as_path(), second.as_path()], &KEY)
            .unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("Duplicate asset-pack path 3DDATA/TEXTURES/STRASSE.DDS"),
            "{message}"
        );
        assert!(
            message.contains("first.pack") && message.contains("second.pack"),
            "{message}"
        );
        assert!(Arc::ptr_eq(
            &original,
            &config.create_virtual_filesystem().unwrap()
        ));
    }

    #[test]
    fn rejects_mount_if_any_index_cannot_authenticate() {
        let dir = TempDir::new();
        let first = dir.pack("first", "first.stb", &KEY);
        let second = dir.pack("second", "second.stb", &[8; 32]);
        let mut config = FilesystemConfig::default();

        let error = config
            .mount_asset_packs([first.as_path(), second.as_path()], &KEY)
            .unwrap_err();
        assert!(format!("{error:#}").contains("asset-pack index authentication failed"));
        assert!(config.pack_vfs().is_none());
    }
}
