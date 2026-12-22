use std::num::NonZeroU16;

use crate::{
    components::{
        ClanMembership, ClientEntity, ClientEntityName, ClientEntityType, ModelHeight, NameTag,
        NameTagEntity, NameTagHealthbarBackground, NameTagHealthbarForeground, NameTagName,
        NameTagTargetMark, NameTagType, PartyInfo, PlayerCharacter, StaffBadge,
    },
    events::{LoadZoneEvent, PartyEvent},
    render::WorldUiRect,
    resources::{
        ClanMarkImages, GameData, NameTagCache, NameTagData, NameTagPendingData, UiResources,
        UiSprite, UiSpriteSheetType,
    },
    rosebrowser_features::achievement_titles::{EquippedTitleIds, TitleCatalog},
    systems::name_tag_visibility_system::{
        can_show_full_name_tag, can_show_name_tag, HealthBarQueryItem,
    },
    Config,
};
use arrayvec::ArrayVec;
use bevy::{
    ecs::{query::WorldQuery, system::SystemParam},
    prelude::{
        Assets, BuildChildren, Bundle, Changed, Color, Commands, Component, ComputedVisibility,
        DespawnRecursiveExt, Entity, EventReader, GlobalTransform, Handle, Image, Local, Or, Query,
        RemovedComponents, Res, ResMut, Transform, Vec2, Vec3, Visibility, With, Without,
    },
    render::{
        render_resource::{Extent3d, TextureDimension, TextureFormat},
        texture::ImageSampler,
        view::NoFrustumCulling,
    },
    utils::{default, HashSet},
    window::PrimaryWindow,
};
use bevy_egui::{egui, EguiContexts};
use rose_game_common::components::{ClanMark, Level, Npc, Team};

const ORDER_HEALTH_BACKGROUND: u8 = 0;
const ORDER_HEALTH_FOREGROUND: u8 = 1;
const ORDER_NAME: u8 = 2;
const ORDER_TARGET_MARK: u8 = 2;
const MONSTER_HP_FILL_SIZE: [u32; 2] = [88, 8];
const MONSTER_HP_BORDER: u32 = 1;
const MONSTER_HP_TRACK_SIZE: [u32; 2] = [
    MONSTER_HP_FILL_SIZE[0] + 2 * MONSTER_HP_BORDER,
    MONSTER_HP_FILL_SIZE[1] + 2 * MONSTER_HP_BORDER,
];
const MONSTER_HP_NAME_GAP: f32 = 2.0;
const MONSTER_HP_RADIUS: f32 = 4.0;
const CLAN_MARK_SIZE: f32 = 20.0;
const CLAN_MARK_GAP: f32 = 5.0;
const CLAN_LINE_GAP: f32 = 4.0;
const TITLE_LINE_HEIGHT: f32 = 22.0;
const TITLE_FONT_SCALE: f32 = 11.0 / 14.0;
const MAX_TITLE_ROWS: usize = 2;
pub const MAX_NAME_ROWS: usize = 2 + MAX_TITLE_ROWS;

type TitleLines<'a> = [Option<(&'a str, [u8; 3])>; MAX_TITLE_ROWS];

#[derive(WorldQuery)]
pub struct PlayerQuery<'w> {
    entity: Entity,
    level: &'w Level,
    team: &'w Team,
    party_info: Option<&'w PartyInfo>,
}

#[derive(WorldQuery)]
pub struct NameTagObjectQuery<'w> {
    entity: Entity,
    client_entity: &'w ClientEntity,
    name: &'w ClientEntityName,
    model_height: &'w ModelHeight,
    npc: Option<&'w Npc>,
    level: Option<&'w Level>,
    team: Option<&'w Team>,
    clan_membership: Option<&'w ClanMembership>,
    staff_badge: Option<&'w StaffBadge>,
    equipped_title_ids: Option<&'w EquippedTitleIds>,
}

#[derive(SystemParam)]
pub struct NameTagAppearance<'w, 's> {
    changed: Query<
        'w,
        's,
        Entity,
        Or<(
            Changed<ClientEntityName>,
            Changed<ClanMembership>,
            Changed<StaffBadge>,
            Changed<EquippedTitleIds>,
        )>,
    >,
    removed_clans: RemovedComponents<'w, 's, ClanMembership>,
    removed_staff_badges: RemovedComponents<'w, 's, StaffBadge>,
    removed_titles: RemovedComponents<'w, 's, EquippedTitleIds>,
    title_catalog: Option<Res<'w, TitleCatalog>>,
}

impl NameTagAppearance<'_, '_> {
    fn invalidate_changed(
        &mut self,
        commands: &mut Commands,
        cache: &mut NameTagCache,
        name_tags: &Query<(Entity, &NameTagEntity)>,
    ) {
        let changed_name_tags: HashSet<_> = self
            .changed
            .iter()
            .chain(self.removed_clans.iter())
            .chain(self.removed_staff_badges.iter())
            .chain(self.removed_titles.iter())
            .collect();
        for entity in changed_name_tags {
            if let Ok((_, name_tag_entity)) = name_tags.get(entity) {
                commands.entity(entity).remove::<NameTagEntity>();
                commands.entity(name_tag_entity.0).despawn_recursive();
            }
            cache.pending.remove(&entity);
        }
    }
}

#[derive(Component)]
pub(crate) struct NameTagCustomClanMark(u32);

#[derive(Bundle, Default)]
struct NameTagBundle {
    transform: Transform,
    global_transform: GlobalTransform,
    visibility: Visibility,
    computed_visibility: ComputedVisibility,
    no_frustum_culling: NoFrustumCulling,
}

pub fn get_monster_name_tag_color(
    player_level: Option<&Level>,
    monster_level: Option<&Level>,
    monster_team: Option<&Team>,
) -> egui::Color32 {
    let level_diff = player_level.map_or(1, |level| level.level) as i32
        - monster_level.map_or(1, |level| level.level) as i32;

    if monster_team.map_or(false, |team| team.id == Team::DEFAULT_NPC_TEAM_ID) {
        egui::Color32::GREEN
    } else if level_diff <= -23 {
        egui::Color32::from_rgb(224, 149, 255)
    } else if level_diff <= -16 {
        egui::Color32::from_rgb(255, 136, 200)
    } else if level_diff <= -10 {
        egui::Color32::from_rgb(255, 113, 107)
    } else if level_diff <= -4 {
        egui::Color32::from_rgb(255, 166, 107)
    } else if level_diff <= 3 {
        egui::Color32::from_rgb(255, 228, 122)
    } else if level_diff <= 8 {
        egui::Color32::from_rgb(150, 255, 122)
    } else if level_diff <= 14 {
        egui::Color32::from_rgb(137, 243, 255)
    } else if level_diff <= 21 {
        egui::Color32::from_rgb(202, 243, 255)
    } else {
        egui::Color32::from_rgb(217, 217, 217)
    }
}

fn is_hostile_character(team: Option<&Team>, player: Option<&PlayerQueryItem>) -> bool {
    team.is_some_and(|team| Some(team.id) != player.map(|player| player.team.id))
}

fn character_name_tag_layout(
    name: &str,
    clan_name: Option<&str>,
    font_size: f32,
    color: egui::Color32,
    staff_badge: Option<StaffBadge>,
    titles: TitleLines<'_>,
) -> egui::epaint::text::LayoutJob {
    let format = egui::TextFormat::simple(egui::FontId::proportional(font_size), color);
    let mut name_format = format.clone();
    let name = if let Some(badge) = staff_badge {
        let [r, g, b] = badge.rgb();
        name_format.color = egui::Color32::from_rgb(r, g, b);
        format!("{}{name}", badge.prefix())
    } else {
        name.to_owned()
    };
    let mut layout = egui::epaint::text::LayoutJob::single_section(name, name_format);
    let title_rows = titles.into_iter().flatten().map(|(name, [r, g, b])| {
        let format = egui::TextFormat::simple(
            egui::FontId::proportional(font_size * TITLE_FONT_SCALE),
            egui::Color32::from_rgb(r, g, b),
        );
        (name, format)
    });
    for (name, format) in clan_name
        .map(|name| (name, format))
        .into_iter()
        .chain(title_rows)
    {
        // Keep one section per row; the separator uses the preceding row's format.
        layout.text.push('\n');
        layout.sections.last_mut().unwrap().byte_range.end = layout.text.len();
        layout.append(name, 0.0, format);
    }
    layout
}

fn create_pending_nametag(
    egui_context: &egui::Context,
    object: &NameTagObjectQueryItem,
    player: Option<&PlayerQueryItem>,
    name_tag_type: NameTagType,
    clan_name: Option<&str>,
    staff_badge: Option<StaffBadge>,
    titles: TitleLines<'_>,
    config: &Config,
) -> NameTagPendingData {
    let name_tag_settings = &config.interface.name_tag_settings;
    let layout_job = match name_tag_type {
        NameTagType::Character => character_name_tag_layout(
            &object.name.name,
            clan_name,
            name_tag_settings.font_size[name_tag_type],
            if is_hostile_character(object.team, player) {
                egui::Color32::RED
            } else {
                egui::Color32::WHITE
            },
            staff_badge,
            titles,
        ),
        NameTagType::Monster => egui::epaint::text::LayoutJob::single_section(
            object.name.name.clone(),
            egui::TextFormat::simple(
                egui::FontId::proportional(name_tag_settings.font_size[name_tag_type]),
                get_monster_name_tag_color(
                    player.map(|player| player.level),
                    object.level,
                    object.team,
                ),
            ),
        ),
        NameTagType::Npc => {
            if let Some((job, name)) = object.name.name.split_once(']') {
                let mut job = job.trim().to_string();
                job.push(']');
                job.push('\n');
                let name = name.trim();

                let mut layout_job = egui::epaint::text::LayoutJob::single_section(
                    job,
                    egui::TextFormat::simple(
                        egui::FontId::proportional(name_tag_settings.font_size[name_tag_type]),
                        egui::Color32::from_rgb(255, 206, 174),
                    ),
                );
                layout_job.append(
                    name,
                    0.0,
                    egui::TextFormat::simple(
                        egui::FontId::proportional(name_tag_settings.font_size[name_tag_type]),
                        egui::Color32::from_rgb(231, 255, 174),
                    ),
                );
                layout_job
            } else {
                egui::epaint::text::LayoutJob::single_section(
                    object.name.name.clone(),
                    egui::TextFormat::simple(
                        egui::FontId::proportional(name_tag_settings.font_size[name_tag_type]),
                        egui::Color32::GREEN,
                    ),
                )
            }
        }
    };

    let colors: ArrayVec<Color, MAX_NAME_ROWS> = layout_job
        .sections
        .iter()
        .enumerate()
        .map(|(row, section)| {
            let [r, g, b, _] = section.format.color.to_array();
            let title_row = matches!(name_tag_type, NameTagType::Character)
                && row > usize::from(clan_name.is_some());
            if title_row || (row == 0 && staff_badge.is_some()) {
                // The web palette is sRGB; world UI converts the tint to linear on upload.
                Color::rgb_u8(r, g, b)
            } else {
                Color::rgb_linear(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
            }
        })
        .collect();
    let galley = egui_context.fonts(|fonts| fonts.layout_job(layout_job));

    NameTagPendingData {
        galley,
        colors,
        name_tag_type,
    }
}

fn create_nametag_data(
    window_entity: Entity,
    egui_context: &mut EguiContexts,
    egui_managed_textures: &bevy_egui::EguiManagedTextures,
    images: &mut Assets<Image>,
    pending_data: NameTagPendingData,
) -> Option<NameTagData> {
    let pixels_per_point = egui_context.ctx_mut().pixels_per_point();

    // Calculate the size of name tag text
    let mut max_bounds = Vec2::new(0.0, 0.0);
    let mut row_bounds = Vec::new();
    let mut font_source_textures: ArrayVec<&egui::ColorImage, MAX_NAME_ROWS> = ArrayVec::new();

    for (row_index, row) in pending_data.galley.rows.iter().enumerate() {
        let mut row_min = Vec2::new(10000.0, 10000.0);
        let mut row_max = Vec2::new(0.0, 0.0);

        for glyph in row.glyphs.iter() {
            let glyph_size = Vec2::new(
                glyph.uv_rect.max[0] as f32 - glyph.uv_rect.min[0] as f32,
                glyph.uv_rect.max[1] as f32 - glyph.uv_rect.min[1] as f32,
            );
            let glyph_min = Vec2::new(
                (glyph.pos.x + glyph.uv_rect.offset.x) * pixels_per_point,
                (glyph.pos.y + glyph.uv_rect.offset.y) * pixels_per_point,
            );
            let glyph_max = glyph_min + glyph_size;

            row_min = row_min.min(glyph_min);
            row_max = row_max.max(glyph_max);
        }

        let row_start_y = row_index as f32 * 8.0;
        row_min.y += row_start_y;
        row_max.y += row_start_y + 8.0;
        row_max.x += 8.0;

        max_bounds = max_bounds.max(row_max);
        row_bounds.push((row_min, row_max));

        // Get the texture for the font used this row
        let font_texture_id = match row.visuals.mesh.texture_id {
            egui::TextureId::Managed(id) => id,
            egui::TextureId::User(_) => unreachable!(),
        };
        if let Some(managed_texture) = egui_managed_textures
            .0
            .get(&(window_entity, font_texture_id))
        {
            font_source_textures.push(&managed_texture.color_image);
        } else {
            // Try again next frame
            return None;
        }
    }

    // Allocate texture
    let target_texture_width = (max_bounds.x as u32).next_power_of_two();
    let target_texture_height = (max_bounds.y as u32).next_power_of_two();
    let data_len = (target_texture_width * target_texture_height * 4) as usize;
    let mut data = vec![0; data_len];

    // Copy letters to texture
    for (row_index, row) in pending_data.galley.rows.iter().enumerate() {
        let row_font_texture = &font_source_textures[row_index];

        unsafe {
            let src = row_font_texture.pixels.as_ptr();
            let src_stride = row_font_texture.width();
            let dst = data.as_mut_ptr();
            let dst_stride = target_texture_width as usize;

            for glyph in row.glyphs.iter() {
                let uv_min = glyph.uv_rect.min;
                let uv_max = glyph.uv_rect.max;

                let mut dst_y = ((glyph.pos.y + glyph.uv_rect.offset.y) * pixels_per_point).round()
                    as usize
                    + 4
                    + row_index * 8;

                let dst_x = ((glyph.pos.x + glyph.uv_rect.offset.x) * pixels_per_point).round()
                    as usize
                    + 4;

                for uv_y in uv_min[1]..uv_max[1] {
                    let mut src_row = src.add(uv_y as usize * src_stride + uv_min[0] as usize);
                    let mut dst_row = dst.add(dst_y * dst_stride * 4 + dst_x * 4);

                    for _ in uv_min[0]..uv_max[0] {
                        let pixel = (*src_row).to_array();

                        *dst_row.add(0) = pixel[0];
                        *dst_row.add(1) = pixel[1];
                        *dst_row.add(2) = pixel[2];
                        *dst_row.add(3) = pixel[3];

                        src_row = src_row.add(1);
                        dst_row = dst_row.add(4);
                    }
                    dst_y += 1;
                }
            }
        }
    }

    // Apply outline to text
    let mut outlined_data = data.clone();
    unsafe {
        let src = data.as_ptr();
        let dst = outlined_data.as_mut_ptr();
        let stride = target_texture_width as usize;

        for y in 2..max_bounds.y as usize - 2 {
            for x in 2..max_bounds.x as usize - 2 {
                let px_alpha = |x: usize, y: usize| {
                    let pixel_offset = x * 4 + y * 4 * stride;
                    *src.add(pixel_offset + 3) as u32
                };

                let mut alpha = 0u32;
                alpha += px_alpha(x, y - 2) / 2;
                alpha += px_alpha(x, y - 1);
                alpha += px_alpha(x, y + 1);
                alpha += px_alpha(x, y + 2) / 2;

                alpha += px_alpha(x - 2, y) / 2;
                alpha += px_alpha(x - 1, y);
                alpha += px_alpha(x + 1, y);
                alpha += px_alpha(x + 2, y) / 2;

                alpha += px_alpha(x - 1, y - 1) / 2;
                alpha += px_alpha(x - 1, y + 1) / 2;
                alpha += px_alpha(x + 1, y - 1) / 2;
                alpha += px_alpha(x + 1, y + 1) / 2;
                alpha = alpha.min(255);

                let pixel_offset = x * 4 + y * 4 * stride;
                *dst.add(pixel_offset + 3) = alpha as u8;
            }
        }
    }

    let mut image = Image::new(
        Extent3d {
            width: target_texture_width,
            height: target_texture_height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        outlined_data,
        TextureFormat::Rgba8Unorm,
    );
    image.sampler_descriptor = ImageSampler::Descriptor(ImageSampler::nearest_descriptor());
    let image = images.add(image);

    let mut rects = ArrayVec::new();
    let mut row_offset_y = max_bounds.y - 8.0 * (pending_data.colors.len() - 1) as f32;

    if matches!(pending_data.name_tag_type, NameTagType::Character) {
        // The clan and title rows share the texture without moving the character name or HP bar.
        row_offset_y = row_bounds[0].1.y;
    } else if matches!(pending_data.name_tag_type, NameTagType::Monster) {
        // Reserve room below the name without shifting it on selection.
        row_offset_y += (MONSTER_HP_TRACK_SIZE[1] as f32 + MONSTER_HP_NAME_GAP) * pixels_per_point;
    }

    // Create WorldUiRect for the outlined text
    for (row_index, row_color) in pending_data.colors.iter().enumerate() {
        let (row_bounds_min, row_bounds_max) = row_bounds[row_index];
        let row_size = row_bounds_max - row_bounds_min;
        let uv_x0 = row_bounds_min.x / target_texture_width as f32;
        let uv_x1 = row_bounds_max.x / target_texture_width as f32;
        let uv_y0 = row_bounds_min.y / target_texture_height as f32;
        let uv_y1 = row_bounds_max.y / target_texture_height as f32;

        rects.push(WorldUiRect {
            screen_offset: Vec2::new(-row_size.x / 2.0, row_offset_y - row_size.y),
            screen_size: row_size,
            image: image.clone_weak(),
            uv_min: Vec2::new(uv_x0, uv_y0),
            uv_max: Vec2::new(uv_x1, uv_y1),
            color: *row_color,
            order: ORDER_NAME,
        });
        row_offset_y -= row_size.y - 8.0;
    }

    Some(NameTagData {
        image,
        size: max_bounds,
        rects,
    })
}

fn position_title_rows(rows: &mut [WorldUiRect], mut top: f32, pixels_per_point: f32) -> f32 {
    // Screen Y increases upward. Place the child first so it is nearest the name.
    for row in rows.iter_mut().rev() {
        let height = (TITLE_LINE_HEIGHT * pixels_per_point).max(row.screen_size.y);
        row.screen_offset.y = top + (height - row.screen_size.y) / 2.0;
        top += height;
    }
    top
}

fn clan_name_tag_color(level: u32) -> Color {
    let [r, g, b] = match level {
        1 => [137, 243, 255],
        2 => [150, 255, 122],
        3 => [255, 228, 122],
        4 => [255, 166, 107],
        5 => [255, 113, 107],
        6 => [255, 136, 200],
        7 => [224, 149, 255],
        _ => [217, 217, 217],
    };
    Color::rgb_linear(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
}

fn clan_name_tag_rects(
    mut name: WorldUiRect,
    character_top: f32,
    pixels_per_point: f32,
    level: u32,
) -> (WorldUiRect, WorldUiRect) {
    let size = CLAN_MARK_SIZE * pixels_per_point;
    let center_y =
        character_top + CLAN_LINE_GAP * pixels_per_point + name.screen_size.y.max(size) / 2.0;
    name.screen_offset.y = center_y - name.screen_size.y / 2.0;
    name.color = clan_name_tag_color(level);
    let mark = WorldUiRect {
        image: default(),
        screen_offset: Vec2::new(
            name.screen_offset.x - size - CLAN_MARK_GAP * pixels_per_point,
            center_y - size / 2.0,
        ),
        screen_size: Vec2::splat(size),
        uv_min: Vec2::ZERO,
        uv_max: Vec2::ONE,
        color: Color::WHITE,
        order: ORDER_NAME,
    };
    (name, mark)
}

fn spawn_clan_marks(
    commands: &mut Commands,
    parent: Entity,
    clan: &ClanMembership,
    rect: WorldUiRect,
    ui_resources: &UiResources,
) {
    match clan.mark {
        ClanMark::Premade {
            background,
            foreground,
        } => {
            for (layer, (sheet, id)) in [
                (UiSpriteSheetType::ClanMarkBackground, background),
                (UiSpriteSheetType::ClanMarkForeground, foreground),
            ]
            .into_iter()
            .enumerate()
            {
                let index = usize::from(id.get() - 1);
                let (Some(sprite), Some(image)) = (
                    ui_resources.get_sprite_by_index(sheet, index),
                    ui_resources.get_sprite_image_by_index(sheet, index),
                ) else {
                    continue;
                };
                commands
                    .spawn((
                        WorldUiRect {
                            image: image.clone_weak(),
                            uv_min: Vec2::new(sprite.uv.min.x, sprite.uv.min.y),
                            uv_max: Vec2::new(sprite.uv.max.x, sprite.uv.max.y),
                            order: ORDER_NAME + layer as u8,
                            ..rect.clone()
                        },
                        NameTagBundle::default(),
                    ))
                    .set_parent(parent);
            }
        }
        ClanMark::Custom { .. } => {
            commands
                .spawn((
                    NameTagCustomClanMark(clan.clan_unique_id.get()),
                    rect,
                    NameTagBundle {
                        visibility: Visibility::Hidden,
                        ..default()
                    },
                ))
                .set_parent(parent);
        }
    }
}

pub(crate) fn update_custom_clan_marks_system(
    mut cache: Local<ClanMarkImages>,
    config: Res<Config>,
    mut images: ResMut<Assets<Image>>,
    mut query: Query<(&NameTagCustomClanMark, &mut WorldUiRect, &mut Visibility)>,
) {
    cache.update(&config.server, &mut images);
    for (mark, mut rect, mut visibility) in query.iter_mut() {
        if let Some(image) = cache.get_or_request(mark.0) {
            if rect.image.id() != image.id() {
                rect.image = image;
            }
            if *visibility != Visibility::Inherited {
                *visibility = Visibility::Inherited;
            }
        } else if *visibility != Visibility::Hidden {
            rect.image = default();
            *visibility = Visibility::Hidden;
        }
    }
}

fn spawn_name_tag_row(
    commands: &mut Commands,
    parent: Entity,
    rect: WorldUiRect,
    staff_badge: Option<StaffBadge>,
) {
    let mut row = commands.spawn((rect, NameTagBundle::default()));
    // Only rows with a dynamic team/level color should be picked up by the color updater.
    if staff_badge.is_none() {
        row.insert(NameTagName);
    }
    row.set_parent(parent);
}

fn rounded_healthbar_mask(size: [u32; 2], radius: f32) -> Image {
    const SCALE: u32 = 2;
    let [width, height] = size.map(|dimension| dimension * SCALE);
    let half_size = Vec2::new(width as f32, height as f32) * 0.5;
    let radius = radius * SCALE as f32;
    let inner = half_size - Vec2::splat(radius);
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let center = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
            let distance = ((center - half_size).abs() - inner)
                .max(Vec2::ZERO)
                .length();
            let coverage = (radius + 0.5 - distance).clamp(0.0, 1.0);
            pixels.extend_from_slice(&[255, 255, 255, (255.0 * coverage).round() as u8]);
        }
    }
    let mut image = Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8Unorm,
    );
    image.sampler_descriptor = ImageSampler::Descriptor(ImageSampler::linear_descriptor());
    image
}

fn monster_healthbars(
    name: &WorldUiRect,
    pixels_per_point: f32,
    [track_image, fill_image]: &[Handle<Image>; 2],
) -> (WorldUiRect, WorldUiRect) {
    let screen_size = |[w, h]: [u32; 2]| Vec2::new(w as f32, h as f32) * pixels_per_point;
    let size = screen_size(MONSTER_HP_TRACK_SIZE);
    let border = Vec2::splat(MONSTER_HP_BORDER as f32 * pixels_per_point);
    let background = WorldUiRect {
        image: track_image.clone_weak(),
        screen_offset: Vec2::new(
            -size.x / 2.0,
            name.screen_offset.y - MONSTER_HP_NAME_GAP * pixels_per_point - size.y,
        ),
        screen_size: size,
        uv_min: Vec2::ZERO,
        uv_max: Vec2::ONE,
        color: Color::rgba_u8(17, 17, 17, 184),
        order: ORDER_HEALTH_BACKGROUND,
    };
    let foreground = WorldUiRect {
        image: fill_image.clone_weak(),
        screen_offset: background.screen_offset + border,
        screen_size: screen_size(MONSTER_HP_FILL_SIZE),
        color: Color::rgb_u8(204, 34, 34),
        order: ORDER_HEALTH_FOREGROUND,
        ..background.clone()
    };
    (background, foreground)
}

fn character_healthbars(
    name: &WorldUiRect,
    pixels_per_point: f32,
    ui_resources: &UiResources,
) -> Option<(WorldUiRect, WorldUiRect)> {
    let background = ui_resources.get_sprite(0, "UI00_GUAGE_BG_AVATAR")?;
    let size = Vec2::new(background.width, background.height) * pixels_per_point;
    // The character bar remains behind the name, unlike the monster bar.
    let offset = name.screen_offset.y + (name.screen_size.y - size.y) / 2.0;
    let rect = |sprite: UiSprite, image: &Handle<Image>, order| WorldUiRect {
        screen_offset: Vec2::new(-size.x / 2.0, offset),
        screen_size: size,
        image: image.clone_weak(),
        uv_min: Vec2::new(sprite.uv.min.x, sprite.uv.min.y),
        uv_max: Vec2::new(sprite.uv.max.x, sprite.uv.max.y),
        color: Color::WHITE,
        order,
    };
    Some((
        rect(
            background,
            ui_resources.get_sprite_image(0, "UI00_GUAGE_BG_AVATAR")?,
            ORDER_HEALTH_BACKGROUND,
        ),
        rect(
            ui_resources.get_sprite(0, "UI00_GUAGE_RED_AVATAR")?,
            ui_resources.get_sprite_image(0, "UI00_GUAGE_RED_AVATAR")?,
            ORDER_HEALTH_FOREGROUND,
        ),
    ))
}

pub fn name_tag_system(
    mut commands: Commands,
    mut name_tag_cache: ResMut<NameTagCache>,
    query_add: Query<NameTagObjectQuery, Without<NameTagEntity>>,
    mut appearance: NameTagAppearance,
    query_player: Query<PlayerQuery, With<PlayerCharacter>>,
    query_nametags: Query<(Entity, &NameTagEntity)>,
    query_window: Query<Entity, With<PrimaryWindow>>,
    egui_managed_textures: Res<bevy_egui::EguiManagedTextures>,
    mut egui_context: EguiContexts,
    mut images: ResMut<Assets<Image>>,
    mut monster_bar_masks: Local<Option<[Handle<Image>; 2]>>,
    game_data: Res<GameData>,
    ui_resources: Res<UiResources>,
    mut load_zone_events: EventReader<LoadZoneEvent>,
    mut party_events: EventReader<PartyEvent>,
    config: Res<Config>,
) {
    let player = query_player.get_single().ok();
    let pixels_per_point = egui_context.ctx_mut().pixels_per_point();
    let Ok(window_entity) = query_window.get_single() else {
        return;
    };

    if name_tag_cache.dispose {
        for (entity, name_tag_entity) in query_nametags.iter() {
            commands.entity(entity).remove::<NameTagEntity>();
            commands.entity(name_tag_entity.0).despawn_recursive();
        }

        name_tag_cache.cache.clear();
        name_tag_cache.pending.clear();
        name_tag_cache.pixels_per_point = pixels_per_point;

        name_tag_cache.dispose = false;
        return;
    }

    for party_event in party_events.iter() {
        match party_event {
            PartyEvent::Created | PartyEvent::Joined | PartyEvent::Deleted => {
                name_tag_cache.dispose = true;
            }
            _ => {}
        }
    }

    if load_zone_events.iter().last().is_some()
        || pixels_per_point != name_tag_cache.pixels_per_point
    {
        // When the zone changes, we flush all cached name tag textures to avoid leaking
        // If pixels_per_point has changed then we need to regenerate name tags using new DPI
        name_tag_cache.dispose = true;
    }

    appearance.invalidate_changed(&mut commands, &mut name_tag_cache, &query_nametags);

    for object in query_add.iter() {
        let name_tag_type = if let Some(npc) = object.npc {
            if object
                .team
                .map_or(false, |team| team.id == Team::DEFAULT_NPC_TEAM_ID)
                || game_data
                    .npcs
                    .get_npc(npc.id)
                    .map_or(false, |npc| npc.npc_type_index == NonZeroU16::new(999))
            {
                NameTagType::Npc
            } else {
                NameTagType::Monster
            }
        } else {
            NameTagType::Character
        };

        let clan = object.clan_membership.and_then(|clan| {
            let name = clan.name.lines().next()?.trim();
            (matches!(name_tag_type, NameTagType::Character) && !name.is_empty())
                .then_some((clan, name))
        });
        let clan_name = clan.map(|(_, name)| name);
        let staff_badge = object
            .staff_badge
            .copied()
            .filter(|_| matches!(name_tag_type, NameTagType::Character));
        let title_ids = object
            .equipped_title_ids
            .copied()
            .filter(|_| {
                matches!(name_tag_type, NameTagType::Character)
                    && matches!(
                        object.client_entity.entity_type,
                        ClientEntityType::Character
                    )
                    && appearance.title_catalog.is_some()
            })
            .unwrap_or_default();
        let cache_key = NameTagCache::key(
            name_tag_type,
            &object.name.name,
            clan_name,
            staff_badge,
            title_ids,
        );
        let pending = name_tag_cache.take_pending(object.entity, &cache_key);
        let name_tag_data = if let Some(name_tag_data) = name_tag_cache.cache.get(&cache_key) {
            name_tag_data
        } else if let Some(pending_name_tag_data) = pending {
            if let Some(name_tag_data) = create_nametag_data(
                window_entity,
                &mut egui_context,
                &egui_managed_textures,
                &mut images,
                pending_name_tag_data,
            ) {
                name_tag_cache
                    .cache
                    .entry(cache_key)
                    .or_insert(name_tag_data)
            } else {
                // Try again next frame
                continue;
            }
        } else {
            let titles = appearance
                .title_catalog
                .as_deref()
                .filter(|_| title_ids != EquippedTitleIds::default())
                .map_or([None; MAX_TITLE_ROWS], |catalog| {
                    catalog.equipped(title_ids).map(|title| {
                        let title = title?;
                        let name = title.name.lines().next()?.trim();
                        (!name.is_empty()).then_some((name, title.color))
                    })
                });
            // Wait a frame after laying out text so egui can upload any new glyphs.
            let pending = create_pending_nametag(
                egui_context.ctx_mut(),
                &object,
                player.as_ref(),
                name_tag_type,
                clan_name,
                staff_badge,
                titles,
                &config,
            );
            name_tag_cache
                .pending
                .insert(object.entity, (cache_key, pending));
            continue;
        };

        // Spawn name tag entities
        let name_tag_entity = commands
            .spawn((
                NameTag { name_tag_type },
                NameTagBundle {
                    visibility: if can_show_name_tag(
                        player.as_ref().map(|player| player.entity),
                        object.entity,
                        name_tag_type,
                        &config,
                    ) {
                        Visibility::Inherited
                    } else {
                        Visibility::Hidden
                    },
                    transform: Transform::from_translation(Vec3::new(
                        0.0,
                        object.model_height.height,
                        0.0,
                    )),
                    ..default()
                },
            ))
            .id();

        let target_mark = if let Some(npc_type_index) = object
            .npc
            .and_then(|npc| game_data.npcs.get_npc(npc.id))
            .and_then(|npc| npc.npc_type_index)
        {
            ui_resources
                .get_sprite_by_index(UiSpriteSheetType::TargetMark, npc_type_index.get() as usize)
                .zip(ui_resources.get_sprite_image_by_index(
                    UiSpriteSheetType::TargetMark,
                    npc_type_index.get() as usize,
                ))
        } else {
            None
        }
        .or_else(|| {
            ui_resources
                .get_sprite(0, "UI00_TARGETMARK")
                .zip(ui_resources.get_sprite_image(0, "UI00_TARGETMARK"))
        });

        let name_row = &name_tag_data.rects[0];
        let (healthbar_bg_rect, healthbar_fg_rect) = match name_tag_type {
            NameTagType::Character => {
                character_healthbars(name_row, pixels_per_point, &ui_resources)
            }
            NameTagType::Monster => {
                // Share the masks across all tags and generate them without relying on packed art.
                let masks = monster_bar_masks.get_or_insert_with(|| {
                    [
                        images.add(rounded_healthbar_mask(
                            MONSTER_HP_TRACK_SIZE,
                            MONSTER_HP_RADIUS,
                        )),
                        images.add(rounded_healthbar_mask(
                            MONSTER_HP_FILL_SIZE,
                            MONSTER_HP_RADIUS - MONSTER_HP_BORDER as f32,
                        )),
                    ]
                });
                Some(monster_healthbars(name_row, pixels_per_point, masks))
            }
            NameTagType::Npc => None,
        }
        .unzip();

        let mut target_marks: ArrayVec<WorldUiRect, 2> = ArrayVec::default();
        if let Some((target_mark_sprite, target_mark_image)) = target_mark {
            let mark_width = target_mark_sprite.width * pixels_per_point;
            let mark_height = target_mark_sprite.height * pixels_per_point;
            let mark_offset_y = name_row.screen_offset.y + name_row.screen_size.y / 2.0;
            let bar_half_width = healthbar_bg_rect
                .as_ref()
                .filter(|_| matches!(name_tag_type, NameTagType::Character))
                .map_or(0.0, |bar| bar.screen_size.x / 2.0);

            target_marks.push(WorldUiRect {
                screen_offset: Vec2::new(
                    name_row.screen_offset.x.min(-bar_half_width) - mark_width,
                    mark_offset_y - mark_height / 2.0,
                ),
                screen_size: Vec2::new(mark_width, mark_height),
                image: target_mark_image.clone_weak(),
                uv_min: Vec2::new(target_mark_sprite.uv.min.x, target_mark_sprite.uv.min.y),
                uv_max: Vec2::new(target_mark_sprite.uv.max.x, target_mark_sprite.uv.max.y),
                color: Color::WHITE,
                order: ORDER_TARGET_MARK,
            });

            target_marks.push(WorldUiRect {
                screen_offset: Vec2::new(
                    (name_row.screen_offset.x + name_row.screen_size.x).max(bar_half_width),
                    mark_offset_y - mark_height / 2.0,
                ),
                screen_size: Vec2::new(mark_width, mark_height),
                image: target_mark_image.clone_weak(),
                uv_min: Vec2::new(target_mark_sprite.uv.max.x, target_mark_sprite.uv.min.y),
                uv_max: Vec2::new(target_mark_sprite.uv.min.x, target_mark_sprite.uv.max.y),
                color: Color::WHITE,
                order: ORDER_TARGET_MARK,
            });
        }

        if matches!(name_tag_type, NameTagType::Character) {
            let mut name = name_tag_data.rects[0].clone();
            if staff_badge.is_none() {
                // A cached title variant can be reused after a team change.
                name.color = if is_hostile_character(object.team, player.as_ref()) {
                    Color::RED
                } else {
                    Color::WHITE
                };
            }
            let character_top = name.screen_offset.y + name.screen_size.y;
            let character_top = healthbar_bg_rect.as_ref().map_or(character_top, |bar| {
                character_top.max(bar.screen_offset.y + bar.screen_size.y)
            });
            spawn_name_tag_row(&mut commands, name_tag_entity, name, staff_badge);

            let mut title_rects: ArrayVec<_, MAX_TITLE_ROWS> = name_tag_data
                .rects
                .iter()
                .skip(1 + usize::from(clan.is_some()))
                .cloned()
                .collect();
            let clan_anchor =
                position_title_rows(&mut title_rects, character_top, pixels_per_point);
            for title in title_rects {
                commands
                    .spawn((title, NameTagBundle::default()))
                    .set_parent(name_tag_entity);
            }
            if let Some(((clan, _), name)) = clan.zip(name_tag_data.rects.get(1)) {
                let (name, mark) = clan_name_tag_rects(
                    name.clone(),
                    clan_anchor,
                    pixels_per_point,
                    clan.level.get(),
                );
                commands
                    .spawn((name, NameTagBundle::default()))
                    .set_parent(name_tag_entity);
                spawn_clan_marks(&mut commands, name_tag_entity, clan, mark, &ui_resources);
            }
        } else {
            for rect in &name_tag_data.rects {
                spawn_name_tag_row(&mut commands, name_tag_entity, rect.clone(), staff_badge);
            }
        }

        for rect in target_marks.drain(..) {
            commands
                .spawn((
                    NameTagTargetMark,
                    rect,
                    NameTagBundle {
                        visibility: Visibility::Hidden,
                        ..default()
                    },
                ))
                .set_parent(name_tag_entity);
        }

        if let Some(rect) = healthbar_bg_rect {
            let healthbar = NameTagHealthbarBackground;

            commands
                .spawn((
                    healthbar.clone(),
                    rect,
                    NameTagBundle {
                        visibility: if can_show_full_name_tag(
                            player.as_ref().map(|it| it.entity),
                            player.as_ref().and_then(|it| it.party_info),
                            object.entity,
                            Some(object.client_entity),
                            false,
                            name_tag_type,
                            Some(HealthBarQueryItem {
                                foreground: None,
                                background: Some(&healthbar),
                            }),
                            &config,
                        ) {
                            Visibility::Inherited
                        } else {
                            Visibility::Hidden
                        },
                        ..default()
                    },
                ))
                .set_parent(name_tag_entity);
        }

        if let Some(rect) = healthbar_fg_rect {
            let healthbar = NameTagHealthbarForeground {
                full_width: rect.screen_size.x,
                uv_min_x: rect.uv_min.x,
                uv_max_x: rect.uv_max.x,
            };

            commands
                .spawn((
                    healthbar.clone(),
                    rect,
                    NameTagBundle {
                        visibility: if can_show_full_name_tag(
                            player.as_ref().map(|it| it.entity),
                            player.as_ref().and_then(|it| it.party_info),
                            object.entity,
                            Some(object.client_entity),
                            false,
                            name_tag_type,
                            Some(HealthBarQueryItem {
                                foreground: Some(&healthbar),
                                background: None,
                            }),
                            &config,
                        ) {
                            Visibility::Inherited
                        } else {
                            Visibility::Hidden
                        },
                        ..default()
                    },
                ))
                .set_parent(name_tag_entity);
        }

        commands
            .entity(object.entity)
            .insert(NameTagEntity(name_tag_entity))
            .add_child(name_tag_entity);
    }
}

#[cfg(test)]
mod tests {
    use bevy::{
        ecs::system::CommandQueue,
        prelude::{App, Children, Update, World},
    };
    use rose_game_common::messages::server::StaffRole;

    use crate::{components::ClientEntityId, systems::name_tag_update_color_system};

    use super::*;

    #[test]
    fn character_layout_adds_only_the_requested_rows() {
        let context = egui::Context::default();
        context.begin_frame(egui::RawInput::default());
        for (clan, titles, expected_text, expected_rows) in [
            (None, [None; 2], "Character", 1),
            (Some("Clan Name"), [None; 2], "Character\nClan Name", 2),
            (
                None,
                [Some(("Veteran", [0x44, 0x88, 0xff])), None],
                "Character\nVeteran",
                2,
            ),
        ] {
            let layout = character_name_tag_layout(
                "Character",
                clan,
                16.0,
                egui::Color32::WHITE,
                None,
                titles,
            );
            assert_eq!(layout.text, expected_text);
            assert_eq!(layout.sections.len(), expected_rows);
            if titles[0].is_some() {
                assert!(
                    layout.sections[1].format.font_id.size < layout.sections[0].format.font_id.size
                );
            }
            let galley = context.fonts(|fonts| fonts.layout_job(layout));
            assert_eq!(galley.rows.len(), expected_rows);
        }
        let _ = context.end_frame();
    }

    #[test]
    fn staff_badges_style_only_the_character_row_of_the_laid_out_name_tag() {
        let mut world = World::new();
        let player = world.spawn((Level::new(1), Team::default_character())).id();
        let mut players = world.query::<PlayerQuery>();
        let mut objects = world.query::<NameTagObjectQuery>();
        let config = Config::default();
        let context = egui::Context::default();
        context.begin_frame(egui::RawInput::default());

        for (name, role, hostile, expected_name, expected_tint) in [
            ("Rose", None, false, "Rose", Color::WHITE),
            ("[ADMIN] Rose", None, true, "[ADMIN] Rose", Color::RED),
            (
                "Rose",
                Some(StaffRole::Admin),
                true,
                "[ADMIN] Rose",
                Color::rgb_u8(0xc5, 0x9b, 0xff),
            ),
            (
                "Iris",
                Some(StaffRole::Support),
                true,
                "[SUPPORT] Iris",
                Color::rgb_u8(0x6b, 0xe6, 0xb2),
            ),
        ] {
            let (team, unbadged_tint) = if hostile {
                (Team::with_unique_id(1), Color::RED)
            } else {
                (Team::default_character(), Color::WHITE)
            };
            let mut entity = world.spawn((
                ClientEntity::new(ClientEntityId(1), ClientEntityType::Character),
                ClientEntityName::new(name.into()),
                ModelHeight::new(1.0),
                team,
            ));
            if let Some(role) = role {
                entity.insert(StaffBadge(role));
            }
            let entity = entity.id();
            let object = objects.get(&world, entity).unwrap();
            let player = players.get(&world, player).unwrap();
            let pending = create_pending_nametag(
                &context,
                &object,
                Some(&player),
                NameTagType::Character,
                Some("Clan Name"),
                object.staff_badge.copied(),
                [
                    Some(("Veteran", [0x44, 0x88, 0xff])),
                    Some(("Champion", [0x55, 0xaa, 0x77])),
                ],
                &config,
            );
            let rows: Vec<_> = pending
                .galley
                .rows
                .iter()
                .map(|row| row.glyphs.iter().map(|glyph| glyph.chr).collect::<String>())
                .collect();
            assert_eq!(rows, [expected_name, "Clan Name", "Veteran", "Champion"]);
            assert_eq!(object.name.as_str(), name);
            assert_eq!(
                pending.colors[0].as_linear_rgba_f32(),
                expected_tint.as_linear_rgba_f32()
            );
            assert_eq!(
                pending.colors[1].as_linear_rgba_f32(),
                unbadged_tint.as_linear_rgba_f32()
            );
            assert_eq!(pending.colors[2], Color::rgb_u8(0x44, 0x88, 0xff));
            assert_eq!(pending.colors[3], Color::rgb_u8(0x55, 0xaa, 0x77));
        }
        let _ = context.end_frame();
    }

    #[test]
    fn team_color_updates_do_not_overwrite_staff_tint() {
        let mut app = App::new();
        app.add_systems(Update, name_tag_update_color_system);
        let player = app
            .world
            .spawn((PlayerCharacter, Level::new(1), Team::default_character()))
            .id();
        let mut queue = CommandQueue::default();
        let staff_tint = Color::rgb_u8(0xc5, 0x9b, 0xff);
        let [staff_name, ordinary_name] = [Some(StaffBadge(StaffRole::Admin)), None].map(|badge| {
            let owner = app.world.spawn(Team::with_unique_id(1)).id();
            let mut commands = Commands::new(&mut queue, &app.world);
            let parent = commands
                .spawn(NameTag {
                    name_tag_type: NameTagType::Character,
                })
                .set_parent(owner)
                .id();
            spawn_name_tag_row(
                &mut commands,
                parent,
                WorldUiRect {
                    image: default(),
                    screen_offset: Vec2::ZERO,
                    screen_size: Vec2::ONE,
                    uv_min: Vec2::ZERO,
                    uv_max: Vec2::ONE,
                    color: if badge.is_some() {
                        staff_tint
                    } else {
                        Color::WHITE
                    },
                    order: ORDER_NAME,
                },
                badge,
            );
            parent
        });
        queue.apply(&mut app.world);
        let tint = |world: &World, tag| {
            let row = world.get::<Children>(tag).unwrap()[0];
            world.get::<WorldUiRect>(row).unwrap().color
        };

        app.update();
        assert_eq!(tint(&app.world, staff_name), staff_tint);
        assert_eq!(tint(&app.world, ordinary_name), Color::RED);
        app.world.entity_mut(player).insert(Team::with_unique_id(1));
        app.update();
        assert_eq!(tint(&app.world, staff_name), staff_tint);
        assert_eq!(tint(&app.world, ordinary_name), Color::WHITE);
    }

    #[test]
    fn title_changes_and_removals_invalidate_spawned_and_pending_tags() {
        let mut app = App::new();
        app.init_resource::<NameTagCache>().add_systems(
            Update,
            |mut appearance: NameTagAppearance,
             mut commands: Commands,
             mut cache: ResMut<NameTagCache>,
             name_tags: Query<(Entity, &NameTagEntity)>| {
                appearance.invalidate_changed(&mut commands, &mut cache, &name_tags);
            },
        );
        let equipped = EquippedTitleIds {
            primary: 1,
            child: 2,
        };
        let changed = app.world.spawn(equipped).id();
        let unequipped = app.world.spawn(equipped).id();
        app.update();

        let old_tag = app.world.spawn_empty().id();
        app.world.entity_mut(changed).insert((
            NameTagEntity(old_tag),
            EquippedTitleIds {
                child: 3,
                ..equipped
            },
        ));
        let context = egui::Context::default();
        context.begin_frame(egui::RawInput::default());
        let galley = context.fonts(|fonts| {
            fonts.layout_job(character_name_tag_layout(
                "Rose",
                None,
                16.0,
                egui::Color32::WHITE,
                None,
                [
                    Some(("Veteran", [0x44, 0x88, 0xff])),
                    Some(("Champion", [0x55, 0xaa, 0x77])),
                ],
            ))
        });
        let _ = context.end_frame();
        app.world.resource_mut::<NameTagCache>().pending.insert(
            unequipped,
            (
                NameTagCache::key(NameTagType::Character, "Rose", None, None, equipped),
                NameTagPendingData {
                    galley,
                    colors: [
                        Color::WHITE,
                        Color::rgb_u8(0x44, 0x88, 0xff),
                        Color::rgb_u8(0x55, 0xaa, 0x77),
                    ]
                    .into_iter()
                    .collect(),
                    name_tag_type: NameTagType::Character,
                },
            ),
        );
        app.world
            .entity_mut(unequipped)
            .remove::<EquippedTitleIds>();
        app.update();

        assert!(app.world.get::<NameTagEntity>(changed).is_none());
        assert!(app.world.get_entity(old_tag).is_none());
        assert!(app.world.resource::<NameTagCache>().pending.is_empty());
    }

    #[test]
    fn monster_healthbar_is_centered_below_the_name_at_each_dpi() {
        let masks = [default(), default()];
        for dpi in [1.0, 1.5, 2.0] {
            let name = WorldUiRect {
                image: default(),
                screen_offset: Vec2::new(-24.0, 12.0) * dpi,
                screen_size: Vec2::new(48.0, 18.0) * dpi,
                uv_min: Vec2::ZERO,
                uv_max: Vec2::ONE,
                color: Color::WHITE,
                order: ORDER_NAME,
            };
            let (background, fill) = monster_healthbars(&name, dpi, &masks);
            assert_eq!(background.screen_offset.y, 0.0);
            assert_eq!(
                name.screen_offset.y - (background.screen_offset.y + background.screen_size.y),
                2.0 * dpi
            );
            assert_eq!(background.screen_size, Vec2::new(90.0, 10.0) * dpi);
            assert_eq!(
                fill.screen_offset - background.screen_offset,
                Vec2::splat(dpi)
            );
            assert_eq!(fill.screen_size, Vec2::new(88.0, 8.0) * dpi);
            assert!(fill.order > background.order);
            for bar in [background, fill] {
                assert_eq!(bar.screen_offset.x + bar.screen_size.x / 2.0, 0.0);
            }
        }
    }

    #[test]
    fn monster_healthbar_masks_have_smooth_transparent_corners() {
        for (size, radius) in [(MONSTER_HP_TRACK_SIZE, 4.0), (MONSTER_HP_FILL_SIZE, 3.0)] {
            let image = rounded_healthbar_mask(size, radius);
            let [w, h] = size.map(|dimension| dimension as usize * 2);
            let alpha = |x, y| image.data[(y * w + x) * 4 + 3];
            for (x, y) in [(0, 0), (0, h - 1), (w - 1, 0), (w - 1, h - 1)] {
                assert_eq!(alpha(x, y), 0);
            }
            assert_eq!(alpha(w / 2, h / 2), 255);
            assert!(image
                .data
                .chunks_exact(4)
                .any(|pixel| pixel[3] > 0 && pixel[3] < 255));
        }
    }

    #[test]
    fn title_rows_stack_between_the_name_and_clan_at_each_dpi() {
        for dpi in [1.0, 2.0] {
            let text_rect = |width: f32, height: f32| WorldUiRect {
                image: default(),
                screen_offset: Vec2::new(-width * dpi / 2.0, 0.0),
                screen_size: Vec2::new(width, height) * dpi,
                uv_min: Vec2::ZERO,
                uv_max: Vec2::ONE,
                color: Color::WHITE,
                order: ORDER_NAME,
            };
            let character_top = 30.0 * dpi;
            let mut titles = [text_rect(80.0, 16.0), text_rect(60.0, 20.0)];
            let clan_rect = text_rect(80.0, 24.0);
            let (old_clan, old_mark) =
                clan_name_tag_rects(clan_rect.clone(), character_top, dpi, 1);
            let top = position_title_rows(&mut titles, character_top, dpi);
            let (clan, mark) = clan_name_tag_rects(clan_rect, top, dpi, 1);

            assert!(titles[1].screen_offset.y > character_top);
            assert!(
                titles[0].screen_offset.y > titles[1].screen_offset.y + titles[1].screen_size.y
            );
            assert!(clan.screen_offset.y > titles[0].screen_offset.y + titles[0].screen_size.y);
            for row in &titles {
                assert_eq!(row.screen_offset.x + row.screen_size.x / 2.0, 0.0);
            }
            let shift = Vec2::new(0.0, 2.0 * TITLE_LINE_HEIGHT * dpi);
            assert_eq!(clan.screen_offset, old_clan.screen_offset + shift);
            assert_eq!(mark.screen_offset, old_mark.screen_offset + shift);
            assert_eq!(
                position_title_rows(&mut [], character_top, dpi),
                character_top
            );
        }
    }

    #[test]
    fn clan_label_is_above_the_character_and_mark_is_to_its_left() {
        let label = WorldUiRect {
            image: default(),
            screen_offset: Vec2::new(-40.0, 0.0),
            screen_size: Vec2::new(80.0, 24.0),
            uv_min: Vec2::ZERO,
            uv_max: Vec2::ONE,
            color: Color::WHITE,
            order: ORDER_NAME,
        };
        let (name, mark) = clan_name_tag_rects(label, 30.0, 2.0, 7);
        assert_eq!(name.screen_offset.x, -40.0);
        assert!(name.screen_offset.y > 30.0);
        assert!(mark.screen_offset.y > 30.0);
        assert_eq!(mark.screen_size, Vec2::splat(40.0));
        assert_eq!(
            mark.screen_offset.x + mark.screen_size.x,
            name.screen_offset.x - 10.0
        );
        assert_eq!(
            mark.screen_offset.y + mark.screen_size.y / 2.0,
            name.screen_offset.y + name.screen_size.y / 2.0,
        );
        assert_eq!(name.color, clan_name_tag_color(7));
    }
}
