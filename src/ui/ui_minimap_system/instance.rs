use std::collections::BTreeMap;

use anyhow::{ensure, Context, Result};
use bevy::{
    asset::HandleId,
    math::{UVec2, Vec2},
    prelude::Image,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use rose_data::{DungeonLayout, ZoneId};
use serde::Deserialize;

use super::MapProjection;
use crate::{
    client_catalogs::packaged_dungeon_maps,
    zone_loader::dungeon_maps::{ActiveDungeonLayout, PackagedDungeonMap, ORIGIN_CM},
};

const CM_PER_METRE: f32 = 100.0;
const MARGIN_CM: f32 = 700.0;
const MAX_SIDE: u32 = 1024;
const BACKGROUND: [u8; 3] = [24, 33, 50];
const FLOOR: [u8; 3] = [129, 166, 154];
const BOSS: [u8; 3] = [226, 184, 102];
const ENTRANCE: [u8; 3] = [234, 242, 237];

#[cfg(any(not(feature = "packed-assets"), test))]
const EXPORT: &[u8] =
    include_bytes!("../../../../rosebrowser/client/js/maps/instance-map-layouts.json");

pub(super) fn select_plan(
    zone: ZoneId,
    active: Option<&ActiveDungeonLayout>,
) -> Option<(&'static PackagedDungeonMap, &DungeonLayout)> {
    let plan = packaged_dungeon_maps().ok()?.get(&zone.get())?;
    let layout = active
        .filter(|active| active.zone_id == plan.zone_id && active.dungeon_id == plan.dungeon_id)
        .map_or(&plan.layout, |active| &active.layout);
    Some((plan, layout))
}

pub(super) struct CachedPlan {
    pub(super) visit: HandleId,
    pub(super) layout: Option<DungeonLayout>,
    pub(super) projection: Option<MapProjection>,
}

impl CachedPlan {
    pub(super) fn matches(&self, visit: HandleId, layout: Option<&DungeonLayout>) -> bool {
        if self.visit != visit {
            return false;
        }
        match (self.layout.as_ref(), layout) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                // Compare geometry so an identical Layout snapshot doesn't reset pan/zoom.
                a.rooms.len() == b.rooms.len()
                    && a.corridors.len() == b.corridors.len()
                    && a.rooms
                        .iter()
                        .zip(&b.rooms)
                        .all(|(a, b)| a.x == b.x && a.y == b.y && a.radius == b.radius)
                    && a.corridors
                        .iter()
                        .zip(&b.corridors)
                        .all(|(a, b)| a.half_width == b.half_width && a.points == b.points)
            }
            _ => false,
        }
    }
}

// The native zone catalog already reads the floor plan from this export, but
// drops the entrance and boss coordinates used by the web minimap.
#[derive(Default, Deserialize)]
#[serde(transparent)]
pub(super) struct Landmarks(BTreeMap<u16, LandmarkRow>);

#[derive(Deserialize)]
pub(super) struct LandmarkRow {
    id: u16,
    entrance: [f32; 2],
    bosses: Vec<[f32; 2]>,
}

impl Landmarks {
    #[cfg(not(feature = "packed-assets"))]
    pub(super) fn load_embedded() -> Result<Self> {
        Self::parse(EXPORT)
    }

    #[cfg(any(feature = "packed-assets", test))]
    pub(super) fn load_packed(vfs: &rose_file_readers::VirtualFilesystem) -> Result<Self> {
        Self::parse(&crate::asset_source::read_native_asset(
            vfs,
            "instance-map-layouts.json",
        )?)
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        serde_json::from_slice(bytes).context("reading instance-map-layouts.json landmarks")
    }

    pub(super) fn for_plan(&self, plan: &PackagedDungeonMap) -> Option<&LandmarkRow> {
        self.0
            .get(&plan.zone_id.get())
            .filter(|row| row.id == plan.dungeon_id)
    }
}

#[derive(Clone, Copy)]
struct Capsule {
    start: Vec2,
    end: Vec2,
    radius: f32,
}

pub(super) fn rasterize(
    layout: &DungeonLayout,
    landmarks: Option<&LandmarkRow>,
) -> Result<(Image, MapProjection)> {
    let shapes: Vec<_> = layout
        .rooms
        .iter()
        .map(|room| Capsule {
            start: Vec2::new(room.x, room.y),
            end: Vec2::new(room.x, room.y),
            radius: room.radius,
        })
        .chain(layout.corridors.iter().flat_map(|corridor| {
            corridor.points.windows(2).map(|points| Capsule {
                start: points[0].into(),
                end: points[1].into(),
                radius: corridor.half_width,
            })
        }))
        .collect();
    ensure!(
        !shapes.is_empty(),
        "instance minimap has no rooms or corridors"
    );

    let mut min = Vec2::splat(f32::INFINITY);
    let mut max = Vec2::splat(f32::NEG_INFINITY);
    for &Capsule { start, end, radius } in &shapes {
        ensure!(
            start.is_finite() && end.is_finite() && radius.is_finite() && radius > 0.0,
            "invalid instance minimap geometry"
        );
        let radius = Vec2::splat(radius);
        min = min.min(start.min(end) - radius);
        max = max.max(start.max(end) + radius);
    }

    // Same 7 m margin and 2 px/m as instance-map-surface.js, capped for a larger live layout.
    let metres = ((max - min + Vec2::splat(2.0 * MARGIN_CM)) / CM_PER_METRE).ceil();
    ensure!(metres.is_finite(), "invalid instance minimap bounds");
    let scale = (MAX_SIDE as f32 / metres.max_element()).min(2.0);
    let size = (metres * scale)
        .ceil()
        .as_uvec2()
        .clamp(UVec2::ONE, UVec2::splat(MAX_SIDE));
    let projection = MapProjection {
        top_left_world: Vec2::new(min.x - MARGIN_CM, max.y + MARGIN_CM),
        world_per_pixel: CM_PER_METRE / scale,
        outline_pixels: 0.0,
    };
    let outline = 170.0 / projection.world_per_pixel;
    let rim = 65.0 / projection.world_per_pixel;

    // Accumulate the distance to the union first, so joins never have interior outlines.
    let mut distances = vec![f32::INFINITY; (size.x * size.y) as usize];
    for shape in shapes {
        let start = projection.image_pixel(shape.start);
        let end = projection.image_pixel(shape.end);
        let radius = shape.radius / projection.world_per_pixel;
        let padding = Vec2::splat(radius + outline + 1.0);
        let segment = end - start;
        let len_sq = segment.length_squared();
        visit_pixels(
            size,
            start.min(end) - padding,
            start.max(end) + padding,
            |i, p| {
                if distances[i] <= -0.5 {
                    return;
                }
                let t = if len_sq > 0.0 {
                    ((p - start).dot(segment) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                distances[i] = distances[i].min(p.distance(start + t * segment) - radius);
            },
        );
    }
    ensure!(
        distances.iter().any(|&d| d < 0.5),
        "instance minimap floor is too small to rasterize"
    );
    let mut rgba: Vec<u8> = distances
        .into_iter()
        .flat_map(|d| {
            let [r, g, b] = BACKGROUND;
            let mut pixel = [r, g, b, 255];
            blend(&mut pixel, [40, 56, 70], outline + 0.5 - d);
            blend(&mut pixel, [75, 103, 112], rim + 0.5 - d);
            blend(&mut pixel, FLOOR, 0.5 - d);
            pixel
        })
        .collect();

    if let Some(landmarks) = landmarks {
        let world = |point| Vec2::splat(ORIGIN_CM) + Vec2::from_array(point) * CM_PER_METRE;
        let mut draw = |point, radius_cm, color, diamond| {
            let point = world(point);
            // A live layout can differ from the export. Don't paint a landmark off its floor.
            if !point.is_finite() || !layout.contains(point) {
                return;
            }
            let center = projection.image_pixel(point);
            let radius = radius_cm / projection.world_per_pixel;
            let pad = Vec2::splat(radius + 2.0);
            visit_pixels(size, center - pad, center + pad, |i, pixel| {
                let delta = (pixel - center).abs();
                let d = if diamond {
                    (delta.x + delta.y - radius) * std::f32::consts::FRAC_1_SQRT_2
                } else {
                    delta.length() - radius
                };
                let pixel = &mut rgba[i * 4..i * 4 + 4];
                blend(pixel, [39, 51, 68], 1.0 - d);
                blend(pixel, color, 0.35 - d);
            });
        };
        for &boss in &landmarks.bosses {
            draw(boss, 240.0, BOSS, true);
        }
        draw(landmarks.entrance, 200.0, ENTRANCE, false);
    }

    Ok((
        Image::new(
            Extent3d {
                width: size.x,
                height: size.y,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            rgba,
            TextureFormat::Rgba8UnormSrgb,
        ),
        projection,
    ))
}

fn visit_pixels(size: UVec2, min: Vec2, max: Vec2, mut visit: impl FnMut(usize, Vec2)) {
    let min = min.floor().max(Vec2::ZERO).as_uvec2();
    let max = max.ceil().min(size.as_vec2()).as_uvec2();
    for y in min.y..max.y {
        for x in min.x..max.x {
            visit(
                (y * size.x + x) as usize,
                Vec2::new(x as f32 + 0.5, y as f32 + 0.5),
            );
        }
    }
}

fn blend(pixel: &mut [u8], color: [u8; 3], opacity: f32) {
    if opacity >= 1.0 {
        pixel[..3].copy_from_slice(&color);
    } else if opacity > 0.0 {
        for (src, dst) in pixel.iter_mut().zip(color) {
            *src = (*src as f32 + (dst as f32 - *src as f32) * opacity).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_minimaps_use_the_matching_active_plan_or_the_exact_export() {
        let zone = ZoneId::new(401).unwrap();
        let (plan, packaged) = select_plan(zone, None).unwrap();
        let mut active = ActiveDungeonLayout {
            zone_id: ZoneId::new(402).unwrap(),
            dungeon_id: plan.dungeon_id,
            layout: plan.layout.clone(),
        };
        active.layout.rooms[0].radius += 100.0;
        assert!(std::ptr::eq(
            select_plan(zone, Some(&active)).unwrap().1,
            packaged
        ));
        assert!(select_plan(ZoneId::new(20).unwrap(), Some(&active)).is_none());
        active.zone_id = zone;
        active.dungeon_id = 0;
        assert!(std::ptr::eq(
            select_plan(zone, Some(&active)).unwrap().1,
            packaged
        ));
        active.dungeon_id = plan.dungeon_id;
        assert!(std::ptr::eq(
            select_plan(zone, Some(&active)).unwrap().1,
            &active.layout
        ));
    }

    #[test]
    fn generated_minimap_images_cover_all_exports_and_keep_packed_landmarks() {
        let path = format!(
            "{}/instance-map-layouts.json",
            crate::asset_source::NATIVE_PREFIX
        );
        let vfs = crate::rosebrowser_features::test_pack::vfs(&[(&path, EXPORT)]);
        let landmarks = Landmarks::load_packed(&vfs).unwrap();
        let plans = packaged_dungeon_maps().unwrap();
        assert_eq!(plans.len(), 27);
        for (&zone, plan) in plans {
            let landmarks = landmarks.for_plan(plan).unwrap();
            let (image, projection) = rasterize(&plan.layout, Some(landmarks)).unwrap();
            let size = image.texture_descriptor.size;
            assert_eq!(image.data.len(), (size.width * size.height * 4) as usize);
            assert_eq!(&image.data[..4], &[24, 33, 50, 255]);
            assert!(
                image.data.chunks_exact(4).any(|p| p[..3] == FLOOR),
                "zone {zone}"
            );
            let color_at = |point| {
                let pixel = projection
                    .image_pixel(Vec2::splat(ORIGIN_CM) + Vec2::from_array(point) * CM_PER_METRE)
                    .as_uvec2();
                let i = ((pixel.y * size.width + pixel.x) * 4) as usize;
                &image.data[i..i + 3]
            };
            assert_eq!(color_at(landmarks.entrance), &ENTRANCE, "zone {zone}");
            for &boss in &landmarks.bosses {
                assert_eq!(color_at(boss), &BOSS, "zone {zone}");
            }
            // Representative dungeon and trial dimensions from the web viewBox.
            if zone == 301 {
                assert_eq!((size.width, size.height), (462, 464));
            } else if zone == 401 {
                assert_eq!((size.width, size.height), (116, 116));
            }
        }
    }

    #[test]
    fn generated_minimap_reports_an_empty_layout_instead_of_a_blank_image() {
        assert!(rasterize(&DungeonLayout::default(), None).is_err());
    }
}
