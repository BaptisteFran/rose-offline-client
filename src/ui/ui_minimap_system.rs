use std::fmt::Write as _;

use bevy::{
    asset::LoadState,
    ecs::system::SystemParam,
    math::{Vec2, Vec3Swizzles},
    prelude::{
        AssetServer, Assets, Camera3d, EventWriter, Handle, Image, Local, Query, Res, ResMut,
        Transform, With, Without,
    },
};
use bevy_egui::{egui, EguiContexts};
use rose_data::ZoneId;
use rose_game_common::components::{CharacterInfo, Team};

#[cfg(feature = "packed-assets")]
use crate::resources::VfsResource;
use crate::{
    components::{FacingDirection, PartyInfo, PlayerCharacter, Position},
    resources::{CurrentZone, GameData, UiResources, UiSprite, UiSpriteSheetType},
    rmlui::{with_hit_ui, MapImage, Panel, RmlUiPort},
    ui::{
        rose_style,
        widgets::{DataBindings, Dialog, Widget},
        UiSoundEvent, UiStateWindows,
    },
    zone_loader::{ActiveDungeonLayout, ZoneLoaderAsset},
};

mod instance;

const MAP_BLOCK_PIXELS: f32 = 64.0;
const MAP_OUTLINE_PIXELS: f32 = 64.0;
const MIN_ZOOM: f32 = 1.0;
const MAX_ZOOM: f32 = 4.0;
const ZOOM_STEP: f32 = 0.25;
const RML_VIEWPORT: &str = "minimap-viewport";
const RML_NPC_PREFIX: &str = "minimap-npc-";

const IID_PANE_BIG: i32 = 50;
const IID_BTN_NORMAL: i32 = 52;
const IID_BTN_MINIMIZE_BIG: i32 = 53;
const IID_PANE_BIG_CHILDPANE: i32 = 60;
const IID_PANE_SMALL: i32 = 100;
const IID_BTN_EXPAND: i32 = 102;
const IID_BTN_MINIMIZE_SMALL: i32 = 103;
const IID_PANE_SMALL_CHILDPANE: i32 = 110;

#[derive(Default)]
pub struct UiStateMinimap {
    zone_id: Option<ZoneId>,
    minimap_image: Option<Handle<Image>>,
    instance_map: Option<instance::CachedPlan>,
    instance_landmarks: Option<instance::Landmarks>,
    view: MapView,
    last_player_position: Option<Vec2>,
    is_expanded: bool,
    is_minimised: bool,
    rml: RmlMinimapView,
}

impl UiStateMinimap {
    fn release_image(&mut self, contexts: &mut EguiContexts) {
        if let Some(previous) = self.minimap_image.take() {
            contexts.remove_image(&previous);
        }
    }
}

#[derive(SystemParam)]
pub struct MinimapAssets<'w> {
    server: Res<'w, AssetServer>,
    images: ResMut<'w, Assets<Image>>,
    #[cfg(feature = "packed-assets")]
    vfs: Res<'w, VfsResource>,
}

#[derive(Clone, Copy)]
struct MapProjection {
    top_left_world: Vec2,
    world_per_pixel: f32,
    outline_pixels: f32,
}

impl MapProjection {
    fn new(start_x: u32, start_y: u32, world_block_size: f32) -> Option<Self> {
        if !world_block_size.is_finite() || world_block_size <= 0.0 {
            return None;
        }
        // Zone rows count blocks top-down; world Y grows up. The DDS includes a one-block border.
        Some(Self {
            top_left_world: Vec2::new(start_x as f32, 65.0 - start_y as f32) * world_block_size,
            world_per_pixel: world_block_size / MAP_BLOCK_PIXELS,
            outline_pixels: MAP_OUTLINE_PIXELS,
        })
    }

    fn image_pixel(&self, world: Vec2) -> Vec2 {
        (world - self.top_left_world) * Vec2::new(1.0, -1.0) / self.world_per_pixel
            + Vec2::splat(self.outline_pixels)
    }
}

struct LoadedMap {
    texture: egui::TextureId,
    size: Vec2,
    dimensions: [u32; 2],
    is_instance: bool,
}

impl LoadedMap {
    fn fit_scale(&self, viewport: egui::Rect) -> f32 {
        (viewport.width() / self.size.x).min(viewport.height() / self.size.y)
    }
}

struct MapView {
    zoom: f32,
    // None follows the player; a drag stores the viewport centre in image pixels.
    pan_center: Option<Vec2>,
}

impl Default for MapView {
    fn default() -> Self {
        Self {
            zoom: MIN_ZOOM,
            pan_center: None,
        }
    }
}

impl MapView {
    fn zoom_by(&mut self, delta: f32, focus: Option<Vec2>) {
        let zoom = (self.zoom + delta).clamp(MIN_ZOOM, MAX_ZOOM);
        if zoom != self.zoom {
            self.zoom = zoom;
            self.pan_center = focus.or(self.pan_center);
        }
    }

    fn center(&self, image_size: Vec2, player_pixel: Option<Vec2>) -> Vec2 {
        self.pan_center.or(player_pixel).unwrap_or(image_size * 0.5)
    }

    fn image_rect(
        &self,
        viewport: egui::Rect,
        image_size: Vec2,
        player_pixel: Option<Vec2>,
        scale: f32,
    ) -> egui::Rect {
        self.image_rect_with_alignment(viewport, image_size, player_pixel, scale, true)
    }

    fn image_rect_with_alignment(
        &self,
        viewport: egui::Rect,
        image_size: Vec2,
        player_pixel: Option<Vec2>,
        scale: f32,
        center_small_axes: bool,
    ) -> egui::Rect {
        let center = self.center(image_size, player_pixel);
        let size = image_size * scale;
        let offset = |available: f32, size: f32, focus: f32| {
            if size <= available {
                if center_small_axes {
                    (available - size) * 0.5
                } else {
                    0.0
                }
            } else {
                (available * 0.5 - focus * scale).clamp(available - size, 0.0)
            }
        };
        let origin = viewport.min
            + egui::vec2(
                offset(viewport.width(), size.x, center.x),
                offset(viewport.height(), size.y, center.y),
            );
        egui::Rect::from_min_size(origin, egui::vec2(size.x, size.y))
    }
}

fn map_marker_position(
    projection: &MapProjection,
    world: Vec2,
    image_size: Vec2,
    image_rect: egui::Rect,
    viewport: egui::Rect,
) -> Option<egui::Pos2> {
    let fraction = projection.image_pixel(world) / image_size;
    if !fraction.is_finite() || fraction.cmplt(Vec2::ZERO).any() || fraction.cmpgt(Vec2::ONE).any()
    {
        return None;
    }
    let pos = image_rect.min
        + egui::vec2(
            fraction.x * image_rect.width(),
            fraction.y * image_rect.height(),
        );
    viewport.contains(pos).then_some(pos)
}

fn in_minimap_circle(viewport: egui::Rect, pos: egui::Pos2, inset: f32) -> bool {
    let radius = viewport.width().min(viewport.height()) * 0.5 - inset;
    radius > 0.0 && (pos - viewport.center()).length_sq() <= radius * radius
}

#[derive(Default)]
struct RmlMinimapView {
    view: MapView,
    drag: Option<MapDrag>,
    expanded: bool,
}

struct MapDrag {
    start: egui::Pos2,
    center: Vec2,
    scale: f32,
}

impl RmlMinimapView {
    fn layout_and_interact(
        &mut self,
        ctx: &egui::Context,
        panel: &Panel,
        viewport: egui::Rect,
        map: &LoadedMap,
        player_pixel: Option<Vec2>,
        enabled: bool,
    ) -> (egui::Rect, Option<usize>) {
        let expanded = self.expanded;
        let local_viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, viewport.size());
        // Modern's docked map uses natural image pixels. Expanded zoom 1 fits the whole image.
        let base_scale = if expanded {
            map.fit_scale(viewport)
        } else {
            1.0
        };
        let image_rect = |view: &MapView| {
            view.image_rect_with_alignment(
                local_viewport,
                map.size,
                player_pixel,
                base_scale * view.zoom,
                expanded || map.is_instance,
            )
        };

        let hovered_npc = with_hit_ui(ctx, RML_VIEWPORT, viewport, enabled, |ui| {
            let hit_id = panel
                .hovered()
                .filter(|id| *id == RML_VIEWPORT || id.starts_with(RML_NPC_PREFIX));
            let hovered = hit_id
                .and_then(|id| panel.rect(id))
                .is_some_and(|rect| ui.rect_contains_pointer(rect))
                && (expanded
                    || ctx
                        .pointer_interact_pos()
                        .is_some_and(|pos| in_minimap_circle(viewport, pos, 0.0)));
            let response = ui.interact_with_hovered(
                viewport,
                hovered,
                ui.id().with("map"),
                egui::Sense::click_and_drag(),
            );
            let primary = egui::PointerButton::Primary;
            if response.double_clicked_by(primary) {
                self.view.pan_center = None;
                self.drag = None;
            }
            if response.drag_started_by(primary) {
                let origin = ui.input(|input| input.pointer.press_origin());
                self.drag = origin
                    .filter(|&pos| {
                        viewport.contains(pos)
                            && (expanded || in_minimap_circle(viewport, pos, 0.0))
                    })
                    .map(|start| MapDrag {
                        start,
                        center: self.view.center(map.size, player_pixel),
                        scale: base_scale * self.view.zoom,
                    });
            }
            let dragging = response.dragged_by(primary);
            if dragging || response.drag_released_by(primary) {
                if let Some((drag, cursor)) =
                    self.drag.as_ref().zip(response.interact_pointer_pos())
                {
                    let delta = cursor - drag.start;
                    if delta.is_finite()
                        && (delta != egui::Vec2::ZERO || self.view.pan_center.is_some())
                    {
                        self.view.pan_center =
                            Some(drag.center - Vec2::new(delta.x, delta.y) / drag.scale);
                    }
                }
            }
            if !dragging {
                self.drag = None;
            }
            if let Some(cursor) = response.hover_pos() {
                let scroll = ui.input(|input| input.scroll_delta.y);
                if scroll.is_finite() && scroll != 0.0 {
                    // The web uses the image point under the cursor as the new view center.
                    let local_cursor = egui::Pos2::ZERO + (cursor - viewport.min);
                    let delta = local_cursor - image_rect(&self.view).min;
                    let focus = Vec2::new(delta.x, delta.y) / (base_scale * self.view.zoom);
                    self.view.zoom_by(scroll.signum() * ZOOM_STEP, Some(focus));
                }
            }

            hit_id
                .filter(|_| response.hovered() && !ui.input(|input| input.pointer.any_down()))
                .and_then(|id| id.strip_prefix(RML_NPC_PREFIX))
                .and_then(|index| index.parse::<usize>().ok())
        });
        (image_rect(&self.view), hovered_npc)
    }
}

#[derive(Clone, Copy)]
enum RmlMarker {
    Character,
    Party,
    Npc(usize),
    Player(f32),
}

fn push_rml_marker(markup: &mut String, marker: RmlMarker, pos: egui::Pos2) {
    let class = match marker {
        RmlMarker::Character => "minimap-other",
        RmlMarker::Party => "minimap-party",
        RmlMarker::Npc(_) => "minimap-npc",
        RmlMarker::Player(_) => "minimap-player",
    };
    let _ = write!(markup, "<div class=\"minimap-marker {class}\"");
    if let RmlMarker::Npc(index) = marker {
        let _ = write!(markup, " id=\"{RML_NPC_PREFIX}{index}\"");
    }
    let _ = write!(markup, " style=\"left:{:.3}dp;top:{:.3}dp;", pos.x, pos.y,);
    if let RmlMarker::Player(heading) = marker {
        let degrees = heading.to_degrees();
        let degrees = if degrees.is_finite() { degrees } else { 0.0 };
        let _ = write!(markup, "transform:rotate({degrees:.2}deg);");
    }
    markup.push_str("\"></div>");
}

fn draw_map_image(
    ui: &mut egui::Ui,
    viewport: egui::Rect,
    map: &LoadedMap,
    view: &mut MapView,
    player_pixel: Option<Vec2>,
    zoom_enabled: bool,
    base_scale: f32,
) -> egui::Rect {
    let response = ui.allocate_rect(viewport, egui::Sense::click_and_drag());
    if response.double_clicked() {
        view.pan_center = None;
    }
    if zoom_enabled {
        if let Some(cursor) = response.hover_pos() {
            let scroll = ui.input(|input| input.scroll_delta.y);
            if scroll != 0.0 && scroll.is_finite() {
                let scale = base_scale * view.zoom;
                let image_rect = view.image_rect(viewport, map.size, player_pixel, scale);
                let cursor_pixel = cursor - image_rect.min;
                let focus = Vec2::new(cursor_pixel.x, cursor_pixel.y) / scale;
                view.zoom_by(
                    scroll.signum() * ZOOM_STEP,
                    Some(focus.clamp(Vec2::ZERO, map.size)),
                );
            }
        }
    }
    let scale = if zoom_enabled {
        base_scale * view.zoom
    } else {
        base_scale
    };
    let mut image_rect = view.image_rect(viewport, map.size, player_pixel, scale);
    if response.dragged() {
        let center = viewport.center() - image_rect.min - response.drag_delta();
        let center = Vec2::new(center.x, center.y) / scale;
        view.pan_center = Some(center.clamp(Vec2::ZERO, map.size));
        image_rect = view.image_rect(viewport, map.size, player_pixel, scale);
    }

    let painter = ui.painter_at(viewport);
    painter.rect_filled(viewport, 0.0, egui::Color32::from_gray(24));
    painter.image(
        map.texture,
        image_rect,
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );
    image_rect
}

fn draw_dot(
    painter: &egui::Painter,
    center: egui::Pos2,
    sprite: Option<&UiSprite>,
    color: egui::Color32,
) {
    if let Some(sprite) = sprite {
        let rect = egui::Rect::from_center_size(center, egui::vec2(sprite.width, sprite.height));
        painter.image(sprite.texture_id, rect, sprite.uv, egui::Color32::WHITE);
    } else {
        painter.circle(
            center,
            3.5,
            color,
            egui::Stroke::new(1.0_f32, egui::Color32::BLACK),
        );
    }
}

fn draw_player_arrow(
    painter: &egui::Painter,
    center: egui::Pos2,
    angle: f32,
    sprite: Option<UiSprite>,
) {
    let rotation = egui::emath::Rot2::from_angle(angle);
    if let Some(sprite) = sprite {
        let mut mesh = egui::Mesh::with_texture(sprite.texture_id);
        let rect = egui::Rect::from_center_size(center, egui::vec2(sprite.width, sprite.height));
        mesh.add_rect_with_uv(rect, sprite.uv, egui::Color32::WHITE);
        mesh.rotate(rotation, center);
        painter.add(egui::Shape::mesh(mesh));
    } else {
        let points = [
            egui::vec2(0.0, -6.0),
            egui::vec2(6.0, 4.0),
            egui::vec2(-6.0, 4.0),
        ]
        .into_iter()
        .map(|point| center + rotation * point)
        .collect();
        painter.add(egui::Shape::convex_polygon(
            points,
            egui::Color32::from_rgb(90, 220, 90),
            egui::Stroke::new(1.0_f32, egui::Color32::BLACK),
        ));
    }
}

pub fn ui_minimap_system(
    mut egui_context: EguiContexts,
    mut ui_state: Local<UiStateMinimap>,
    mut ui_state_windows: ResMut<UiStateWindows>,
    mut ui_sound_events: EventWriter<UiSoundEvent>,
    query_player: Query<
        (
            &Position,
            &Team,
            Option<&PartyInfo>,
            Option<&FacingDirection>,
        ),
        With<PlayerCharacter>,
    >,
    query_characters: Query<(&CharacterInfo, &Position, &Team), Without<PlayerCharacter>>,
    query_camera: Query<&Transform, With<Camera3d>>,
    mut assets: MinimapAssets,
    current_zone: Option<Res<CurrentZone>>,
    zone_loader_assets: Res<Assets<ZoneLoaderAsset>>,
    active_layout: Option<Res<ActiveDungeonLayout>>,
    game_data: Res<GameData>,
    ui_resources: Res<UiResources>,
    dialog_assets: Res<Assets<Dialog>>,
    mut rml_ui: Option<ResMut<RmlUiPort>>,
) {
    let modern_menu = rml_ui.as_deref().is_some_and(|port| port.menu.ready);
    let native_pointer_blocked = rml_ui
        .as_deref()
        .is_some_and(RmlUiPort::native_pointer_blocked);
    let rml_panel = rml_ui.as_deref_mut().and_then(|port| {
        let panel = &mut port.minimap;
        let was_visible = panel.visible;
        panel.visible = panel.ready
            && !ui_state_windows.minimap_hidden
            && !ui_state_windows.menu_open
            && current_zone.is_some();
        if !panel.visible {
            panel.take_clicks();
            panel.map_image = None;
            if was_visible {
                panel.set_markup("minimap-markers", "");
            }
        }
        panel.ready.then_some(panel)
    });
    let visible = rml_panel.as_deref().map_or_else(
        || !ui_state_windows.minimap_hidden && !(modern_menu && ui_state_windows.menu_open),
        |panel| panel.visible,
    );
    if !visible || rml_panel.is_none() {
        ui_state.rml.drag = None;
    }
    if rml_panel.is_none() {
        ui_state_windows.minimap_expanded = false;
    }
    let Some(current_zone) = current_zone else {
        if ui_state.instance_map.take().is_some() {
            ui_state.release_image(&mut egui_context);
            ui_state.zone_id = None;
        }
        ui_state.rml.view = MapView::default();
        return;
    };
    if !visible {
        return;
    }
    let ui_state = &mut *ui_state;
    let zone = game_data.zone_list.get_zone(current_zone.id);
    let zone_asset = zone_loader_assets.get(&current_zone.handle);
    // The loader also installs a Layout for a genuine static export with the same ID.
    // Only the generated asset has no world blocks; static maps keep their DDS path.
    let instance_visit = zone_asset
        .filter(|asset| asset.zone_id == current_zone.id && asset.blocks.is_empty())
        .map(|_| current_zone.handle.id());
    let selected = instance_visit
        .and_then(|_| instance::select_plan(current_zone.id, active_layout.as_deref()));
    let layout = selected.map(|(_, layout)| layout);
    let zone_name = selected.map_or_else(
        || zone.map_or("Unknown Zone", |zone| zone.name),
        |(plan, _)| plan.name.as_str(),
    );
    let map_changed = ui_state.zone_id != Some(current_zone.id)
        || match (instance_visit, &ui_state.instance_map) {
            (None, None) => false,
            (Some(visit), Some(cache)) => !cache.matches(visit, layout),
            _ => true,
        };
    if map_changed {
        ui_state.release_image(&mut egui_context);
        let image = if let Some(visit) = instance_visit {
            let rendered = if let Some((plan, layout)) = selected {
                let landmarks = ui_state.instance_landmarks.get_or_insert_with(|| {
                    #[cfg(feature = "packed-assets")]
                    let result = instance::Landmarks::load_packed(&assets.vfs.vfs);
                    #[cfg(not(feature = "packed-assets"))]
                    let result = instance::Landmarks::load_embedded();
                    result.unwrap_or_else(|error| {
                        log::warn!("Instance minimap landmarks unavailable: {error:#}");
                        instance::Landmarks::default()
                    })
                });
                match instance::rasterize(layout, landmarks.for_plan(plan)) {
                    Ok((image, projection)) => Some((assets.images.add(image), projection)),
                    Err(error) => {
                        log::warn!(
                            "Instance minimap for zone {}: {error:#}",
                            current_zone.id.get()
                        );
                        None
                    }
                }
            } else {
                log::warn!(
                    "No exported minimap plan for generated zone {}",
                    current_zone.id.get()
                );
                None
            };
            ui_state.instance_map = Some(instance::CachedPlan {
                visit,
                layout: layout.cloned(),
                projection: rendered.as_ref().map(|(_, projection)| *projection),
            });
            rendered.map(|(image, _)| image)
        } else {
            ui_state.instance_map = None;
            // The extracted web data includes the original DDS next to the converted PNG.
            zone.and_then(|zone| zone.minimap_path.as_ref())
                .map(|path| assets.server.load(path.path()))
        };
        if let Some(image) = &image {
            egui_context.add_image(image.clone_weak());
        }
        ui_state.minimap_image = image;
        ui_state.zone_id = Some(current_zone.id);
        ui_state.view = MapView::default();
        ui_state.last_player_position = None;
        ui_state.rml.view = MapView::default();
        ui_state.rml.drag = None;
    }
    let projection = match &ui_state.instance_map {
        Some(instance) => instance.projection,
        None => zone.zip(zone_asset).and_then(|(zone, asset)| {
            let world_block_size = 16.0 * asset.zon.grid_per_patch * asset.zon.grid_size;
            MapProjection::new(zone.minimap_start_x, zone.minimap_start_y, world_block_size)
        }),
    };
    let map = ui_state.minimap_image.as_ref().and_then(|image| {
        let texture = egui_context.image_id(image)?;
        let image = assets.images.get(image)?;
        let extent = image.texture_descriptor.size;
        let size = image.size();
        (size.x > 0.0 && size.y > 0.0).then_some(LoadedMap {
            texture,
            size,
            dimensions: [extent.width, extent.height],
            is_instance: instance_visit.is_some(),
        })
    });
    let map_status = if map.is_some() {
        ""
    } else if instance_visit.is_some() {
        "Instance map unavailable"
    } else if ui_state.minimap_image.as_ref().is_some_and(|handle| {
        matches!(
            assets.server.get_load_state(handle.id()),
            LoadState::NotLoaded | LoadState::Loading
        )
    }) {
        "Loading map…"
    } else {
        "Map unavailable"
    };
    let player = query_player.get_single().ok();
    let player_position = player.map(|(position, _, _, _)| position.xy());
    let player_pixel = player_position
        .zip(projection.as_ref())
        .map(|(position, projection)| projection.image_pixel(position))
        .filter(|pixel| pixel.is_finite());
    let heading = player
        .and_then(|(_, _, _, facing)| facing)
        .map_or(0.0, |facing| {
            // FacingDirection stores atan2(y, x) + PI, while the arrow points up at zero.
            3.0 * std::f32::consts::FRAC_PI_2 - facing.actual
        });

    let in_party = |character: &CharacterInfo| {
        player
            .and_then(|(_, _, party, _)| party)
            .is_some_and(|party| {
                party
                    .members
                    .iter()
                    .any(|member| member.get_character_id() == character.unique_id)
            })
    };

    let ctx = egui_context.ctx_mut();
    if let Some(panel) = rml_panel {
        let state = &mut ui_state.rml;
        let windows = &mut *ui_state_windows;
        let clicks = panel.take_clicks();
        if !native_pointer_blocked && state.expanded == windows.minimap_expanded {
            for id in clicks {
                match id.as_str() {
                    "minimap-expand" => windows.minimap_expanded = true,
                    "minimap-close" => windows.minimap_expanded = false,
                    "minimap-calendar" => windows.calendar_open = !windows.calendar_open,
                    "minimap-roulette" => windows.roulette_open = !windows.roulette_open,
                    "minimap-dungeon" => windows.dungeon_open = !windows.dungeon_open,
                    "minimap-zoom-in" | "minimap-zoom-out" if !map_changed => {
                        if let Some(map) = map.as_ref() {
                            let delta = if id == "minimap-zoom-in" {
                                ZOOM_STEP
                            } else {
                                -ZOOM_STEP
                            };
                            let center = state.view.center(map.size, player_pixel);
                            state.view.zoom_by(delta, Some(center));
                        }
                    }
                    _ => {}
                }
            }
        }

        let layout_changed = state.expanded != windows.minimap_expanded;
        state.expanded = windows.minimap_expanded;
        panel.set_class("rose-minimap", "minimap-expanded", state.expanded);
        panel.set_text("minimap-zone-name", zone_name);
        panel.set_text("minimap-status", map_status);
        panel.set_text(
            "minimap-coords",
            player_position.map_or_else(String::new, |position| {
                format!(
                    "{}, {}",
                    (position.x / 100.0).floor() as i32,
                    (position.y / 100.0).floor() as i32,
                )
            }),
        );

        // The last measured box belongs to the old layout on the expand/collapse frame.
        let viewport = panel
            .rect(RML_VIEWPORT)
            .filter(|rect| !layout_changed && rect.is_finite() && rect.is_positive());
        let mut markup = String::new();
        panel.map_image = if let (Some(viewport), Some(map)) = (viewport, map.as_ref()) {
            let (image_rect, hovered_npc) = state.layout_and_interact(
                ctx,
                panel,
                viewport,
                map,
                player_pixel,
                !native_pointer_blocked && !map_changed,
            );
            let circular = !state.expanded;
            let local_viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, viewport.size());
            if let Some(projection) = projection.as_ref() {
                let mut add_marker = |marker, world| {
                    if let Some(pos) =
                        map_marker_position(projection, world, map.size, image_rect, local_viewport)
                    {
                        // Leave room for the 12×10 arrow (rotated) or an 8×8 dot's hit box.
                        let inset = if matches!(marker, RmlMarker::Player(_)) {
                            8.0
                        } else {
                            6.0
                        };
                        if !circular || in_minimap_circle(local_viewport, pos, inset) {
                            push_rml_marker(&mut markup, marker, pos);
                        }
                    }
                };
                for (character, position, _) in query_characters.iter() {
                    let marker = if in_party(character) {
                        RmlMarker::Party
                    } else {
                        RmlMarker::Character
                    };
                    add_marker(marker, position.xy());
                }
                if let Some(asset) = zone_asset {
                    for (index, npc) in asset.npcs.iter().enumerate() {
                        if game_data.npcs.get_npc(npc.npc_id).is_some() {
                            add_marker(RmlMarker::Npc(index), npc.position.xy());
                        }
                    }
                    if let Some(npc_data) = hovered_npc
                        .and_then(|index| asset.npcs.get(index))
                        .and_then(|npc| game_data.npcs.get_npc(npc.npc_id))
                        .filter(|data| !data.name.is_empty())
                    {
                        egui::show_tooltip_at_pointer(
                            ctx,
                            egui::Id::new((RML_NPC_PREFIX, hovered_npc)),
                            |ui| {
                                ui.label(npc_data.name.as_str());
                            },
                        );
                    }
                }
                if let Some(position) = player_position {
                    add_marker(RmlMarker::Player(heading), position);
                }
            }
            Some(MapImage {
                texture: map.texture,
                dimensions: map.dimensions,
                rect: image_rect,
                circular,
            })
        } else {
            state.drag = None;
            None
        };
        panel.set_markup("minimap-markers", markup);
        panel.set_class(
            "minimap-zoom-in",
            "minimap-disabled",
            map.is_none() || state.view.zoom >= MAX_ZOOM,
        );
        panel.set_class(
            "minimap-zoom-out",
            "minimap-disabled",
            map.is_none() || state.view.zoom <= MIN_ZOOM,
        );
        return;
    }

    let draw_markers =
        |ui: &mut egui::Ui, viewport: egui::Rect, image_rect: egui::Rect, native: bool| {
            let Some(projection) = projection.as_ref() else {
                return;
            };
            let Some(map) = map.as_ref() else { return };
            let locate =
                |world| map_marker_position(projection, world, map.size, image_rect, viewport);
            let painter = ui.painter_at(viewport);
            let (enemy_sprite, party_sprite, other_sprite) = if native {
                (None, None, None)
            } else {
                (
                    ui_resources.get_sprite_by_index(UiSpriteSheetType::StateIcon, 73),
                    ui_resources.get_sprite(UiSpriteSheetType::Ui as i32, "ID_MINIMAP_PARTYMEMBER"),
                    ui_resources.get_sprite(UiSpriteSheetType::Ui as i32, "ID_OTHER_AVATAR"),
                )
            };
            for (character, position, team) in query_characters.iter() {
                let Some(pos) = locate(position.xy()) else {
                    continue;
                };
                let enemy = !native
                    && player.is_some_and(|(_, player_team, _, _)| team.id != player_team.id);
                let (sprite, color) = if enemy {
                    (enemy_sprite.as_ref(), egui::Color32::LIGHT_RED)
                } else if in_party(character) {
                    (party_sprite.as_ref(), egui::Color32::from_rgb(90, 190, 255))
                } else {
                    (other_sprite.as_ref(), egui::Color32::from_gray(220))
                };
                draw_dot(&painter, pos, sprite, color);
            }
            if let Some(zone_asset) = zone_asset {
                for (index, npc) in zone_asset.npcs.iter().enumerate() {
                    let Some(pos) = locate(npc.position.xy()) else {
                        continue;
                    };
                    let Some(npc_data) = game_data.npcs.get_npc(npc.npc_id) else {
                        continue;
                    };
                    let sprite = if native {
                        None
                    } else {
                        ui_resources.get_sprite_by_index(
                            UiSpriteSheetType::StateIcon,
                            npc_data.npc_minimap_icon_index as usize,
                        )
                    };
                    draw_dot(
                        &painter,
                        pos,
                        sprite.as_ref(),
                        egui::Color32::from_rgb(230, 200, 60),
                    );
                    let hit = egui::Rect::from_center_size(pos, egui::vec2(10.0, 10.0))
                        .intersect(viewport);
                    ui.interact(
                        hit,
                        ui.id().with(("minimap_npc", index)),
                        egui::Sense::hover(),
                    )
                    .on_hover_text(&npc_data.name);
                }
            }
            if let Some(pos) = player_position.and_then(locate) {
                let (angle, sprite) = if native {
                    (heading, None)
                } else {
                    let camera_angle = query_camera.get_single().ok().map_or(heading, |camera| {
                        -camera
                            .forward()
                            .xz()
                            .normalize_or_zero()
                            .angle_between(Vec2::Y)
                    });
                    (camera_angle, ui_resources.get_minimap_player_sprite())
                };
                draw_player_arrow(&painter, pos, angle, sprite);
            }
        };

    if let Some(dialog) = dialog_assets.get(&ui_resources.dialog_minimap) {
        let pane_id = if ui_state.is_expanded {
            IID_PANE_BIG
        } else {
            IID_PANE_SMALL
        };
        let (width, height) = match dialog.get_widget(pane_id) {
            Some(Widget::Pane(pane)) => (pane.width, pane.height),
            _ => (dialog.width, dialog.height),
        };
        if ui_state.last_player_position != player_position {
            ui_state.view.pan_center = None;
            ui_state.last_player_position = player_position;
        }
        let mut responses = [
            (IID_BTN_EXPAND, None),
            (IID_BTN_NORMAL, None),
            (IID_BTN_MINIMIZE_BIG, None),
            (IID_BTN_MINIMIZE_SMALL, None),
        ];
        egui::Window::new("Minimap")
            .anchor(
                egui::Align2::RIGHT_TOP,
                if modern_menu {
                    [-68.0, 18.0]
                } else {
                    [0.0, 0.0]
                },
            )
            .frame(egui::Frame::none())
            .title_bar(false)
            .resizable(false)
            .default_width(width)
            .default_height(height)
            .show(ctx, |ui| {
                let origin = ui.min_rect().min;
                let viewport = egui::Rect::from_min_size(
                    origin + egui::vec2(1.0, 21.0),
                    egui::vec2((width - 2.0).max(1.0), (height - 22.0).max(1.0)),
                );
                let image_rect = map.as_ref().filter(|_| !ui_state.is_minimised).map(|map| {
                    let base_scale = if map.is_instance && ui_state.is_expanded {
                        map.fit_scale(viewport)
                    } else {
                        1.0
                    };
                    draw_map_image(
                        ui,
                        viewport,
                        map,
                        &mut ui_state.view,
                        player_pixel,
                        map.is_instance,
                        base_scale,
                    )
                });
                let mut bindings = responses.each_mut().map(|(id, response)| (*id, response));
                dialog.draw(
                    ui,
                    DataBindings {
                        sound_events: Some(&mut ui_sound_events),
                        response: &mut bindings,
                        visible: &mut [
                            (IID_PANE_SMALL, !ui_state.is_expanded),
                            (IID_PANE_BIG, ui_state.is_expanded),
                            (IID_PANE_BIG_CHILDPANE, !ui_state.is_minimised),
                            (IID_PANE_SMALL_CHILDPANE, !ui_state.is_minimised),
                        ],
                        ..Default::default()
                    },
                    |ui, _| {
                        let name_width = if ui_state.is_expanded { 172.0 } else { 102.0 };
                        let rect = egui::Rect::from_min_size(
                            origin + egui::vec2(5.0, 2.0),
                            egui::vec2(name_width, 16.0),
                        );
                        ui.painter_at(rect).text(
                            rect.left_center(),
                            egui::Align2::LEFT_CENTER,
                            zone_name,
                            egui::FontId::default(),
                            egui::Color32::WHITE,
                        );
                    },
                );
                if instance_visit.is_some() && map.is_none() && !ui_state.is_minimised {
                    let painter = ui.painter_at(viewport);
                    painter.rect_filled(viewport, 0.0, egui::Color32::from_gray(24));
                    painter.text(
                        viewport.center(),
                        egui::Align2::CENTER_CENTER,
                        map_status,
                        egui::FontId::default(),
                        egui::Color32::LIGHT_GRAY,
                    );
                }
                if let Some(image_rect) = image_rect {
                    draw_markers(ui, viewport, image_rect, false);
                    if let Some(position) = player_position {
                        let rect = egui::Rect::from_min_size(
                            origin + egui::vec2(1.0, height - 17.0),
                            egui::vec2(width - 2.0, 17.0),
                        );
                        ui.painter()
                            .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(190));
                        ui.painter().text(
                            rect.left_center() + egui::vec2(2.0, 0.0),
                            egui::Align2::LEFT_CENTER,
                            format!(
                                "{:0>4}, {:0>4}",
                                (position.x / 100.0) as i32,
                                (position.y / 100.0) as i32
                            ),
                            egui::FontId::default(),
                            egui::Color32::WHITE,
                        );
                    }
                }
            });
        for (id, response) in responses {
            if response.is_some_and(|response| response.clicked()) {
                match id {
                    IID_BTN_EXPAND => ui_state.is_expanded = true,
                    IID_BTN_NORMAL => ui_state.is_expanded = false,
                    _ => ui_state.is_minimised = !ui_state.is_minimised,
                }
            }
        }
        return;
    }

    let screen = ctx.screen_rect();
    let width: f32 = if screen.width() <= 700.0 || screen.height() <= 500.0 {
        180.0
    } else {
        220.0
    };
    let height = map
        .as_ref()
        .map_or(width, |map| width * map.size.y / map.size.x)
        .clamp(96.0, (screen.height() * 0.55).max(96.0));
    let windows = &mut *ui_state_windows;
    let mut open = true;
    egui::Window::new(zone_name)
        .id(egui::Id::new("native_minimap"))
        .anchor(
            egui::Align2::RIGHT_TOP,
            if modern_menu && !ui_state.is_expanded {
                [-68.0, 18.0]
            } else {
                [-10.0, 10.0]
            },
        )
        .frame(rose_style::panel())
        .open(&mut open)
        .collapsible(false)
        .auto_sized()
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.horizontal_wrapped(|ui| {
                for (label, open) in [
                    ("Calendar", &mut windows.calendar_open),
                    ("Roulette", &mut windows.roulette_open),
                    ("Dungeon", &mut windows.dungeon_open),
                ] {
                    let mut button = rose_style::button(label);
                    if *open {
                        button = button.fill(ui.visuals().selection.bg_fill);
                    }
                    if ui.add(button).clicked() {
                        *open = !*open;
                    }
                }
            });
            let viewport =
                egui::Rect::from_min_size(ui.next_widget_position(), egui::vec2(width, height));
            if let Some(map) = &map {
                let base_scale = if map.is_instance {
                    map.fit_scale(viewport)
                } else {
                    1.0
                };
                let image_rect = draw_map_image(
                    ui,
                    viewport,
                    map,
                    &mut ui_state.view,
                    player_pixel,
                    true,
                    base_scale,
                );
                draw_markers(ui, viewport, image_rect, true);
            } else {
                ui.allocate_rect(viewport, egui::Sense::hover());
                ui.painter()
                    .rect_filled(viewport, 0.0, egui::Color32::from_gray(24));
                ui.painter().text(
                    viewport.center(),
                    egui::Align2::CENTER_CENTER,
                    map_status,
                    egui::FontId::default(),
                    egui::Color32::LIGHT_GRAY,
                );
            }
            ui.horizontal(|ui| {
                if let Some(position) = player_position {
                    ui.label(format!(
                        "{}, {}",
                        (position.x / 100.0).floor() as i32,
                        (position.y / 100.0).floor() as i32
                    ));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    for (label, delta, enabled) in [
                        ("+", ZOOM_STEP, ui_state.view.zoom < MAX_ZOOM),
                        ("−", -ZOOM_STEP, ui_state.view.zoom > MIN_ZOOM),
                    ] {
                        if ui
                            .add_enabled(map.is_some() && enabled, rose_style::button(label))
                            .clicked()
                        {
                            let focus = ui_state.view.pan_center.or(player_pixel);
                            ui_state.view.zoom_by(delta, focus);
                        }
                    }
                });
            });
        });
    if !open {
        windows.minimap_hidden = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_converts_game_xy_with_the_dds_border_and_y_flip() {
        let projection = MapProjection::new(20, 33, 16_000.0).unwrap();
        let top_left = Vec2::new(320_000.0, 512_000.0);
        assert_eq!(projection.image_pixel(top_left), Vec2::new(64.0, 64.0));
        assert_eq!(
            projection.image_pixel(top_left + Vec2::new(16_000.0, -16_000.0)),
            Vec2::new(128.0, 128.0)
        );
        assert!(MapProjection::new(20, 33, 0.0).is_none());
    }

    #[test]
    fn generated_minimap_projects_absolute_player_and_party_positions_after_zoom() {
        let (_, layout) = instance::select_plan(ZoneId::new(401).unwrap(), None).unwrap();
        let (image, projection) = instance::rasterize(layout, None).unwrap();
        let view_rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(100.0, 100.0));
        let player = Vec2::new(520_000.0, 518_500.0);
        let player_pixel = projection.image_pixel(player);
        assert_eq!(player_pixel, Vec2::new(58.0, 88.0));
        let mut view = MapView::default();
        view.zoom_by(1.0, None);
        let size = image.size();
        let image_rect = view.image_rect(view_rect, size, Some(player_pixel), view.zoom);
        let locate = |world| map_marker_position(&projection, world, size, image_rect, view_rect);
        assert!(locate(player).unwrap().distance(view_rect.center()) < 0.001);
        let party = player + Vec2::Y * 1000.0;
        assert!(locate(party).unwrap().distance(egui::pos2(60.0, 30.0)) < 0.001);
    }

    #[test]
    fn view_follows_the_player_or_pan_center_without_exposing_map_edges() {
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0));
        let image_size = Vec2::new(200.0, 200.0);
        let mut view = MapView::default();
        let player = Some(Vec2::new(5.0, 170.0));
        let followed = view.image_rect(viewport, image_size, player, 1.0);
        assert_eq!(followed.min, egui::pos2(0.0, -100.0));
        view.pan_center = Some(Vec2::splat(75.0));
        assert_eq!(
            view.image_rect(viewport, image_size, player, 1.0).min,
            egui::pos2(-25.0, -25.0)
        );
        view.zoom_by(100.0, None);
        assert_eq!(view.zoom, MAX_ZOOM);
        view.zoom_by(-100.0, None);
        assert_eq!(view.zoom, MIN_ZOOM);
    }
}
