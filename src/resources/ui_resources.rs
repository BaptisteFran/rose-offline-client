use std::collections::HashMap;

#[cfg(test)]
use std::path::Path;

use bevy::{
    asset::LoadState,
    prelude::{
        AssetServer, Assets, Commands, Handle, Image, Query, Res, ResMut, Resource, Vec2, With,
    },
    render::{
        render_resource::{AddressMode, SamplerDescriptor},
        texture::ImageSampler,
    },
    window::{CursorGrabMode, CursorIcon, PrimaryWindow, Window},
};
use bevy_egui::{egui, EguiContexts, EguiRequestedCursor};
use enum_map::{enum_map, Enum, EnumMap};

use rose_file_readers::{IdFile, TsiFile, TsiSprite, VirtualFilesystem};

use crate::{
    asset_source::{AssetDirectory, ITEM_ICON_SHEETS_PREFIX},
    exe_resource_loader::ExeResourceCursor,
    ui::widgets::{Dialog, Widget},
    Config, VfsResource,
};

// RoseBrowser's item icon IDs index 13×13 grids of 40-pixel cells.
const ITEM_ICON_COLUMNS: usize = 13;
const ITEM_ICONS_PER_SHEET: usize = ITEM_ICON_COLUMNS * ITEM_ICON_COLUMNS;
const ITEM_ICON_SIZE: i32 = 40;
const FIRST_IMPORTED_ITEM_SHEET: usize = 15;
const LAST_IMPORTED_ITEM_SHEET: usize = 99;

#[derive(Clone)]
pub struct UiSprite {
    pub texture_id: egui::TextureId,
    pub uv: egui::Rect,
    pub width: f32,
    pub height: f32,
}

impl UiSprite {
    pub fn draw(&self, ui: &mut egui::Ui, pos: egui::Pos2) {
        let rect = egui::Rect::from_min_size(pos, egui::vec2(self.width, self.height));
        let mut mesh = egui::epaint::Mesh::with_texture(self.texture_id);
        mesh.add_rect_with_uv(rect, self.uv, egui::Color32::WHITE);
        ui.painter().add(egui::epaint::Shape::mesh(mesh));
    }

    pub fn draw_stretched(&self, ui: &mut egui::Ui, rect: egui::Rect) {
        let mut mesh = egui::epaint::Mesh::with_texture(self.texture_id);
        mesh.add_rect_with_uv(rect, self.uv, egui::Color32::WHITE);
        ui.painter().add(egui::epaint::Shape::mesh(mesh));
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Enum)]
pub enum UiSpriteSheetType {
    Ui,
    ExUi,
    Item,
    Skill,
    StateIcon,
    ItemSocketGem,
    ItemSocketEmpty,
    MinimapArrow,
    ClanMarkBackground,
    ClanMarkForeground,
    TargetMark,
}

#[derive(Clone)]
pub struct UiTexture {
    pub handle: Handle<Image>,
    pub texture_id: egui::TextureId,
    pub size: Option<Vec2>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlases_without_legacy_id_files_have_no_named_sprites() {
        let sheet = UiSpriteSheet::default();
        assert_eq!(sheet.index_by_name("UI18_PARTYOPTION_TOP"), None);
    }

    #[test]
    fn indexed_item_icons_preserve_legacy_rects_and_sparse_sheet_numbers() {
        let texture = |id| UiTexture {
            handle: Handle::default(),
            texture_id: egui::TextureId::User(id),
            size: Some(Vec2::splat(512.0)),
        };
        let sheet = UiSpriteSheet {
            sprites: vec![TsiSprite {
                texture_id: 0,
                left: 10,
                top: 20,
                right: 24,
                bottom: 44,
                name: String::new(),
            }],
            loaded_textures: vec![texture(0), texture(1), texture(2)],
            grid_textures: HashMap::from([(17, 1), (99, 2)]),
            ..Default::default()
        };

        let original = sheet.sprite(0).unwrap();
        assert_eq!(original.texture_id, egui::TextureId::User(0));
        assert_eq!((original.width, original.height), (15.0, 25.0));
        assert_eq!(original.uv.min, egui::pos2(10.5 / 512.0, 20.5 / 512.0));
        assert!(sheet.sprite(97 * 169).is_none());
        assert_eq!(
            sheet.sprite(98 * 169).unwrap().texture_id,
            egui::TextureId::User(2)
        );
        assert_eq!(
            sheet.texture_and_bounds(2835).unwrap().1,
            [40, 400, 79, 439]
        );
    }

    #[test]
    #[ignore = "requires the PNG icon sheets under rosebrowser/client/img/icons"]
    fn rosebrowser_png_sheets_load_pucks_wing_and_edge_cells() {
        use bevy::{
            asset::AssetPlugin,
            ecs::system::SystemState,
            prelude::{AddAsset, App, MinimalPlugins},
            render::render_resource::TextureFormat,
        };
        use bevy_egui::EguiUserTextures;

        let config = crate::FilesystemConfig {
            client_catalogs: Path::new(env!("CARGO_MANIFEST_DIR")).join("../rosebrowser/content"),
            ..Default::default()
        };
        let dir = config.item_icon_sheets_dir();
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .add_asset::<Image>()
            .init_resource::<EguiUserTextures>();
        let mut state = SystemState::<(ResMut<Assets<Image>>, EguiContexts)>::new(&mut app.world);
        let (mut images, mut egui_context) = state.get_mut(&mut app.world);
        let mut sheet = UiSpriteSheet::default();
        load_imported_item_sheets(
            &mut sheet,
            AssetDirectory::Loose(&dir),
            &mut images,
            &mut egui_context,
        );

        let (texture, _) = sheet.texture_and_bounds(2835).unwrap();
        let image = images.get(&texture.handle).unwrap();
        let source = image::open(dir.join("ICON17.png")).unwrap().into_rgba8();
        assert_eq!(&image.data, source.as_raw());
        assert_eq!(image.texture_descriptor.format, TextureFormat::Rgba8Unorm);
        let wing = sheet.sprite(2835).unwrap();
        assert_eq!(wing.texture_id, texture.texture_id);
        assert_eq!((wing.width, wing.height), (40.0, 40.0));
        assert_eq!(wing.uv.min, egui::pos2(40.5 / 512.0, 400.5 / 512.0));

        let (edge_texture, _) = sheet.texture_and_bounds(2378).unwrap();
        let edge_image = images.get(&edge_texture.handle).unwrap();
        assert!(sheet.sprite(2378).unwrap().uv.max.x > 1.0);
        assert!(matches!(
            edge_image.sampler_descriptor,
            ImageSampler::Descriptor(SamplerDescriptor {
                address_mode_u: AddressMode::Repeat,
                address_mode_v: AddressMode::Repeat,
                ..
            })
        ));
    }
}

#[derive(Default)]
pub struct UiSpriteSheet {
    pub sprites: Vec<TsiSprite>,
    pub loaded_textures: Vec<UiTexture>,
    pub sprites_by_name: Option<IdFile>,
    grid_textures: HashMap<usize, usize>,
}

impl UiSpriteSheet {
    fn index_by_name(&self, name: &str) -> Option<usize> {
        self.sprites_by_name
            .as_ref()?
            .get(name)
            .map(|id| *id as usize)
    }

    fn texture_and_bounds(&self, index: usize) -> Option<(&UiTexture, [i32; 4])> {
        if let Some(sprite) = self.sprites.get(index) {
            let texture = self.loaded_textures.get(sprite.texture_id as usize)?;
            return Some((
                texture,
                [sprite.left, sprite.top, sprite.right, sprite.bottom],
            ));
        }

        let sheet_number = index / ITEM_ICONS_PER_SHEET + 1;
        let texture = self
            .loaded_textures
            .get(*self.grid_textures.get(&sheet_number)?)?;
        let cell = index % ITEM_ICONS_PER_SHEET;
        let left = (cell % ITEM_ICON_COLUMNS) as i32 * ITEM_ICON_SIZE;
        let top = (cell / ITEM_ICON_COLUMNS) as i32 * ITEM_ICON_SIZE;
        Some((
            texture,
            [
                left,
                top,
                left + ITEM_ICON_SIZE - 1,
                top + ITEM_ICON_SIZE - 1,
            ],
        ))
    }

    fn sprite(&self, index: usize) -> Option<UiSprite> {
        let (texture, [left, top, right, bottom]) = self.texture_and_bounds(index)?;
        let size = texture.size?;
        if size.x <= 0.0 || size.y <= 0.0 {
            return None;
        }

        Some(UiSprite {
            texture_id: texture.texture_id,
            uv: egui::Rect::from_min_max(
                egui::pos2((left as f32 + 0.5) / size.x, (top as f32 + 0.5) / size.y),
                egui::pos2(
                    (right as f32 + 0.5) / size.x,
                    (bottom as f32 + 0.5) / size.y,
                ),
            ),
            width: (right + 1 - left) as f32,
            height: (bottom + 1 - top) as f32,
        })
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default, Enum)]
pub enum UiCursorType {
    #[default]
    Default,
    Attack,
    Inventory,
    PickupItem,
    Left,
    Right,
    Npc,
    User,
    Wheel,
    NoUi,
    Repair,
    Appraisal,
}

#[derive(Default, Clone)]
pub struct UiCursor {
    pub handle: Handle<ExeResourceCursor>,
    pub cursor: Option<CursorIcon>,
}

impl UiCursor {
    pub fn new(handle: Handle<ExeResourceCursor>) -> Self {
        Self {
            handle,
            cursor: None,
        }
    }
}

#[derive(Resource)]
pub struct UiResources {
    pub loaded_all_textures: bool,
    pub sprite_sheets: EnumMap<UiSpriteSheetType, Option<UiSpriteSheet>>,

    pub dialog_files: HashMap<String, Handle<Dialog>>,
    pub dialog_login: Handle<Dialog>,
    pub dialog_bank: Handle<Dialog>,
    pub dialog_character_info: Handle<Dialog>,
    pub dialog_chatbox: Handle<Dialog>,
    pub dialog_clan: Handle<Dialog>,
    pub dialog_create_avatar: Handle<Dialog>,
    pub dialog_create_clan: Handle<Dialog>,
    pub dialog_game_menu: Handle<Dialog>,
    pub dialog_inventory: Handle<Dialog>,
    pub dialog_message_box: Handle<Dialog>,
    pub dialog_number_input: Handle<Dialog>,
    pub dialog_minimap: Handle<Dialog>,
    pub dialog_npc_store: Handle<Dialog>,
    pub dialog_npc_transaction: Handle<Dialog>,
    pub dialog_party: Handle<Dialog>,
    pub dialog_party_option: Handle<Dialog>,
    pub dialog_personal_store: Handle<Dialog>,
    pub dialog_player_info: Handle<Dialog>,
    pub dialog_quest_list: Handle<Dialog>,
    pub dialog_respawn: Handle<Dialog>,
    pub dialog_select_server: Handle<Dialog>,
    pub dialog_exit: Handle<Dialog>,
    pub dialog_skill_list: Handle<Dialog>,
    pub dialog_skill_tree: Handle<Dialog>,
    pub skill_tree_dealer: Handle<Dialog>,
    pub skill_tree_hawker: Handle<Dialog>,
    pub skill_tree_muse: Handle<Dialog>,
    pub skill_tree_soldier: Handle<Dialog>,

    pub cursors: EnumMap<UiCursorType, UiCursor>,
}

#[derive(Default, Resource)]
pub struct UiRequestedCursor {
    pub moving_camera: bool,
    pub world_cursor: UiCursorType,
}

impl UiResources {
    pub fn get_sprite(&self, module_id: i32, sprite_name: &str) -> Option<UiSprite> {
        let sprite_sheet_type = match module_id {
            0 => UiSpriteSheetType::Ui,
            1 => UiSpriteSheetType::Item,
            3 => UiSpriteSheetType::ExUi,
            4 => UiSpriteSheetType::Skill,
            5 => UiSpriteSheetType::StateIcon,
            6 => UiSpriteSheetType::ItemSocketGem,
            7 => UiSpriteSheetType::ClanMarkBackground,
            8 => UiSpriteSheetType::ClanMarkForeground,
            9 => UiSpriteSheetType::TargetMark,
            _ => return None,
        };
        let sprite_index = self.sprite_sheets[sprite_sheet_type]
            .as_ref()?
            .index_by_name(sprite_name)?;
        self.get_sprite_by_index(sprite_sheet_type, sprite_index)
    }

    pub fn get_sprite_by_index(
        &self,
        sprite_sheet_type: UiSpriteSheetType,
        sprite_index: usize,
    ) -> Option<UiSprite> {
        self.sprite_sheets[sprite_sheet_type]
            .as_ref()?
            .sprite(sprite_index)
    }

    pub fn get_sprite_image(&self, module_id: i32, sprite_name: &str) -> Option<&Handle<Image>> {
        let sprite_sheet_type = match module_id {
            0 => UiSpriteSheetType::Ui,
            1 => UiSpriteSheetType::Item,
            3 => UiSpriteSheetType::ExUi,
            4 => UiSpriteSheetType::Skill,
            5 => UiSpriteSheetType::StateIcon,
            6 => UiSpriteSheetType::ItemSocketGem,
            9 => UiSpriteSheetType::TargetMark,
            _ => return None,
        };
        let sprite_index = self.sprite_sheets[sprite_sheet_type]
            .as_ref()?
            .index_by_name(sprite_name)?;
        self.get_sprite_image_by_index(sprite_sheet_type, sprite_index)
    }

    pub fn get_sprite_image_by_index(
        &self,
        sprite_sheet_type: UiSpriteSheetType,
        sprite_index: usize,
    ) -> Option<&Handle<Image>> {
        let (texture, _) = self.sprite_sheets[sprite_sheet_type]
            .as_ref()?
            .texture_and_bounds(sprite_index)?;
        Some(&texture.handle)
    }

    pub fn get_item_socket_sprite(&self) -> Option<UiSprite> {
        let texture = &self.sprite_sheets[UiSpriteSheetType::ItemSocketEmpty]
            .as_ref()?
            .loaded_textures[0];
        let texture_size = texture.size?;

        Some(UiSprite {
            texture_id: self.sprite_sheets[UiSpriteSheetType::ItemSocketEmpty]
                .as_ref()?
                .loaded_textures[0]
                .texture_id,
            uv: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            width: texture_size.x,
            height: texture_size.y,
        })
    }

    pub fn get_minimap_player_sprite(&self) -> Option<UiSprite> {
        let texture = &self.sprite_sheets[UiSpriteSheetType::MinimapArrow]
            .as_ref()?
            .loaded_textures[0];
        let texture_size = texture.size?;

        Some(UiSprite {
            texture_id: self.sprite_sheets[UiSpriteSheetType::MinimapArrow]
                .as_ref()?
                .loaded_textures[0]
                .texture_id,
            uv: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            width: texture_size.x,
            height: texture_size.y,
        })
    }
}

fn load_ui_spritesheet(
    vfs: &VirtualFilesystem,
    asset_server: &AssetServer,
    egui_context: &mut EguiContexts,
    tsi_path: &str,
    id_path: &str,
) -> Result<UiSpriteSheet, anyhow::Error> {
    let tsi_file = vfs.read_file::<TsiFile, _>(tsi_path)?;
    let id_file = if id_path.is_empty() || !vfs.exists(id_path) {
        None
    } else {
        Some(vfs.read_file::<IdFile, _>(id_path)?)
    };

    let mut loaded_textures = Vec::new();
    for tsi_texture in tsi_file.textures.iter() {
        let handle = asset_server.load(format!("3DDATA/CONTROL/RES/{}", tsi_texture.filename));
        let texture_id = egui_context.add_image(handle.clone_weak());
        loaded_textures.push(UiTexture {
            handle,
            texture_id,
            size: None,
        });
    }

    Ok(UiSpriteSheet {
        sprites: tsi_file.sprites,
        loaded_textures,
        sprites_by_name: id_file,
        ..Default::default()
    })
}

fn load_item_spritesheet(
    vfs: &VirtualFilesystem,
    asset_server: &AssetServer,
    egui_context: &mut EguiContexts,
    images: &mut Assets<Image>,
    imported_dir: AssetDirectory<'_>,
) -> Option<UiSpriteSheet> {
    let mut sheet = load_ui_spritesheet(
        vfs,
        asset_server,
        egui_context,
        "3DDATA/CONTROL/RES/ITEM1.TSI",
        "",
    )
    .unwrap_or_else(|error| {
        log::warn!("Could not load ITEM1.TSI: {error}");
        UiSpriteSheet::default()
    });
    load_imported_item_sheets(&mut sheet, imported_dir, images, egui_context);
    (!sheet.loaded_textures.is_empty()).then_some(sheet)
}

fn load_imported_item_sheets(
    sheet: &mut UiSpriteSheet,
    assets: AssetDirectory<'_>,
    images: &mut Assets<Image>,
    egui_context: &mut EguiContexts,
) {
    if let AssetDirectory::Loose(dir) = assets {
        if !dir.is_dir() {
            log::warn!(
                "RoseBrowser item icon sheets not found at {}",
                dir.display()
            );
            return;
        }
    }

    for number in FIRST_IMPORTED_ITEM_SHEET..=LAST_IMPORTED_ITEM_SHEET {
        if sheet.sprites.len() >= number * ITEM_ICONS_PER_SHEET {
            continue;
        }
        let name = format!("ICON{number:02}.png");
        let png = match assets.read_optional(&name) {
            Ok(Some(bytes)) => {
                match image::load_from_memory_with_format(&bytes, image::ImageFormat::Png) {
                    Ok(png) => png,
                    Err(error) => {
                        log::warn!(
                            "Could not decode item icon sheet {}: {error}",
                            assets.describe(&name)
                        );
                        continue;
                    }
                }
            }
            // Sheet numbers are sparse; an absent file must not shift later icon IDs.
            Ok(None) => continue,
            Err(error) => {
                log::warn!("Could not load item icon sheet: {error:#}");
                continue;
            }
        };
        // egui composites into a non-sRGB target. Keep the display-space bytes,
        // as the legacy DDS loader does, instead of linearizing them on sample.
        let mut image =
            Image::from_dynamic(image::DynamicImage::ImageRgba8(png.into_rgba8()), false);
        // The last cells extend past the 512px atlas edge. Match CSS background tiling.
        image.sampler_descriptor = ImageSampler::Descriptor(SamplerDescriptor {
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            ..ImageSampler::linear_descriptor()
        });
        let size = Some(image.size());
        let handle = images.add(image);
        let texture_id = egui_context.add_image(handle.clone_weak());
        sheet
            .grid_textures
            .insert(number, sheet.loaded_textures.len());
        sheet.loaded_textures.push(UiTexture {
            handle,
            texture_id,
            size,
        });
    }
}

pub fn update_ui_resources(
    mut ui_resources: ResMut<UiResources>,
    images: Res<Assets<Image>>,
    cursors: Res<Assets<ExeResourceCursor>>,
    asset_server: Res<AssetServer>,
    mut dialog_assets: ResMut<Assets<Dialog>>,
    mut egui_context: EguiContexts,
) {
    if ui_resources.loaded_all_textures {
        return;
    }

    let mut loaded_all = true;

    for spritesheet in ui_resources
        .sprite_sheets
        .iter_mut()
        .filter_map(|(_, spritesheet)| spritesheet.as_mut())
    {
        for texture in spritesheet.loaded_textures.iter_mut() {
            if texture.size.is_some() {
                continue;
            }

            if let Some(image) = images.get(&texture.handle) {
                texture.size = Some(image.size());
            } else if matches!(
                asset_server.get_load_state(&texture.handle),
                LoadState::Failed
            ) {
                texture.size = Some(Vec2::ZERO);
            } else {
                loaded_all = false;
            }
        }
    }

    for (_, ui_cursor) in ui_resources.cursors.iter_mut() {
        if ui_cursor.cursor.is_some() {
            continue;
        }

        if let Some(resource_cursor) = cursors.get(&ui_cursor.handle) {
            ui_cursor.cursor = Some(resource_cursor.cursor.clone());
        } else if matches!(
            asset_server.get_load_state(&ui_cursor.handle),
            LoadState::Failed
        ) {
            ui_cursor.cursor = Some(CursorIcon::Default);
        } else {
            loaded_all = false;
        }
    }

    let mut load_skill_tree = |skill_tree: &Handle<Dialog>| {
        if let Some(skill_tree) = dialog_assets.get_mut(skill_tree) {
            for widget in skill_tree.widgets.iter_mut() {
                if let Widget::Skill(skill_widget) = widget {
                    if let Some(texture) = skill_widget.ui_texture.as_mut() {
                        if let Some(image) = images.get(&texture.handle) {
                            texture.size = Some(image.size());
                        } else if matches!(
                            asset_server.get_load_state(&texture.handle),
                            LoadState::Failed
                        ) {
                            texture.size = Some(Vec2::ZERO);
                        } else {
                            loaded_all = false;
                        }
                    } else {
                        let handle = asset_server
                            .load(format!("3DDATA/CONTROL/RES/{}", &skill_widget.image));
                        let texture_id = egui_context.add_image(handle.clone_weak());
                        skill_widget.ui_texture = Some(UiTexture {
                            handle,
                            texture_id,
                            size: None,
                        });
                        loaded_all = false;
                    }
                }
            }
        } else if skill_tree != &Handle::default()
            && !matches!(asset_server.get_load_state(skill_tree), LoadState::Failed)
        {
            loaded_all = false;
        }
    };

    load_skill_tree(&ui_resources.skill_tree_soldier);
    load_skill_tree(&ui_resources.skill_tree_muse);
    load_skill_tree(&ui_resources.skill_tree_hawker);
    load_skill_tree(&ui_resources.skill_tree_dealer);

    ui_resources.loaded_all_textures = loaded_all;
}

pub fn load_ui_resources(
    mut commands: Commands,
    config: Res<Config>,
    vfs_resource: Res<VfsResource>,
    asset_server: Res<AssetServer>,
    mut images: ResMut<Assets<Image>>,
    mut egui_context: EguiContexts,
) {
    let vfs = &vfs_resource.vfs;

    let dialog_filenames = [
        "DELIVERYSTORE.XML",
        "DLGADDFRIEND.XML",
        "DLGAVATA.XML",
        "DLGAVATARSTORE.XML",
        "DLGBANK.XML",
        "DLGCHAT.XML",
        "DLGCHATFILTER.XML",
        "DLGCHATROOM.XML",
        "DLGCLAN.XML",
        "DLGCLANREGNOTICE.XML",
        "DLGCOMM.XML",
        "DLGCREATEAVATAR.XML",
        "DLGDEAL.XML",
        "DLGDIALOG.XML",
        "DLGDIALOGEVENT.XML",
        "DLGEXCHANGE.XML",
        "DLGGOODS.XML",
        "DLGHELP.XML",
        "DLGINFO.XML",
        "DLGINPUTNAME.XML",
        "DLGITEM.XML",
        "DLGLOGIN.XML",
        "DLGMAKE.XML",
        "DLGMEMO.XML",
        "DLGMEMOVIEW.XML",
        "DLGMENU.XML",
        "DLGMINIMAP.XML",
        "DLGNINPUT.XML",
        "DLGNOTIFY.XML",
        "DLGOPTION.XML",
        "DLGORGANIZECLAN.XML",
        "DLGPARTY.XML",
        "DLGPARTYOPTION.XML",
        "DLGPRIVATECHAT.XML",
        "DLGPRIVATESTORE.XML",
        "DLGQUEST.XML",
        "DLGQUICKBAR.XML",
        "DLGRESTART.XML",
        "DLGSELAVATAR.XML",
        "DLGSELECTEVENT.XML",
        "DLGSELONLYSVR.XML",
        "DLGSELSVR.XML",
        "DLGSEPARATE.XML",
        "DLGSKILL.XML",
        "DLGSKILLTREE.XML",
        "DLGSTORE.XML",
        "DLGSYSTEM.XML",
        "DLGSYSTEMMSG.XML",
        "DLGUPGRADE.XML",
        "MSGBOX.XML",
        "SKILLTREE_DEALER.XML",
        "SKILLTREE_HOWKER.XML",
        "SKILLTREE_MUSE.XML",
        "SKILLTREE_SOLDIER.XML",
    ];

    let mut dialog_files = HashMap::new();
    let mut missing_dialogs = 0;
    for filename in dialog_filenames {
        let path = format!("3DDATA/CONTROL/XML/{filename}");
        let handle = if vfs.exists(path.as_str()) {
            asset_server.load(path)
        } else {
            missing_dialogs += 1;
            Handle::default()
        };
        dialog_files.insert(filename.to_string(), handle);
    }
    if missing_dialogs > 0 {
        log::info!("{missing_dialogs} legacy XML dialogs are not in the asset pack; only ported native screens are available without them");
    }

    let load_cursor = |name, resource_id| {
        let path = format!("RES/{name}.CUR");
        if vfs.exists(path.as_str()) {
            UiCursor::new(asset_server.load(path))
        } else if vfs.exists("trose.exe") {
            UiCursor::new(asset_server.load(format!("trose.exe#cursor_{resource_id}")))
        } else {
            UiCursor {
                cursor: Some(CursorIcon::Default),
                ..Default::default()
            }
        }
    };

    let mut style = (*egui_context.ctx_mut().style()).clone();
    style.visuals.menu_rounding = egui::Rounding::same(2.0);
    style.visuals.window_fill = egui::Color32::from_rgba_unmultiplied(10, 10, 10, 220);
    style.visuals.window_stroke = egui::Stroke::NONE;
    style.visuals.popup_shadow = egui::epaint::Shadow::NONE;
    style.visuals.window_shadow = egui::epaint::Shadow::NONE;
    style.visuals.widgets.noninteractive.fg_stroke.color = egui::Color32::WHITE;
    style.interaction.show_tooltips_only_when_still = false;
    egui_context.ctx_mut().set_style(style);

    commands.init_resource::<UiRequestedCursor>();
    commands.insert_resource(UiResources {
        loaded_all_textures: false,
        sprite_sheets: enum_map! {
            UiSpriteSheetType::Ui => load_ui_spritesheet(vfs, &asset_server, &mut egui_context, "3DDATA/CONTROL/RES/UI.TSI", "3DDATA/CONTROL/XML/UI_STRID.ID").map_err(|e| { log::warn!("Error loading ui resource: {}", e); e }).ok(),
            UiSpriteSheetType::ExUi => load_ui_spritesheet(vfs, &asset_server, &mut egui_context,  "3DDATA/CONTROL/RES/EXUI.TSI", "3DDATA/CONTROL/XML/EXUI_STRID.ID").map_err(|e| { log::warn!("Error loading ui resource: {}", e); e }).ok(),
            UiSpriteSheetType::StateIcon => load_ui_spritesheet(vfs, &asset_server, &mut egui_context,  "3DDATA/CONTROL/RES/STATEICON.TSI", "").map_err(|e| { log::warn!("Error loading ui resource: {}", e); e }).ok(),
            UiSpriteSheetType::Skill => load_ui_spritesheet(vfs, &asset_server, &mut egui_context,  "3DDATA/CONTROL/RES/SKILLICON.TSI", "").map_err(|e| { log::warn!("Error loading ui resource: {}", e); e }).ok(),
            UiSpriteSheetType::Item => {
                let icon_dir = config.filesystem.item_icon_sheets_dir();
                let icons = match config.filesystem.pack_vfs() {
                    Some(vfs) => AssetDirectory::Packed(vfs, ITEM_ICON_SHEETS_PREFIX),
                    None => AssetDirectory::Loose(&icon_dir),
                };
                load_item_spritesheet(vfs, &asset_server, &mut egui_context, &mut images, icons)
            },
            UiSpriteSheetType::ItemSocketGem => load_ui_spritesheet(vfs, &asset_server, &mut egui_context,  "3DDATA/CONTROL/RES/SOKETJAM.TSI", "").map_err(|e| { log::warn!("Error loading ui resource: {}", e); e }).ok(),
            UiSpriteSheetType::TargetMark => load_ui_spritesheet(vfs, &asset_server, &mut egui_context,  "3DDATA/CONTROL/RES/TARGETMARK.TSI", "").map_err(|e| { log::warn!("Error loading ui resource: {}", e); e }).ok(),
            UiSpriteSheetType::ClanMarkForeground => load_ui_spritesheet(vfs, &asset_server, &mut egui_context,  "3DDATA/CONTROL/RES/CLANCENTER.TSI", "").map_err(|e| { log::warn!("Error loading ui resource: {}", e); e }).ok(),
            UiSpriteSheetType::ClanMarkBackground => load_ui_spritesheet(vfs, &asset_server, &mut egui_context,  "3DDATA/CONTROL/RES/CLANBACK.TSI", "").map_err(|e| { log::warn!("Error loading ui resource: {}", e); e }).ok(),
            UiSpriteSheetType::MinimapArrow => {
                let handle = asset_server.load("3DDATA/CONTROL/RES/MINIMAP_ARROW.TGA");
                let texture_id = egui_context.add_image(handle.clone_weak());

                Some(UiSpriteSheet {
                    sprites: vec![
                        TsiSprite { texture_id: 0, left: 0, top: 0, right: 0, bottom: 0, name: String::default() },
                    ],
                    loaded_textures: vec![
                        UiTexture { handle, texture_id, size: None },
                    ],
                    ..Default::default()
                })
            }
            UiSpriteSheetType::ItemSocketEmpty => {
                let handle = asset_server.load("3DDATA/CONTROL/RES/SOKET.DDS");
                let texture_id = egui_context.add_image(handle.clone_weak());

                Some(UiSpriteSheet {
                    sprites: vec![
                        TsiSprite { texture_id: 0, left: 0, top: 0, right: 0, bottom: 0, name: String::default() },
                    ],
                    loaded_textures: vec![
                        UiTexture { handle, texture_id, size: None },
                    ],
                    ..Default::default()
                })
            }
        },
        dialog_bank: dialog_files["DLGBANK.XML"].clone(),
        dialog_character_info: dialog_files["DLGAVATA.XML"].clone(),
        dialog_chatbox: dialog_files["DLGCHAT.XML"].clone(),
        dialog_clan: dialog_files["DLGCLAN.XML"].clone(),
        dialog_create_avatar: dialog_files[
            "DLGCREATEAVATAR.XML"].clone(),
            dialog_create_clan: dialog_files[
                "DLGORGANIZECLAN.XML"].clone(),
        dialog_game_menu: dialog_files["DLGMENU.XML"].clone(),
        dialog_inventory: dialog_files["DLGITEM.XML"].clone(),
        dialog_login: dialog_files["DLGLOGIN.XML"].clone(),
        dialog_message_box: dialog_files["MSGBOX.XML"].clone(),
        dialog_number_input: dialog_files["DLGNINPUT.XML"].clone(),
        dialog_minimap: dialog_files["DLGMINIMAP.XML"].clone(),
        dialog_npc_store:  dialog_files["DLGSTORE.XML"].clone(),
        dialog_npc_transaction:  dialog_files["DLGDEAL.XML"].clone(),
        dialog_party: dialog_files["DLGPARTY.XML"].clone(),
        dialog_party_option: dialog_files["DLGPARTYOPTION.XML"].clone(),
        dialog_personal_store: dialog_files["DLGAVATARSTORE.XML"].clone(),
        dialog_player_info: dialog_files["DLGINFO.XML"].clone(),
        dialog_quest_list: dialog_files["DLGQUEST.XML"].clone(),
        dialog_respawn: dialog_files["DLGRESTART.XML"].clone(),
        dialog_select_server: dialog_files["DLGSELSVR.XML"].clone(),
        dialog_exit: dialog_files["DLGSYSTEM.XML"].clone(),
        dialog_skill_list: dialog_files["DLGSKILL.XML"].clone(),
        dialog_skill_tree: dialog_files["DLGSKILLTREE.XML"].clone(),
        skill_tree_dealer: dialog_files["SKILLTREE_DEALER.XML"].clone(),
        skill_tree_hawker: dialog_files["SKILLTREE_HOWKER.XML"].clone(),
        skill_tree_muse: dialog_files["SKILLTREE_MUSE.XML"].clone(),
        skill_tree_soldier: dialog_files["SKILLTREE_SOLDIER.XML"].clone(),
        dialog_files,

        cursors: enum_map! {
            UiCursorType::Default => load_cursor("DEFAULT", 196),
            UiCursorType::Attack => load_cursor("ATTACK", 190),
            UiCursorType::Inventory => load_cursor("ITEM_INVEN", 195),
            UiCursorType::PickupItem => load_cursor("ITEM_PICK", 194),
            UiCursorType::Left => load_cursor("LEFT", 193),
            UiCursorType::Right => load_cursor("RIGHT", 191),
            UiCursorType::Npc => load_cursor("NPC", 192),
            UiCursorType::User => load_cursor("USER", 199),
            UiCursorType::Wheel => load_cursor("WHEEL", 197),
            UiCursorType::NoUi => load_cursor("DEFAULT", 201),
            UiCursorType::Repair => load_cursor("REPAIR", 203),
            UiCursorType::Appraisal => load_cursor("USER", 206),
        },
    });
}

pub fn ui_requested_cursor_apply_system(
    mut query_window: Query<&mut Window, With<PrimaryWindow>>,
    ui_requested_cursor: Res<UiRequestedCursor>,
    egui_requested_cursor: Res<EguiRequestedCursor>,
    ui_resources: Res<UiResources>,
    mut egui_ctx: EguiContexts,
) {
    let Ok(mut window) = query_window.get_single_mut() else {
        return;
    };

    if egui_ctx.ctx_mut().wants_pointer_input() {
        // Allow text selection cursor, otherwise use the default in game cursor icon
        let requested_icon = match egui_requested_cursor.cursor {
            CursorIcon::Text => &CursorIcon::Text,
            _ => ui_resources.cursors[UiCursorType::Default]
                .cursor
                .as_ref()
                .unwrap_or(&CursorIcon::Default),
        };

        if window.cursor.icon != *requested_icon {
            window.cursor.icon = requested_icon.clone();
        }
    } else {
        let world_cursor = if matches!(window.cursor.grab_mode, CursorGrabMode::None) {
            ui_resources.cursors[ui_requested_cursor.world_cursor]
                .cursor
                .as_ref()
                .unwrap_or(&CursorIcon::Default)
        } else {
            ui_resources.cursors[UiCursorType::Wheel]
                .cursor
                .as_ref()
                .unwrap_or(&CursorIcon::Default)
        };

        if window.cursor.icon != *world_cursor {
            window.cursor.icon = world_cursor.clone();
        }
    }
}
